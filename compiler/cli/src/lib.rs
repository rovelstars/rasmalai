#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

pub mod args;
pub mod audit;
pub mod check;
pub mod checkout;
pub mod comptime;
pub mod delta;
#[cfg(feature = "dev")]
pub mod dev;
pub mod fix;
pub mod fmt;
pub mod host_exec;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod mesh_proto;
#[path = "cmd/mesh_worker.rs"]
pub mod mesh_worker;
pub mod styles;
pub mod lint;
pub mod lsp;
#[cfg(feature = "publish")]
pub mod publish;
#[cfg(feature = "repl")]
pub mod repl;
pub mod report;
pub mod task;
pub mod telemetry;
pub mod term;
pub mod test_runner;
pub mod unpack;
pub mod version;
#[cfg(feature = "dev")]
pub mod watcher;

#[cfg(not(feature = "dev"))]
pub mod watcher {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::time::Duration;

    pub struct Watcher;

    impl Watcher {
        pub fn new(_files: &[PathBuf]) -> Result<Self, String> {
            Err("file watching is not compiled into this build".to_string())
        }

        pub fn new_tree(_root: &std::path::Path) -> Result<Self, String> {
            Err("file watching is not compiled into this build".to_string())
        }

        pub fn drain(&mut self) {}

        pub fn set_files(&mut self, _files: &[PathBuf]) -> Result<(), String> {
            Err("file watching is not compiled into this build".to_string())
        }

        pub fn poll(&mut self, _timeout: Duration) -> Option<PathBuf> {
            None
        }

        pub fn poll_set(&mut self, _timeout: Duration) -> BTreeSet<PathBuf> {
            BTreeSet::new()
        }
    }
}

#[cfg(all(not(feature = "mcp"), feature = "dev"))]
pub mod mcp {
    use std::sync::mpsc;

    #[derive(Clone)]
    pub struct DevLink {
        tx: mpsc::Sender<crate::dev::DevCommand>,
    }

    impl DevLink {
        pub fn new(tx: mpsc::Sender<crate::dev::DevCommand>) -> Self {
            DevLink { tx }
        }
    }

    pub async fn serve() -> Result<(), String> {
        Err("`rnx mcp` is not compiled into this build; rebuild rnx with the `mcp` feature to enable it".to_string())
    }

    pub async fn serve_with_dev(_link: DevLink) -> Result<(), String> {
        Err("`rnx mcp` is not compiled into this build; rebuild rnx with the `mcp` feature to enable it".to_string())
    }
}

#[cfg(not(feature = "publish"))]
pub mod publish {
    use diagnostics::{Code, Diagnostic};

    pub struct PushAuth<'a> {
        pub username: Option<&'a str>,
        pub token: &'a str,
    }

    pub fn push_assembly_as(
        _base_url: &str,
        _repo: &str,
        _reference: &str,
        _auth: Option<PushAuth<'_>>,
        _assembly: &frontend::oci::Assembly,
    ) -> Result<(), Diagnostic> {
        Err(Diagnostic::new(
            Code::E108,
            "`rnx publish` transport is not compiled into this build; rebuild rnx with the `publish` feature to enable it",
        ))
    }
}

use diagnostics::{Code, Diagnostic};
use runtime::machine::{ExecError, Machine};

pub use runtime::value::Value;
use std::io::Read;
use std::io::IsTerminal;

pub struct CheckReport {
    pub errors: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub snapshot: Option<report::GraphSnapshot>,
}

pub fn check_source(src: &str) -> CheckReport {
    let graph = match frontend::modules::ModuleGraph::from_source_graph(src) {
        Ok(g) => g,
        Err(e) => {
            return CheckReport {
                errors: vec![e],
                warnings: Vec::new(),
                snapshot: None,
            };
        }
    };
    let decl_files = frontend::modules::merged_decl_files(&graph);
    let runtime_diags = frontend::security::verify_runtime_imports(&graph);
    let snapshot = Some(report::GraphSnapshot::from_graph(&graph));
    let mut module = match graph.resolve_owned() {
        Ok(m) => m,
        Err(e) => {
            return CheckReport {
                errors: vec![e],
                warnings: Vec::new(),
                snapshot,
            };
        }
    };
    let mut errors: Vec<Diagnostic> = Vec::new();
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    errors.extend(crate::comptime::expand_all(&mut module, &cwd, None, None));
    errors.extend(frontend::desugar::desugar(&mut module));
    match lir::lower::lower(&module) {
        Ok(mut lm) => {
            let _ = lir::opt::optimize_lir_timed_with_perf_scan(&mut lm, 1, "Main", false);
            errors.extend(lir::verify::verify(&lm));
        }
        Err(e) => errors.push(e),
    }
    let mut warnings: Vec<Diagnostic> = Vec::new();
    let mut kept: Vec<Diagnostic> = Vec::new();
    for d in frontend::semantic::check_with_files(&module, &decl_files) {
        if d.code.is_warning() {
            warnings.push(d);
        } else {
            kept.push(d);
        }
    }
    kept.extend(runtime_diags);
    errors.extend(kept);
    errors.sort_by(|a, b| a.code.as_str().cmp(b.code.as_str()).then(a.message.cmp(&b.message)));
    errors.dedup_by(|a, b| a.code == b.code && a.message == b.message && a.span == b.span);
    warnings.sort_by(|a, b| a.code.as_str().cmp(b.code.as_str()).then(a.message.cmp(&b.message)));
    CheckReport { errors, warnings, snapshot }
}

fn snapshot_sources(snapshot: &report::GraphSnapshot, entry_src: &str) -> Vec<(std::path::PathBuf, String)> {
    snapshot
        .files
        .iter()
        .map(|(p, _)| {
            let src = if *p == snapshot.root {
                entry_src.to_string()
            } else {
                std::fs::read_to_string(p).unwrap_or_default()
            };
            (p.clone(), src)
        })
        .collect()
}

pub fn is_ok(report: &CheckReport) -> bool {
    report.errors.is_empty()
}

#[derive(Debug)]
pub enum RunOutcome {
    Value(Value),
    Thrown(Value),
    Uncaught {
        message: String,
        span: Option<diagnostics::Span>,
        func: Option<String>,
        trace: Vec<diagnostics::backtrace::StackFrame>,
        omitted_frames: usize,
    },
    Fatal {
        message: String,
        span: Option<diagnostics::Span>,
        func: Option<String>,
        trace: Vec<diagnostics::backtrace::StackFrame>,
        omitted_frames: usize,
    },
    Compile(report::CompileFailure),
}

pub struct RunResult {
    pub outcome: RunOutcome,
    pub output: Vec<String>,
}

fn record_opt_subs(profiler: &mut frontend::profiler::PassProfiler, t: &lir::opt::OptTimings) {
    for (name, dur) in [
        ("opt_inline", t.inline),
        ("opt_escape", t.escape),
        ("opt_sroa", t.sroa),
        ("opt_licm", t.licm),
        ("opt_bce", t.bce),
        ("opt_loopdep", t.loopdep),
        ("opt_accum", t.accum),
        ("opt_dom", t.dom),
        ("opt_arc", t.arc),
        ("opt_tco", t.tco),
        ("opt_fixpoint", t.fixpoint),
        ("opt_sweep", t.sweep),
        ("opt_deadfn", t.deadfn),
        ("opt_perflint", t.perflint),
    ] {
        if !dur.is_zero() {
            profiler.record_sub("opt_pipeline", name, dur);
        }
    }
}

fn record_codegen_subs(
    profiler: &mut frontend::profiler::PassProfiler,
    t: &cranelift::jit::CodegenTimings,
) {
    for (name, dur) in [
        ("codegen_init", t.init),
        ("codegen_declare", t.declare),
        ("codegen_define", t.define),
        ("codegen_clif_lower", t.clif_lower),
        ("codegen_clif_backend", t.clif_backend),
        ("codegen_finalize", t.finalize),
    ] {
        profiler.record_sub("codegen", name, dur);
    }
    profiler.note("functions", t.fn_count);
}

pub fn resolve_entry<'a>(lowered: &lir::instr::Module, requested: &'a str) -> &'a str {
    match requested {
        "Main" if lowered.fn_id("Main").is_none() && lowered.fn_id("main").is_some() => "main",
        "main" if lowered.fn_id("main").is_none() && lowered.fn_id("Main").is_some() => "Main",
        _ => requested,
    }
}

pub fn run_source(src: &str, entry: &str, args: Vec<Value>) -> RunResult {
    let report = check_source(src);
    if !report.errors.is_empty() {
        let sources = match &report.snapshot {
            Some(snap) => snapshot_sources(snap, src),
            None => Vec::new(),
        };
        return RunResult {
            outcome: RunOutcome::Compile(report::CompileFailure {
                diags: report.errors,
                snapshot: report.snapshot,
                sources,
            }),
            output: Vec::new(),
        };
    }
    let mut cmdline = vec!["<main>".to_string()];
    cmdline.extend(args.iter().map(|v| v.display()));
    runtime::native::rnx_set_args(&cmdline);
    let graph = frontend::modules::ModuleGraph::from_source_graph(src).expect("checked");
    let snapshot = Some(report::GraphSnapshot::from_graph(&graph));
    let mut module = graph.resolve_owned().expect("checked");
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let exp = crate::comptime::expand_all(&mut module, &cwd, None, None);
    let exp_errs: Vec<Diagnostic> = exp.into_iter().filter(|d| !d.code.is_warning()).collect();
    if !exp_errs.is_empty() {
        return RunResult {
            outcome: RunOutcome::Compile(report::CompileFailure {
                sources: snapshot_sources(snapshot.as_ref().unwrap(), src),
                diags: exp_errs,
                snapshot,
            }),
            output: Vec::new(),
        };
    }
    frontend::desugar::desugar(&mut module);
    let mut lowered = lir::lower::lower(&module).expect("checked");
    drop(module);
    let entry = resolve_entry(&lowered, entry);
    let _ = lir::opt::optimize_lir_timed_with_perf_scan(&mut lowered, 1, entry, false);
    let leaked: &'static lir::instr::Module = Box::leak(Box::new(lowered));
    let mut machine = Machine::new(leaked);
    let outcome = match machine.call(entry, args) {
        Ok(v) => RunOutcome::Value(v),
        Err(ExecError::Throw(v)) => RunOutcome::Thrown(v),
        Err(ExecError::Fatal(m)) => RunOutcome::Fatal {
            message: m,
            span: machine.error_span,
            func: machine.error_func.clone(),
            trace: Vec::new(),
            omitted_frames: 0,
        },
    };
    RunResult {
        outcome,
        output: machine.output.clone(),
    }
}

pub fn explain(code: &str) -> Option<(String, String)> {
    let c = Code::from_str(code)?;
    let fix = match c {
        Code::E005 => "use `.` for namespacing and member access; write explicit type arguments as `f<T>(x)`",
        Code::E105 => "arrow expressions do not use `fn`. Use `(x) => x * 2` or declare a named function `fn mul(x) { ... }`",
        Code::E107 => "break the import cycle; move shared items to a leaf module",
        Code::E108 => "change the construct the message names; E108 reports a shape or type mismatch",
        Code::E109 => "move the `await` into an `async fn` or remove it",
        Code::E110 => "use `for x in range` or `while`/`do-while`; strided loops use `(a..b).stride(n)`",
        Code::E111 => "use `await` or `promise.wait()` instead of calling `poll()` directly",
        Code::E112 => "move execution logic into a function or class method in the imported file",
        Code::E113 => "run `rnx download` to seed the cache, or check the network",
        Code::E114 => "run `rnx update` to move to a compatible version, or `rnx download` to re-seed the cache",
        Code::E115 => "run `rnx lock` to pin every registry dependency, then build again",
        Code::E116 => "run `rnx update` to move past this version or ask the maintainer to split the package",
        Code::E201 => "wrap the call in `unsafe { ... }` or mark the caller `unsafe fn`",
        Code::E202 => "wrap address-of and pointer arithmetic in `unsafe { ... }`",
        Code::E203 => "access the member from inside its own class",
        Code::E204 => "instantiate the class with `new Class(...)`",
        Code::E205 => "change the value to match the declared type, or declare the variable as `Any`",
        Code::E206 => "add an initializer with `= <expr>`",
        Code::E302 => "break the cycle with `GenRef` on a back edge",
        Code::E303 => "declare the variable with `let` or check the spelling",
        Code::E304 => "return a value matching the declared return type",
        Code::E305 => "convert explicitly with `.asFast()` or `.asStrict()`",
        Code::E306 => "use a literal in range, convert with `UInt(x)` or `Int(x)`, or cast explicitly to truncate",
        Code::E117 => "simplify the comptime fn; it ran past the step budget",
        Code::E118 => "flatten the comptime recursion below the depth cap",
        Code::E119 => "split the expansion across smaller macros",
        Code::E120 => "stop the macro from emitting macros that expand forever",
        Code::E121 => "rename the existing member or drop the derive",
        Code::E122 => "keep comptime pure: literals, TypeInfo, and file bytes via EmbedBytes! only",
        Code::E123 => "fix the asserted expression or drop the StaticAssert!",
        Code::E124 => "run `rnx sysroot add <triple>` to install the target pack, or `rnx sysroot verify <triple>` to rehash an installed one",
        Code::E125 => "fix the pattern text, or build it at run time and check the Err from `Pattern.tryCompile`",
        Code::E402 => "align the file schema with the declared record type",
        Code::E501 => "pass --token <token> or set RNX_TOKEN in your environment",
        Code::S101 => "approve the capability and re-lock, or remove the offending use",
        Code::S102 => "narrow the package code or deliberately widen the `[permissions]` ceiling",
        Code::S201 => "pass the delegated value through untouched or request the ambient grant",
        Code::S301 => "never target `Project.config`, `Project.deplock`, `.git`, or cache dirs from dependency code",
        Code::S401 => "add a covering `process:spawn:<name>` grant with explicit approval",
        Code::S501 => "split the package into smaller modules; never skip the scan",
        Code::W104 => "capture with `fn decay(this)`",
        Code::P101 => "no action needed; the compiler already restructured this nest",
        Code::P102 => "no action needed; bounds checks were versioned with a hoisted guard",
        Code::P201 => "restructure the nest so the failed proof holds (see the diagnostic hint)",
        Code::P202 => "hoist the scan out of the loop or build a lookup table once before the loop",
        Code::P203 => "collect pieces with push and join once after the loop, or move the array creation before the loop",
        Code::W201 => "correct the spelling or remove the entry",
        Code::W202 => "remove the `unsafe` block or move a foreign call into it",
        Code::W204 => "replace `pub`/`public` with `export`",
        Code::W205 => "declare entries.cabi and move the surface there",
        Code::W206 => "declare entries.cabi to pin the C surface",
        Code::W207 => "follow the deprecation message and migrate to the replacement",
        Code::W208 => "assign, return, or otherwise use the result",
        Code::W108 => "make one side `GenRef` or add `#[Allow(CyclicReference)]`",
        Code::W109 => "set the field to `null` in `deinit` or a `clear*`/`close*`/`reset*` method",
        Code::W110 => "open the `.unsupported.md` files named in the warning and adjust or remove the listed Rust items",
    };
    Some((c.title().to_string(), fix.to_string()))
}

pub fn read_input(path: Option<&str>) -> Result<String, String> {
    match path {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}")),
        None => {
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| e.to_string())?;
            Ok(s)
        }
    }
}

pub fn build_object(src: &str, entry: &str, release: bool) -> Result<Vec<u8>, Vec<Diagnostic>> {
    let report = check_source(src);
    if !report.errors.is_empty() {
        return Err(report.errors);
    }
    let mut module = frontend::modules::ModuleGraph::from_source(src).expect("checked");
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let exp = crate::comptime::expand_all(&mut module, &cwd, None, None);
    let exp_errs: Vec<Diagnostic> = exp.into_iter().filter(|d| !d.code.is_warning()).collect();
    if !exp_errs.is_empty() {
        return Err(exp_errs);
    }
    frontend::desugar::desugar(&mut module);
    let mut lowered = lir::lower::lower(&module).expect("checked");
    drop(module);
    let entry = resolve_entry(&lowered, entry);
    let _ = lir::opt::optimize_lir_timed_with_perf_scan(&mut lowered, 1, entry, false);
    let opt = if release {
        llvm::codegen::OptLevel::Release
    } else {
        llvm::codegen::OptLevel::Dev
    };
    llvm::codegen::emit_object(&lowered, "rnx_module", entry, opt, None).map_err(|e| vec![e])
}

pub struct FileProgram {
    pub lir: lir::instr::Module,
    pub warnings: Vec<diagnostics::Diagnostic>,
    pub perf_diags: Vec<diagnostics::Diagnostic>,
    pub profiler: frontend::profiler::PassProfiler,
    pub debug: Option<llvm::codegen::DebugInfo>,
    pub native_libs: Vec<String>,
    pub decl_files: diagnostics::DeclFiles,
    pub fn_lines: std::collections::BTreeMap<std::sync::Arc<str>, frontend::modules::FnLine>,
    pub source_paths: Vec<std::path::PathBuf>,
    pub root: std::path::PathBuf,
}

#[derive(Clone, Debug)]
pub struct CompileConfig {
    pub time_passes: bool,
    pub trace: Option<std::path::PathBuf>,
    pub perf_map: bool,
    pub debug: bool,
    pub jobs: usize,
    pub memory_cap: u64,
    pub expand_macros: bool,
    pub perf_scan: bool,
    /// Replace the entry with the generated benchmark harness, keeping only
    /// bench blocks whose display name contains this filter. Empty means all.
    pub bench_harness: Option<String>,
    pub cpu_versions: llvm::codegen::CpuVersions,
}

impl Default for CompileConfig {
    fn default() -> Self {
        CompileConfig {
            time_passes: false,
            trace: None,
            perf_map: false,
            debug: false,
            jobs: default_jobs(),
            memory_cap: default_memory_cap(),
            expand_macros: false,
            perf_scan: false,
            bench_harness: None,
            cpu_versions: llvm::codegen::CpuVersions::from_env(),
        }
    }
}

pub fn harness_prelude_keep() -> std::collections::BTreeSet<String> {
    ["io".to_string()].into_iter().collect()
}

pub const MEMORY_CAP_CEIL: u64 = 8 * 1024 * 1024 * 1024;
pub const MEMORY_CAP_FALLBACK: u64 = 4 * 1024 * 1024 * 1024;

pub fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

pub fn resolve_jobs(requested: Option<usize>) -> usize {
    let requested = frontend::config::resolve::current().jobs().or(requested);
    // Zero is not a usable worker count; fall back to the default.
    match requested {
        Some(n) if n > 0 => n,
        _ => default_jobs(),
    }
}

pub fn resolve_memory_cap(requested: Option<u64>) -> u64 {
    frontend::config::resolve::current()
        .memory_cap()
        .or(requested)
        .unwrap_or_else(default_memory_cap)
}

pub fn default_memory_cap() -> u64 {
    match total_memory_bytes() {
        Some(total) => (total / 2).min(MEMORY_CAP_CEIL),
        None => MEMORY_CAP_FALLBACK,
    }
}

fn total_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return kb.checked_mul(1024);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub fn parse_memory_cap(s: &str) -> Result<u64, String> {
    let text = s.trim();
    if text.is_empty() {
        return Err("memory cap must not be empty".to_string());
    }
    let digits = text.len() - text.bytes().rev().take_while(|b| b.is_ascii_alphabetic()).count();
    let (num, unit) = text.split_at(digits);
    let num: u64 = num
        .trim()
        .parse()
        .map_err(|_| format!("bad memory cap `{s}`"))?;
    let mult: u64 = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" => 1024,
        "M" | "MB" => 1024 * 1024,
        "G" | "GB" => 1024 * 1024 * 1024,
        _ => return Err(format!("bad memory cap suffix `{unit}`; use KB, MB, or GB")),
    };
    num.checked_mul(mult)
        .ok_or_else(|| format!("memory cap `{s}` overflows u64"))
}

impl CompileConfig {
    fn profiler(&self) -> frontend::profiler::PassProfiler {
        frontend::profiler::PassProfiler::new(self.time_passes, self.trace.clone())
    }
}

pub fn runtime_archive_hash() -> &'static str {
    runtime::archive::SHA256
}

pub fn write_perf_map<S: AsRef<str>>(entries: &[(S, usize, usize)]) {
    let path = std::env::temp_dir().join(format!("perf-{}.map", std::process::id()));
    let mut text = String::new();
    for (name, addr, size) in entries {
        text.push_str(&format!("{addr:x} {size:x} {}\n", name.as_ref()));
    }
    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            use std::io::Write;
            if let Err(e) = f.write_all(text.as_bytes()).and_then(|_| f.flush()) {
                eprintln!("warning: cannot write {}: {e}", path.display());
            } else {
                eprintln!("perf map: {}", path.display());
            }
        }
        Err(e) => eprintln!("warning: cannot write {}: {e}", path.display()),
    }
}

pub fn load_program(path: &str) -> Result<FileProgram, Vec<diagnostics::Diagnostic>> {
    load_program_opt(path, 1, "Main")
}

pub fn load_program_opt(
    path: &str,
    opt_level: u8,
    entry: &str,
) -> Result<FileProgram, Vec<diagnostics::Diagnostic>> {
    load_program_cfg(path, opt_level, entry, &CompileConfig::default())
}

fn override_dirs_from_graph(
    graph: &frontend::modules::ModuleGraph,
    anchor: &std::path::Path,
    graph_dirs: &mut Vec<std::path::PathBuf>,
) {
    for file in &graph.files {
        if let Some(rest) = file.path.to_str().and_then(|p| p.strip_prefix("@std/")) {
            let top = rest.split('/').next().unwrap_or(rest);
            if let Some(dir) =
                frontend::fetch::local_override_dir(&format!("@std/{top}"), anchor)
            {
                graph_dirs.push(dir);
            }
        } else if file.path.is_absolute()
            && let Some(dir) = file
                .path
                .parent()
                .and_then(|parent| frontend::project::find_project_root(parent))
        {
            graph_dirs.push(dir);
        }
    }
}

type ToolchainMemoKey = (std::ffi::OsString, Option<String>);

static TOOLCHAIN_MEMO: std::sync::Mutex<
    std::collections::BTreeMap<ToolchainMemoKey, frontend::rustdep::toolchain::ToolchainInfo>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

fn toolchain_memo_key(
    path: Option<std::ffi::OsString>,
    rustc_llvm: Option<String>,
) -> ToolchainMemoKey {
    (
        path.unwrap_or_default(),
        rustc_llvm.filter(|value| !value.trim().is_empty()),
    )
}

fn detect_toolchain_with_memo(
    cache: &std::sync::Mutex<
        std::collections::BTreeMap<ToolchainMemoKey, frontend::rustdep::toolchain::ToolchainInfo>,
    >,
    key: ToolchainMemoKey,
    probe: impl FnOnce() -> Result<frontend::rustdep::toolchain::ToolchainInfo, String>,
) -> Result<frontend::rustdep::toolchain::ToolchainInfo, String> {
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(info) = cache.get(&key) {
        return Ok(info.clone());
    }
    // Failures stay uncached so a toolchain installed after a failed probe is picked up on the next call.
    let info = probe()?;
    cache.insert(key, info.clone());
    Ok(info)
}

pub fn detect_toolchain_cached() -> Result<frontend::rustdep::toolchain::ToolchainInfo, String> {
    let key = toolchain_memo_key(
        std::env::var_os("PATH"),
        std::env::var("RNX_RUSTC_LLVM").ok(),
    );
    detect_toolchain_with_memo(
        &TOOLCHAIN_MEMO,
        key,
        frontend::rustdep::toolchain::detect_toolchain,
    )
}

pub fn bridge_dev_lto() -> frontend::rustdep::bridge::LtoMode {
    use frontend::config::resolve::SettingSource;
    let config = frontend::config::resolve::current();
    if config.source("lto") == SettingSource::BuiltIn {
        frontend::rustdep::bridge::LtoMode::Off
    } else {
        config.lto()
    }
}

pub fn imported_rust_configs(entries: &[std::path::PathBuf], jobs: usize) -> Vec<(std::path::PathBuf, frontend::project::ProjectConfig)> {
    imported_rust_configs_inner(entries, jobs, None)
}

pub fn imported_rust_configs_with_graphs(
    entries: &[std::path::PathBuf],
    jobs: usize,
    graphs: &[frontend::modules::ModuleGraph],
) -> Vec<(std::path::PathBuf, frontend::project::ProjectConfig)> {
    imported_rust_configs_inner(entries, jobs, Some(graphs))
}

fn scan_std_import_tops(dir: &std::path::Path) -> std::collections::BTreeSet<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with('.') || name == "target" || name == "tests" {
                continue;
            }
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rnx") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    let mut tops = std::collections::BTreeSet::new();
    for path in files {
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        let bytes = src.as_bytes();
        let mut i = 0;
        while i + 1 < bytes.len() {
            if bytes[i] == b'"' && src[i + 1..].starts_with("@std/") {
                let before = src[..i].trim_end();
                if before.ends_with("from") {
                    let rest = &src[i + 1 + "@std/".len()..];
                    let top: String = rest.chars().take_while(|c| *c != '"' && *c != '/').collect();
                    if !top.is_empty() {
                        tops.insert(top);
                    }
                }
            }
            i += 1;
        }
    }
    tops
}

fn git_dep_dir(root: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let vendor = root.join(frontend::fetch::VENDOR_DIR).join(name);
    if vendor.join(frontend::project::MANIFEST_FILE).is_file() {
        return Some(vendor);
    }
    let cache = root.join(".rnx-cache").join("cache").join("git");
    let entries = std::fs::read_dir(&cache).ok()?;
    let prefix = format!("{name}-");
    let mut hits: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
        })
        .collect();
    hits.sort();
    hits.into_iter().next()
}

fn direct_project_dirs(
    entries: &[std::path::PathBuf],
    anchor: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    use frontend::project::DependencySpec;
    let mut queue: std::collections::VecDeque<std::path::PathBuf> = std::collections::VecDeque::new();
    let mut visited: std::collections::BTreeSet<std::path::PathBuf> = std::collections::BTreeSet::new();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for entry in entries {
        let start_dir = if entry.is_dir() {
            entry.clone()
        } else {
            entry.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| std::path::PathBuf::from("."))
        };
        if let Some(root) = frontend::project::find_project_root(&start_dir) {
            queue.push_back(root);
        }
    }
    while let Some(dir) = queue.pop_front() {
        let key_dir = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !visited.insert(key_dir.clone()) {
            continue;
        }
        let Some(cfg) = frontend::project::ProjectConfig::load_from_dir(&dir).ok().flatten() else {
            continue;
        };
        dirs.push(key_dir);
        for (key, spec) in &cfg.dependencies {
            let pkg_name = match spec {
                DependencySpec::Alias { package, .. } => package.clone(),
                _ => key.clone(),
            };
            if let Some(override_dir) = frontend::fetch::local_override_dir(&pkg_name, anchor) {
                queue.push_back(override_dir);
            }
            match spec {
                DependencySpec::Path { path, .. } => queue.push_back(dir.join(path)),
                DependencySpec::Git { .. } => {
                    if let Some(git_dir) = git_dep_dir(&dir, key) {
                        queue.push_back(git_dir);
                    }
                }
                DependencySpec::Alias { .. } => {
                    let scope_root = frontend::project::find_workspace_root(&dir)
                        .unwrap_or_else(|| dir.clone());
                    match frontend::modules::resolve_alias_spec(&scope_root, &cfg, key, &mut Vec::new()) {
                        Ok((_real, DependencySpec::Path { path, .. })) => {
                            queue.push_back(dir.join(path));
                        }
                        Ok((real, DependencySpec::Git { .. })) => {
                            if let Some(git_dir) = git_dep_dir(&dir, &real) {
                                queue.push_back(git_dir);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        for top in scan_std_import_tops(&dir) {
            if let Some(override_dir) =
                frontend::fetch::local_override_dir(&format!("@std/{top}"), anchor)
            {
                queue.push_back(override_dir);
            }
        }
    }
    dirs
}

fn imported_rust_configs_inner(
    entries: &[std::path::PathBuf],
    _jobs: usize,
    prebuilt: Option<&[frontend::modules::ModuleGraph]>,
) -> Vec<(std::path::PathBuf, frontend::project::ProjectConfig)> {
    use frontend::rustdep::graph::requests_from_config;
    use frontend::project::DependencySpec;
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let anchor = frontend::fetch::cache_anchor(&cwd);
    let mut dir_set: std::collections::BTreeSet<std::path::PathBuf> = std::collections::BTreeSet::new();
    for entry in entries {
        let start_dir = if entry.is_dir() {
            entry.clone()
        } else {
            entry.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| std::path::PathBuf::from("."))
        };
        let Some(root) = frontend::project::find_project_root(&start_dir) else {
            continue;
        };
        let mut queue: std::collections::VecDeque<std::path::PathBuf> = std::collections::VecDeque::new();
        let mut visited: std::collections::BTreeSet<std::path::PathBuf> = std::collections::BTreeSet::new();
        queue.push_back(root);
        while let Some(dir) = queue.pop_front() {
            let key_dir = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if !visited.insert(key_dir.clone()) {
                continue;
            }
            let Some(cfg) = frontend::project::ProjectConfig::load_from_dir(&dir).ok().flatten() else {
                continue;
            };
            for (key, spec) in &cfg.dependencies {
                let pkg_name = match spec {
                    DependencySpec::Alias { package, .. } => package.clone(),
                    _ => key.clone(),
                };
                if let Some(override_dir) = frontend::fetch::local_override_dir(&pkg_name, &anchor) {
                    dir_set.insert(override_dir.clone());
                    queue.push_back(override_dir);
                }
                if let DependencySpec::Path { path, .. } = spec {
                    queue.push_back(dir.join(path));
                }
            }
        }
    }
    let mut dirs: Vec<std::path::PathBuf> = dir_set.into_iter().collect();
    dirs.sort();
    dirs.dedup();
    let mut imported: Vec<(std::path::PathBuf, frontend::project::ProjectConfig)> = dirs
        .into_iter()
        .filter_map(|dir| frontend::project::ProjectConfig::load_from_dir(&dir).ok().flatten().map(|cfg| (dir, (*cfg).clone())))
        .filter(|(dir, cfg)| !requests_from_config(cfg, dir).is_empty())
        .collect();
    let entry_imports_std = entries.iter().any(|entry| {
        entry.is_file()
            && std::fs::read_to_string(entry)
                .map(|src| src.contains("@std/"))
                .unwrap_or(false)
    });
    if imported.is_empty() || entry_imports_std {
        let mut graph_dirs: Vec<std::path::PathBuf> = Vec::new();
        if let Some(graphs) = prebuilt {
            for graph in graphs {
                override_dirs_from_graph(graph, &anchor, &mut graph_dirs);
            }
        } else {
            graph_dirs.extend(direct_project_dirs(entries, &anchor));
        }
        for (_, dir) in frontend::fetch::used_local_override_dirs() {
            graph_dirs.push(dir);
        }
        graph_dirs.sort();
        graph_dirs.dedup();
        for dir in graph_dirs {
            if imported.iter().any(|(existing, _)| existing == &dir) {
                continue;
            }
            if let Some(cfg) = frontend::project::ProjectConfig::load_from_dir(&dir).ok().flatten()
                && !requests_from_config(&cfg, &dir).is_empty()
            {
                imported.push((dir, (*cfg).clone()));
            }
        }
    }
    imported
}

pub fn load_program_cfg(
    path: &str,
    opt_level: u8,
    entry: &str,
    cfg: &CompileConfig,
) -> Result<FileProgram, Vec<diagnostics::Diagnostic>> {
    load_program_cfg_failure(path, opt_level, entry, cfg).map_err(|f| f.into_diags())
}

pub fn load_program_cfg_failure(
    path: &str,
    opt_level: u8,
    entry: &str,
    cfg: &CompileConfig,
) -> Result<FileProgram, report::CompileFailure> {
    load_program_cfg_inner(path, opt_level, entry, cfg, None)
}

pub fn load_program_cfg_with_graph_failure(
    graph: frontend::modules::ModuleGraph,
    path: &str,
    opt_level: u8,
    entry: &str,
    cfg: &CompileConfig,
) -> Result<FileProgram, report::CompileFailure> {
    load_program_cfg_inner(path, opt_level, entry, cfg, Some(Ok(graph)))
}

pub fn load_program_cfg_with_graph_result_failure(
    graph: Result<frontend::modules::ModuleGraph, Vec<diagnostics::Diagnostic>>,
    path: &str,
    opt_level: u8,
    entry: &str,
    cfg: &CompileConfig,
) -> Result<FileProgram, report::CompileFailure> {
    load_program_cfg_inner(path, opt_level, entry, cfg, Some(graph))
}

fn graph_root_matches_path(graph_root: &std::path::Path, path: &str) -> bool {
    let target = std::path::Path::new(path);
    let graph_canon = std::fs::canonicalize(graph_root).unwrap_or_else(|_| graph_root.to_path_buf());
    let path_canon = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    graph_canon == path_canon
}

fn load_program_cfg_inner(
    path: &str,
    opt_level: u8,
    entry: &str,
    cfg: &CompileConfig,
    prebuilt: Option<Result<frontend::modules::ModuleGraph, Vec<diagnostics::Diagnostic>>>,
) -> Result<FileProgram, report::CompileFailure> {
    let mut profiler = cfg.profiler();
    let cache_ctx = match &prebuilt {
        None => run_lir_cache::context(path, opt_level, entry, cfg),
        Some(Ok(graph)) if graph_root_matches_path(&graph.root, path) => {
            run_lir_cache::context(path, opt_level, entry, cfg)
        }
        Some(_) => None,
    };
    if let Some(ctx) = &cache_ctx {
        if let Some(cached) = run_lir_cache::load(ctx, cfg.jobs) {
            for pass in [
                "lex_parse",
                "typecheck",
                "syntax_expand",
                "comptime_expand",
                "desugar",
                "sema_check",
                "lower",
                "opt_pipeline",
                "verify",
            ] {
                profiler.start(pass);
                profiler.stop();
            }
            profiler.note("lir_cache_hit", 1);
            if cfg.time_passes {
                let mut n = 0usize;
                for p in &cached.source_paths {
                    if let Ok(src) = std::fs::read_to_string(p) {
                        n += src.lines().count();
                    }
                }
                profiler.set_lines(n);
            }
            let debug = if cfg.debug {
                let file = cached
                    .root
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "main.rnx".to_string());
                let dir = cached
                    .root
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| ".".to_string());
                let lines = cached
                    .fn_lines
                    .iter()
                    .map(|(k, v)| (std::sync::Arc::clone(k), (v.line, v.col)))
                    .collect();
                Some(llvm::codegen::DebugInfo { file, dir, lines })
            } else {
                None
            };
            let native_libs = lir::instr::native_libs(&cached.module);
            let perf_diags = lir::perflint::to_diagnostics(&cached.module.perf_lints);
            return Ok(FileProgram {
                lir: cached.module,
                warnings: cached.warnings,
                perf_diags,
                profiler,
                debug,
                native_libs,
                decl_files: cached.decl_files,
                fn_lines: cached.fn_lines,
                source_paths: cached.source_paths,
                root: cached.root,
            });
        }
    }
    profiler.start("lex_parse");
    let graph = match prebuilt {
        Some(result) => result,
        None => {
            if cfg.bench_harness.is_some() {
                let keep = harness_prelude_keep();
                frontend::modules::ModuleGraph::build_collecting_parallel_with_keep(std::path::Path::new(path), cfg.jobs, &keep)
            } else {
                frontend::modules::ModuleGraph::build_collecting_parallel(std::path::Path::new(path), cfg.jobs)
            }
        }
    };
    let graph = match graph {
        Ok(g) => g,
        Err(errs) => return Err(report::CompileFailure::new(errs, None)),
    };
    let snapshot = Some(report::GraphSnapshot::from_graph(&graph));
    let base_dir = runtime::comptime::base_dir_for(&graph.root);
    let total_lines_pre = cfg.time_passes.then(|| {
        let mut n = 0;
        for f in &graph.files {
            if let Ok(src) = std::fs::read_to_string(&f.path) {
                n += src.lines().count();
            }
        }
        n
    });
    let fn_lines_pre = frontend::modules::fn_lines(&graph);
    let decl_files_pre = frontend::modules::merged_decl_files(&graph);
    let runtime_diags_pre = frontend::security::verify_runtime_imports(&graph);
    let isolation_diags_pre = graph.isolation_errors();
    let source_paths_pre: Vec<std::path::PathBuf> =
        graph.files.iter().map(|f| f.path.clone()).collect();
    let root_pre = graph.root.clone();
    let module = match graph.resolve_owned() {
        Ok(m) => m,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    profiler.stop();
    if let Some(total_lines) = total_lines_pre {
        profiler.set_lines(total_lines);
    }
    let debug = if cfg.debug {
        let file = root_pre
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "main.rnx".to_string());
        let dir = root_pre
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        let lines = fn_lines_pre
            .iter()
            .map(|(k, v)| (std::sync::Arc::clone(k), (v.line, v.col)))
            .collect();
        Some(llvm::codegen::DebugInfo { file, dir, lines })
    } else {
        None
    };
    profiler.start("typecheck");
    let mut module = module;
    frontend::harness::strip_tests(&mut module);
    match cfg.bench_harness.as_deref() {
        Some(filter) => {
            let filter = (!filter.is_empty()).then_some(filter);
            let benches = frontend::harness::collect_benches(&module, filter).map_err(|e| report::CompileFailure::new(vec![e], snapshot.clone()))?;
            frontend::bench::generate_bench_harness(&mut module, &benches).map_err(|e| report::CompileFailure::new(vec![e], snapshot.clone()))?;
        }
        None => frontend::harness::strip_benches(&mut module),
    }
    let dump = runtime::comptime::dump_dir_for(&base_dir, cfg.expand_macros);
    let exp_diags = crate::comptime::expand_all(&mut module, &base_dir, dump, Some(&mut profiler));
    let mut exp_errs: Vec<Diagnostic> = Vec::new();
    for d in exp_diags {
        if !d.code.is_warning() {
            exp_errs.push(d);
        }
    }
    if !exp_errs.is_empty() {
        return Err(report::CompileFailure::new(exp_errs, snapshot.clone()));
    }
    profiler.start("desugar");
    let mut errors = frontend::desugar::desugar(&mut module);
    profiler.stop();
    let mut warnings = Vec::new();
    if errors.is_empty() {
        profiler.start("sema_check");
        let surface = cabi_surface_for(std::path::Path::new(path));
        for d in frontend::semantic::check_with_files_and_surface(
            &module,
            &decl_files_pre,
            surface.as_deref(),
        ) {
            if d.code.is_warning() {
                warnings.push(d);
            } else {
                errors.push(d);
            }
        }
        profiler.stop();
        errors.extend(runtime_diags_pre);
    }
    profiler.stop();
    if !errors.is_empty() {
        return Err(report::CompileFailure::new(errors, snapshot.clone()));
    }
    profiler.start("lower");
    let lowered = match lir::lower::lower_parallel(&module, cfg.jobs) {
        Ok(l) => l,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    profiler.stop();
    drop(module);
    profiler.start("opt_pipeline");
    let mut lowered = lowered;
    let entry = resolve_entry(&lowered, entry);
    let opt_timings = lir::opt::optimize_lir_parallel_with_perf_scan(&mut lowered, opt_level, entry, cfg.jobs, cfg.perf_scan);
    record_opt_subs(&mut profiler, &opt_timings);
    profiler.stop();
    profiler.start("verify");
    errors.extend(lir::verify::verify_parallel(&lowered, cfg.jobs));
    profiler.stop();
    if errors.is_empty() {
        errors.extend(isolation_diags_pre);
    }
    if !errors.is_empty() {
        return Err(report::CompileFailure::new(errors, snapshot.clone()));
    }
    if let Some(ctx) = &cache_ctx {
        profiler.note("lir_cache_miss", 1);
        run_lir_cache::store(
            ctx,
            &lowered,
            &warnings,
            &decl_files_pre,
            &fn_lines_pre,
            &source_paths_pre,
            &root_pre,
        );
    }
    let native_libs = lir::instr::native_libs(&lowered);
    let perf_diags = lir::perflint::to_diagnostics(&lowered.perf_lints);
    let decl_files = decl_files_pre;
    let fn_lines = fn_lines_pre;
    let source_paths = source_paths_pre;
    let root = root_pre;
    Ok(FileProgram {
        lir: lowered,
        warnings,
        perf_diags,
        profiler,
        debug,
        native_libs,
        decl_files,
        fn_lines,
        source_paths,
        root,
    })
}

mod run_lir_cache {
    use diagnostics::{Code, Diagnostic, Span};
    use lir::instr::{
        ArithOp, AsmOperand, AsmRegKind, Block, CallData, CallTarget, ClassDesc, CmpOp, ConvertKind,
        EnumDesc, FieldDesc, FloatKind, ForeignFn, Function, IfaceMethod, InlineAsmData, Instr,
        InterfaceDesc, IsDecision, LirType, Lit, MethodRef, Module, NamespaceDesc, NsExport, NsKind,
        NumKind, SwitchPat, Terminator, VariantDesc, VecKind, VecOp, VecUnaryOp,
    };
    use lir::perflint::{
        MissedReason, MissedReduction, PerfCode, PerfLint, ReceiptKind, TransformReceipt,
    };
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    const MAGIC: &[u8; 8] = b"RNXLIR01";
    const FORMAT_VERSION: u32 = 8;
    const MAX_ENTRIES: usize = 1 << 20;
    const MAX_BLOB: usize = 256 << 20;
    const MAX_TYPE_DEPTH: usize = 64;

    pub struct Ctx {
        pub key: String,
        pub file: PathBuf,
        pub root: PathBuf,
    }

    pub struct Cached {
        pub module: Module,
        pub warnings: Vec<Diagnostic>,
        pub decl_files: diagnostics::DeclFiles,
        pub fn_lines: BTreeMap<Arc<str>, frontend::modules::FnLine>,
        pub source_paths: Vec<PathBuf>,
        pub root: PathBuf,
        pub project_root: PathBuf,
    }

    pub fn enabled() -> bool {
        match std::env::var("RNX_LIR_CACHE") {
            Ok(v) => {
                let v = v.trim().to_ascii_lowercase();
                !(v == "0" || v == "off" || v == "no" || v == "false")
            }
            Err(_) => true,
        }
    }

    pub fn context(
        path: &str,
        opt_level: u8,
        entry: &str,
        cfg: &crate::CompileConfig,
    ) -> Option<Ctx> {
        if !enabled() || cfg.bench_harness.is_some() || cfg.expand_macros {
            return None;
        }
        let input = Path::new(path);
        let anchor = if input.is_file() {
            input
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
        } else if input.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            input.to_path_buf()
        };
        let root = frontend::project::find_project_root(&anchor).unwrap_or(anchor);
        let mut owned: Vec<Vec<u8>> = Vec::new();
        owned.push(b"run-lir-cache-v2".to_vec());
        owned.push(std::fs::read(input).unwrap_or_default());
        owned.push(
            frontend::cache::key_rel_path(&root, input)
                .into_bytes(),
        );
        owned.push(
            std::fs::read(root.join(frontend::project::MANIFEST_FILE)).unwrap_or_default(),
        );
        owned.push(std::fs::read(root.join("Project.deplock")).unwrap_or_default());
        owned.push(frontend::cache::hash_src_tree(&root));
        let manifest = frontend::project::load_manifest(&root)
            .ok()
            .flatten()
            .and_then(|m| m.project);
        if let Some(proj) = &manifest {
            for (name, target) in &proj.entries.bins {
                owned.push(name.as_bytes().to_vec());
                owned.push(std::fs::read(root.join(target)).unwrap_or_default());
            }
            if let Some(lib) = proj.entries.lib.as_deref() {
                owned.push(lib.as_bytes().to_vec());
                owned.push(std::fs::read(root.join(lib)).unwrap_or_default());
            }
            if let Some(cabi) = proj.entries.cabi.as_deref() {
                owned.push(cabi.as_bytes().to_vec());
                owned.push(std::fs::read(root.join(cabi)).unwrap_or_default());
            }
            for (name, spec) in &proj.dependencies {
                let dep_path = match spec {
                    frontend::project::DependencySpec::Path { path, .. } => {
                        Some(path.clone())
                    }
                    frontend::project::DependencySpec::Alias { .. } => {
                        let scope = frontend::project::find_workspace_root(&root)
                            .unwrap_or_else(|| root.clone());
                        match frontend::modules::resolve_alias_spec(
                            &scope,
                            proj,
                            name,
                            &mut Vec::new(),
                        ) {
                            Ok((_, frontend::project::DependencySpec::Path { path, .. })) => {
                                Some(path)
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some(dep) = dep_path {
                    owned.push(name.as_bytes().to_vec());
                    let dep_root = root.join(dep);
                    owned.push(
                        std::fs::read(dep_root.join(frontend::project::MANIFEST_FILE))
                            .unwrap_or_default(),
                    );
                    owned.push(frontend::cache::hash_src_tree(&dep_root));
                }
            }
        }
        owned.push(entry.as_bytes().to_vec());
        owned.push(format!("perf-scan={}", cfg.perf_scan).into_bytes());
        owned.push(
            format!("resolved={}", frontend::cache::output_config_fingerprint()).into_bytes(),
        );
        if let Ok(vendor) = std::env::var("RNX_VENDOR_DIR") {
            if !vendor.is_empty() {
                owned.push(frontend::cache::hash_src_tree(Path::new(&vendor)));
            }
        }
        owned.push(sysroot::Sysroot::discover(None).identity().into_bytes());
        owned.push(format!("runtime-sha256={}", crate::runtime_archive_hash()).into_bytes());
        owned.push(format!("runtime-abi={}", runtime::archive::ABI).into_bytes());
        let host = linker::host_triple().0;
        owned.extend(frontend::cache::toolchain_parts(
            false,
            opt_level,
            None,
            &host,
            cfg.debug,
            env!("CARGO_PKG_VERSION"),
            crate::runtime_archive_hash(),
            llvm::LLVM_VERSION,
        ));
        let parts: Vec<&[u8]> = owned.iter().map(|b| b.as_slice()).collect();
        let key = frontend::cache::fingerprint_hex(&parts);
        let file = frontend::cache::project_cache_dir(&root)
            .join("run-lir")
            .join(format!("{key}.bin"));
        let rebase_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        Some(Ctx { key, file, root: rebase_root })
    }

    pub fn load(ctx: &Ctx, jobs: usize) -> Option<Cached> {
        let data = std::fs::read(&ctx.file).ok()?;
        let mut cached = decode_bundle(&data, &ctx.key)?;
        rebase(&mut cached, &ctx.root);
        if lir::verify::verify_parallel(&cached.module, jobs).is_empty() {
            Some(cached)
        } else {
            None
        }
    }

    fn rebase(cached: &mut Cached, current_root: &Path) {
        let stored_root = cached.project_root.clone();
        if stored_root.as_os_str().is_empty() {
            return;
        }
        let rebased = |p: &Path| {
            frontend::depcache::rebase_path_under(p, &stored_root, current_root)
        };
        for d in &mut cached.warnings {
            if let Some(file) = &d.file {
                d.file = Some(rebased(file));
            }
        }
        for file in cached.decl_files.values_mut() {
            *file = rebased(file);
        }
        for p in &mut cached.source_paths {
            *p = rebased(p);
        }
        cached.root = rebased(&cached.root);
    }

    fn project_root_for(entry: &Path) -> PathBuf {
        let dir = if entry.is_dir() {
            entry.to_path_buf()
        } else {
            entry
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
        };
        frontend::project::find_project_root(&dir).unwrap_or(dir)
    }

    pub fn store(
        ctx: &Ctx,
        module: &Module,
        warnings: &[Diagnostic],
        decl_files: &diagnostics::DeclFiles,
        fn_lines: &BTreeMap<Arc<str>, frontend::modules::FnLine>,
        source_paths: &[PathBuf],
        root: &Path,
    ) {
        let bytes = encode_bundle(&ctx.key, module, warnings, decl_files, fn_lines, source_paths, root);
        if let Ok(path) = std::env::var("RNX_LIR_TEXT_OUT") {
            if !path.is_empty() {
                let _ = std::fs::write(&path, lir::dump::dump_module(module));
            }
        }
        let Some(parent) = ctx.file.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        let tmp = parent.join(format!(
            "{}.tmp-{}",
            ctx.file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "entry.bin".to_string()),
            std::process::id()
        ));
        if std::fs::write(&tmp, &bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &ctx.file);
        }
    }

    fn put_str(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u64).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    fn put_u8(out: &mut Vec<u8>, v: u8) {
        out.push(v);
    }

    fn put_bool(out: &mut Vec<u8>, v: bool) {
        out.push(u8::from(v));
    }

    fn put_u32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn put_u64(out: &mut Vec<u8>, v: u64) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn put_i64(out: &mut Vec<u8>, v: i64) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn put_usize(out: &mut Vec<u8>, v: usize) {
        put_u64(out, v as u64);
    }

    fn put_count(out: &mut Vec<u8>, n: usize) {
        put_u64(out, n as u64);
    }

    fn put_span(out: &mut Vec<u8>, s: Span) {
        put_u32(out, s.start);
        put_u32(out, s.end);
    }

    fn put_opt_span(out: &mut Vec<u8>, s: Option<Span>) {
        match s {
            Some(s) => {
                put_u8(out, 1);
                put_span(out, s);
            }
            None => put_u8(out, 0),
        }
    }

    fn put_opt_str(out: &mut Vec<u8>, s: Option<&str>) {
        match s {
            Some(s) => {
                put_u8(out, 1);
                put_str(out, s);
            }
            None => put_u8(out, 0),
        }
    }

    fn put_opt_usize(out: &mut Vec<u8>, v: Option<usize>) {
        match v {
            Some(v) => {
                put_u8(out, 1);
                put_usize(out, v);
            }
            None => put_u8(out, 0),
        }
    }

    fn put_float_kind(out: &mut Vec<u8>, k: FloatKind) {
        put_u8(out, match k {
            FloatKind::Strict => 0,
            FloatKind::Fast => 1,
        });
    }

    fn put_ty(out: &mut Vec<u8>, t: &LirType) {
        match t {
            LirType::I64 => put_u8(out, 1),
            LirType::U64 => put_u8(out, 2),
            LirType::I8 => put_u8(out, 3),
            LirType::F64(k) => {
                put_u8(out, 4);
                put_float_kind(out, *k);
            }
            LirType::F32(k) => {
                put_u8(out, 22);
                put_float_kind(out, *k);
            }
            LirType::Bool => put_u8(out, 5),
            LirType::Str => put_u8(out, 6),
            LirType::Null => put_u8(out, 7),
            LirType::Any => put_u8(out, 8),
            LirType::Obj(n) => {
                put_u8(out, 9);
                put_str(out, n);
            }
            LirType::Enum(id) => {
                put_u8(out, 10);
                put_usize(out, *id);
            }
            LirType::Pointer(inner) => {
                put_u8(out, 11);
                put_ty(out, inner);
            }
            LirType::Pool => put_u8(out, 12),
            LirType::Vec4f => put_u8(out, 13),
            LirType::Vec4i => put_u8(out, 14),
            LirType::Array(inner) => {
                put_u8(out, 15);
                put_ty(out, inner);
            }
            LirType::Tuple(items) => {
                put_u8(out, 16);
                put_count(out, items.len());
                for t in items.iter() {
                    put_ty(out, t);
                }
            }
            LirType::Closure => put_u8(out, 17),
            LirType::GenRef(c) => {
                put_u8(out, 18);
                put_opt_str(out, c.as_deref());
            }
            LirType::Range => put_u8(out, 19),
            LirType::Error => put_u8(out, 20),
            LirType::Void => put_u8(out, 21),
        }
    }

    fn put_tys(out: &mut Vec<u8>, tys: &[LirType]) {
        put_count(out, tys.len());
        for t in tys {
            put_ty(out, t);
        }
    }

    fn put_lit(out: &mut Vec<u8>, l: &Lit) {
        match l {
            Lit::Int(v) => {
                put_u8(out, 1);
                put_i64(out, *v);
            }
            Lit::UInt(v) => {
                put_u8(out, 2);
                put_u64(out, *v);
            }
            Lit::Float(v, k) => {
                put_u8(out, 3);
                put_u64(out, v.to_bits());
                put_float_kind(out, *k);
            }
            Lit::Bool(v) => {
                put_u8(out, 4);
                put_bool(out, *v);
            }
            Lit::Str(s) => {
                put_u8(out, 5);
                put_str(out, s);
            }
            Lit::Null => put_u8(out, 6),
        }
    }

    fn put_locals(out: &mut Vec<u8>, v: &[u32]) {
        put_count(out, v.len());
        for x in v {
            put_u32(out, *x);
        }
    }

    fn put_strs<S: AsRef<str>>(out: &mut Vec<u8>, v: &[S]) {
        put_count(out, v.len());
        for s in v {
            put_str(out, s.as_ref());
        }
    }

    fn put_usizes(out: &mut Vec<u8>, v: &[usize]) {
        put_count(out, v.len());
        for x in v {
            put_usize(out, *x);
        }
    }

    struct Cursor<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl<'a> Cursor<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            if n > MAX_BLOB || self.pos.checked_add(n)? > self.data.len() {
                return None;
            }
            let s = &self.data[self.pos..self.pos + n];
            self.pos += n;
            Some(s)
        }

        fn u8v(&mut self) -> Option<u8> {
            Some(self.take(1)?[0])
        }

        fn boolv(&mut self) -> Option<bool> {
            match self.u8v()? {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            }
        }

        fn u32v(&mut self) -> Option<u32> {
            let raw: [u8; 4] = self.take(4)?.try_into().ok()?;
            Some(u32::from_le_bytes(raw))
        }

        fn u64v(&mut self) -> Option<u64> {
            let raw: [u8; 8] = self.take(8)?.try_into().ok()?;
            Some(u64::from_le_bytes(raw))
        }

        fn i64v(&mut self) -> Option<i64> {
            let raw: [u8; 8] = self.take(8)?.try_into().ok()?;
            Some(i64::from_le_bytes(raw))
        }

        fn usizev(&mut self) -> Option<usize> {
            usize::try_from(self.u64v()?).ok()
        }

        fn count(&mut self) -> Option<usize> {
            let n = self.u64v()? as usize;
            if n > MAX_ENTRIES {
                return None;
            }
            Some(n)
        }

        fn strv(&mut self) -> Option<String> {
            let n = self.u64v()? as usize;
            let b = self.take(n)?;
            std::str::from_utf8(b).ok().map(|s| s.to_string())
        }

        fn spanv(&mut self) -> Option<Span> {
            Some(Span {
                start: self.u32v()?,
                end: self.u32v()?,
            })
        }

        fn opt_span(&mut self) -> Option<Option<Span>> {
            match self.u8v()? {
                0 => Some(None),
                1 => Some(Some(self.spanv()?)),
                _ => None,
            }
        }

        fn opt_str(&mut self) -> Option<Option<String>> {
            match self.u8v()? {
                0 => Some(None),
                1 => Some(Some(self.strv()?)),
                _ => None,
            }
        }

        fn opt_usize(&mut self) -> Option<Option<usize>> {
            match self.u8v()? {
                0 => Some(None),
                1 => Some(Some(self.usizev()?)),
                _ => None,
            }
        }

        fn float_kind(&mut self) -> Option<FloatKind> {
            match self.u8v()? {
                0 => Some(FloatKind::Strict),
                1 => Some(FloatKind::Fast),
                _ => None,
            }
        }

        fn ty(&mut self, depth: usize) -> Option<LirType> {
            if depth > MAX_TYPE_DEPTH {
                return None;
            }
            Some(match self.u8v()? {
                1 => LirType::I64,
                2 => LirType::U64,
                3 => LirType::I8,
                4 => LirType::F64(self.float_kind()?),
                22 => LirType::F32(self.float_kind()?),
                5 => LirType::Bool,
                6 => LirType::Str,
                7 => LirType::Null,
                8 => LirType::Any,
                9 => LirType::Obj(self.strv()?.into()),
                10 => LirType::Enum(self.usizev()?),
                11 => LirType::Pointer(Arc::new(self.ty(depth + 1)?)),
                12 => LirType::Pool,
                13 => LirType::Vec4f,
                14 => LirType::Vec4i,
                15 => LirType::Array(Arc::new(self.ty(depth + 1)?)),
                16 => {
                    let n = self.count()?;
                    let mut items = Vec::with_capacity(n.min(64));
                    for _ in 0..n {
                        items.push(self.ty(depth + 1)?);
                    }
                    LirType::Tuple(Arc::from(items))
                }
                17 => LirType::Closure,
                18 => LirType::GenRef(self.opt_str()?.map(|s| s.into())),
                19 => LirType::Range,
                20 => LirType::Error,
                21 => LirType::Void,
                _ => return None,
            })
        }

        fn tys(&mut self) -> Option<Vec<LirType>> {
            let n = self.count()?;
            let mut out = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                out.push(self.ty(0)?);
            }
            Some(out)
        }

        fn lit(&mut self) -> Option<Lit> {
            Some(match self.u8v()? {
                1 => Lit::Int(self.i64v()?),
                2 => Lit::UInt(self.u64v()?),
                3 => Lit::Float(f64::from_bits(self.u64v()?), self.float_kind()?),
                4 => Lit::Bool(self.boolv()?),
                5 => Lit::Str(std::sync::Arc::from(self.strv()?.as_str())),
                6 => Lit::Null,
                _ => return None,
            })
        }

        fn locals(&mut self) -> Option<Vec<u32>> {
            let n = self.count()?;
            let mut out = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                out.push(self.u32v()?);
            }
            Some(out)
        }

        fn strs(&mut self) -> Option<Vec<String>> {
            let n = self.count()?;
            let mut out = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                out.push(self.strv()?);
            }
            Some(out)
        }

        fn usizes(&mut self) -> Option<Vec<usize>> {
            let n = self.count()?;
            let mut out = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                out.push(self.usizev()?);
            }
            Some(out)
        }
    }

    fn put_num_kind(out: &mut Vec<u8>, k: NumKind) {
        match k {
            NumKind::Int => put_u8(out, 0),
            NumKind::UInt => put_u8(out, 1),
            NumKind::Float(fk) => {
                put_u8(out, 2);
                put_float_kind(out, fk);
            }
        }
    }

    fn num_kind(c: &mut Cursor) -> Option<NumKind> {
        Some(match c.u8v()? {
            0 => NumKind::Int,
            1 => NumKind::UInt,
            2 => NumKind::Float(c.float_kind()?),
            _ => return None,
        })
    }

    fn put_arith(out: &mut Vec<u8>, op: ArithOp) {
        put_u8(out, match op {
            ArithOp::Add => 0,
            ArithOp::Sub => 1,
            ArithOp::Mul => 2,
            ArithOp::Div => 3,
            ArithOp::Mod => 4,
            ArithOp::BitAnd => 5,
            ArithOp::BitOr => 6,
            ArithOp::BitXor => 7,
            ArithOp::Shl => 8,
            ArithOp::Shr => 9,
            ArithOp::Zshr => 10,
        });
    }

    fn arith(c: &mut Cursor) -> Option<ArithOp> {
        Some(match c.u8v()? {
            0 => ArithOp::Add,
            1 => ArithOp::Sub,
            2 => ArithOp::Mul,
            3 => ArithOp::Div,
            4 => ArithOp::Mod,
            5 => ArithOp::BitAnd,
            6 => ArithOp::BitOr,
            7 => ArithOp::BitXor,
            8 => ArithOp::Shl,
            9 => ArithOp::Shr,
            10 => ArithOp::Zshr,
            _ => return None,
        })
    }

    fn put_cmp(out: &mut Vec<u8>, op: CmpOp) {
        put_u8(out, match op {
            CmpOp::Eq => 0,
            CmpOp::NotEq => 1,
            CmpOp::Lt => 2,
            CmpOp::LtEq => 3,
            CmpOp::Gt => 4,
            CmpOp::GtEq => 5,
        });
    }

    fn cmp(c: &mut Cursor) -> Option<CmpOp> {
        Some(match c.u8v()? {
            0 => CmpOp::Eq,
            1 => CmpOp::NotEq,
            2 => CmpOp::Lt,
            3 => CmpOp::LtEq,
            4 => CmpOp::Gt,
            5 => CmpOp::GtEq,
            _ => return None,
        })
    }

    fn put_convert(out: &mut Vec<u8>, k: ConvertKind) {
        match k {
            ConvertKind::IntToFloat(fk) => {
                put_u8(out, 0);
                put_float_kind(out, fk);
            }
            ConvertKind::FloatToInt => put_u8(out, 1),
            ConvertKind::F32ToF64 => put_u8(out, 2),
            ConvertKind::F64ToF32 => put_u8(out, 3),
        }
    }

    fn convert(c: &mut Cursor) -> Option<ConvertKind> {
        Some(match c.u8v()? {
            0 => ConvertKind::IntToFloat(c.float_kind()?),
            1 => ConvertKind::FloatToInt,
            2 => ConvertKind::F32ToF64,
            3 => ConvertKind::F64ToF32,
            _ => return None,
        })
    }

    fn put_vec_kind(out: &mut Vec<u8>, k: VecKind) {
        put_u8(out, match k {
            VecKind::F => 0,
            VecKind::I => 1,
        });
    }

    fn vec_kind(c: &mut Cursor) -> Option<VecKind> {
        Some(match c.u8v()? {
            0 => VecKind::F,
            1 => VecKind::I,
            _ => return None,
        })
    }

    fn put_vec_op(out: &mut Vec<u8>, op: VecOp) {
        put_u8(out, match op {
            VecOp::Add => 0,
            VecOp::Sub => 1,
            VecOp::Mul => 2,
            VecOp::Div => 3,
            VecOp::Min => 4,
            VecOp::Max => 5,
        });
    }

    fn vec_op(c: &mut Cursor) -> Option<VecOp> {
        Some(match c.u8v()? {
            0 => VecOp::Add,
            1 => VecOp::Sub,
            2 => VecOp::Mul,
            3 => VecOp::Div,
            4 => VecOp::Min,
            5 => VecOp::Max,
            _ => return None,
        })
    }

    fn put_vec_unary(out: &mut Vec<u8>, op: VecUnaryOp) {
        put_u8(out, match op {
            VecUnaryOp::Sqrt => 0,
        });
    }

    fn vec_unary(c: &mut Cursor) -> Option<VecUnaryOp> {
        Some(match c.u8v()? {
            0 => VecUnaryOp::Sqrt,
            _ => return None,
        })
    }

    fn put_is_decision(out: &mut Vec<u8>, d: &IsDecision) {
        match d {
            IsDecision::Const(v) => {
                put_u8(out, 0);
                put_bool(out, *v);
            }
            IsDecision::Tag(v) => {
                put_u8(out, 1);
                put_i64(out, *v);
            }
            IsDecision::Class(ci) => {
                put_u8(out, 2);
                put_usize(out, *ci);
            }
            IsDecision::Iface(ii) => {
                put_u8(out, 3);
                put_usize(out, *ii);
            }
            IsDecision::EnumVar { enu, variant } => {
                put_u8(out, 4);
                put_usize(out, *enu);
                put_usize(out, *variant);
            }
        }
    }

    fn is_decision(c: &mut Cursor) -> Option<IsDecision> {
        Some(match c.u8v()? {
            0 => IsDecision::Const(c.boolv()?),
            1 => IsDecision::Tag(c.i64v()?),
            2 => IsDecision::Class(c.usizev()?),
            3 => IsDecision::Iface(c.usizev()?),
            4 => IsDecision::EnumVar {
                enu: c.usizev()?,
                variant: c.usizev()?,
            },
            _ => return None,
        })
    }

    fn put_call_target(out: &mut Vec<u8>, t: &CallTarget) {
        match t {
            CallTarget::Fn(id) => {
                put_u8(out, 0);
                put_usize(out, *id);
            }
            CallTarget::Method { class, method } => {
                put_u8(out, 1);
                put_usize(out, *class);
                put_usize(out, *method);
            }
            CallTarget::Dyn { obj, method } => {
                put_u8(out, 2);
                put_u32(out, *obj);
                put_str(out, method);
            }
            CallTarget::Builtin(name) => {
                put_u8(out, 3);
                put_str(out, name);
            }
            CallTarget::Value(v) => {
                put_u8(out, 4);
                put_u32(out, *v);
            }
            CallTarget::Foreign { lib, symbol } => {
                put_u8(out, 5);
                put_str(out, lib);
                put_str(out, symbol);
            }
        }
    }

    fn call_target(c: &mut Cursor) -> Option<CallTarget> {
        Some(match c.u8v()? {
            0 => CallTarget::Fn(c.usizev()?),
            1 => CallTarget::Method {
                class: c.usizev()?,
                method: c.usizev()?,
            },
            2 => CallTarget::Dyn {
                obj: c.u32v()?,
                method: c.strv()?.into(),
            },
            3 => CallTarget::Builtin(c.strv()?.into()),
            4 => CallTarget::Value(c.u32v()?),
            5 => CallTarget::Foreign {
                lib: c.strv()?.into(),
                symbol: c.strv()?.into(),
            },
            _ => return None,
        })
    }

    fn put_instr(out: &mut Vec<u8>, ins: &Instr) {
        macro_rules! head {
            ($tag:expr, $span:expr) => {{
                put_u8(out, $tag);
                put_span(out, $span);
            }};
        }
        match ins {
            Instr::Const { span, dst, lit } => {
                head!(1, *span);
                put_u32(out, *dst);
                put_lit(out, lit);
            }
            Instr::Copy { span, dst, src } => {
                head!(2, *span);
                put_u32(out, *dst);
                put_u32(out, *src);
            }
            Instr::Cast { span, dst, src } => {
                head!(3, *span);
                put_u32(out, *dst);
                put_u32(out, *src);
            }
            Instr::Convert { span, dst, src, kind } => {
                head!(4, *span);
                put_u32(out, *dst);
                put_u32(out, *src);
                put_convert(out, *kind);
            }
            Instr::Arith { span, op, kind, dst, lhs, rhs } => {
                head!(5, *span);
                put_arith(out, *op);
                put_num_kind(out, *kind);
                put_u32(out, *dst);
                put_u32(out, *lhs);
                put_u32(out, *rhs);
            }
            Instr::Fma { span, dst, a, b, c } => {
                head!(6, *span);
                put_u32(out, *dst);
                put_u32(out, *a);
                put_u32(out, *b);
                put_u32(out, *c);
            }
            Instr::Cmp { span, op, kind, dst, lhs, rhs } => {
                head!(7, *span);
                put_cmp(out, *op);
                put_num_kind(out, *kind);
                put_u32(out, *dst);
                put_u32(out, *lhs);
                put_u32(out, *rhs);
            }
            Instr::Not { span, dst, src } => {
                head!(8, *span);
                put_u32(out, *dst);
                put_u32(out, *src);
            }
            Instr::Neg { span, kind, dst, src } => {
                head!(9, *span);
                put_num_kind(out, *kind);
                put_u32(out, *dst);
                put_u32(out, *src);
            }
            Instr::Concat { span, dst, lhs, rhs } => {
                head!(10, *span);
                put_u32(out, *dst);
                put_u32(out, *lhs);
                put_u32(out, *rhs);
            }
            Instr::ToStr { span, dst, src } => {
                head!(11, *span);
                put_u32(out, *dst);
                put_u32(out, *src);
            }
            Instr::Range { span, dst, lo, hi, inclusive } => {
                head!(12, *span);
                put_u32(out, *dst);
                put_u32(out, *lo);
                put_u32(out, *hi);
                put_bool(out, *inclusive);
            }
            Instr::Stride { span, dst, range, step } => {
                head!(13, *span);
                put_u32(out, *dst);
                put_u32(out, *range);
                put_u32(out, *step);
            }
            Instr::ArrayNew { span, dst, cap, elem_size } => {
                head!(14, *span);
                put_u32(out, *dst);
                put_usize(out, *cap);
                put_usize(out, *elem_size);
            }
            Instr::ArrayPush { span, arr, value, elem_size } => {
                head!(15, *span);
                put_u32(out, *arr);
                put_u32(out, *value);
                put_usize(out, *elem_size);
            }
            Instr::ArrayPop { span, dst, arr } => {
                head!(16, *span);
                put_u32(out, *dst);
                put_u32(out, *arr);
            }
            Instr::ArrayLen { span, dst, arr } => {
                head!(17, *span);
                put_u32(out, *dst);
                put_u32(out, *arr);
            }
            Instr::ArrayGet { span, dst, arr, index, elem_size, unchecked } => {
                head!(18, *span);
                put_u32(out, *dst);
                put_u32(out, *arr);
                put_u32(out, *index);
                put_usize(out, *elem_size);
                put_bool(out, *unchecked);
            }
            Instr::ArraySet { span, arr, index, value, elem_size, unchecked } => {
                head!(19, *span);
                put_u32(out, *arr);
                put_u32(out, *index);
                put_u32(out, *value);
                put_usize(out, *elem_size);
                put_bool(out, *unchecked);
            }
            Instr::ObjNew { span, dst, class, instance_size } => {
                head!(20, *span);
                put_u32(out, *dst);
                put_usize(out, *class);
                put_usize(out, *instance_size);
            }
            Instr::ObjNewArena { span, dst, arena, class, instance_size } => {
                head!(68, *span);
                put_u32(out, *dst);
                put_u32(out, *arena);
                put_usize(out, *class);
                put_usize(out, *instance_size);
            }
            Instr::StackAlloc { span, dst, class, instance_size } => {
                head!(21, *span);
                put_u32(out, *dst);
                put_usize(out, *class);
                put_usize(out, *instance_size);
            }
            Instr::EnumNew { span, dst, enu, variant, payload } => {
                head!(22, *span);
                put_u32(out, *dst);
                put_usize(out, *enu);
                put_usize(out, *variant);
                put_locals(out, payload);
            }
            Instr::EnumPayload { span, dst, scrut, index } => {
                head!(23, *span);
                put_u32(out, *dst);
                put_u32(out, *scrut);
                put_usize(out, *index);
            }
            Instr::EnumTag { span, dst, scrut } => {
                head!(24, *span);
                put_u32(out, *dst);
                put_u32(out, *scrut);
            }
            Instr::Extract { span, dst, base, index, field } => {
                head!(25, *span);
                put_u32(out, *dst);
                put_u32(out, *base);
                put_usize(out, *index);
                put_str(out, field);
            }
            Instr::AddrOf { span, dst, src } => {
                head!(26, *span);
                put_u32(out, *dst);
                put_u32(out, *src);
            }
            Instr::PtrLoad { span, dst, ptr, volatile } => {
                head!(27, *span);
                put_u32(out, *dst);
                put_u32(out, *ptr);
                put_bool(out, *volatile);
            }
            Instr::PtrStore { span, ptr, val, volatile } => {
                head!(28, *span);
                put_u32(out, *ptr);
                put_u32(out, *val);
                put_bool(out, *volatile);
            }
            Instr::RangeLo { span, dst, range } => {
                head!(29, *span);
                put_u32(out, *dst);
                put_u32(out, *range);
            }
            Instr::RangeHi { span, dst, range } => {
                head!(30, *span);
                put_u32(out, *dst);
                put_u32(out, *range);
            }
            Instr::RangeStep { span, dst, range } => {
                head!(31, *span);
                put_u32(out, *dst);
                put_u32(out, *range);
            }
            Instr::GetField { span, dst, obj, field } => {
                head!(32, *span);
                put_u32(out, *dst);
                put_u32(out, *obj);
                put_usize(out, *field);
            }
            Instr::GetFieldByName { span, dst, obj, field } => {
                head!(33, *span);
                put_u32(out, *dst);
                put_u32(out, *obj);
                put_str(out, field);
            }
            Instr::SetField { span, obj, field, value } => {
                head!(34, *span);
                put_u32(out, *obj);
                put_usize(out, *field);
                put_u32(out, *value);
            }
            Instr::SetFieldByName { span, obj, field, value } => {
                head!(35, *span);
                put_u32(out, *obj);
                put_str(out, field);
                put_u32(out, *value);
            }
            Instr::ClosureNew { span, dst, func, captures, decay, decay_this } => {
                head!(36, *span);
                put_u32(out, *dst);
                put_usize(out, *func);
                put_locals(out, captures);
                put_bool(out, *decay);
                put_bool(out, *decay_this);
            }
            Instr::Call(cd) => {
                head!(37, cd.span);
                put_locals(out, &cd.dsts);
                match cd.err {
                    Some(e) => {
                        put_u8(out, 1);
                        put_u32(out, e);
                    }
                    None => put_u8(out, 0),
                }
                put_call_target(out, &cd.target);
                put_locals(out, &cd.args);
            }
            Instr::GenRefOf { span, dst, obj } => {
                head!(38, *span);
                put_u32(out, *dst);
                put_u32(out, *obj);
            }
            Instr::GenRefEmpty { span, dst } => {
                head!(39, *span);
                put_u32(out, *dst);
            }
            Instr::GenRefGet { span, dst, gref } => {
                head!(40, *span);
                put_u32(out, *dst);
                put_u32(out, *gref);
            }
            Instr::GenRefInvalidate { span, obj } => {
                head!(41, *span);
                put_u32(out, *obj);
            }
            Instr::ThreadSpawn { span, dst, func, closure, ret_tag } => {
                head!(42, *span);
                put_u32(out, *dst);
                put_usize(out, *func);
                match closure {
                    Some(v) => {
                        put_u8(out, 1);
                        put_u32(out, *v);
                    }
                    None => put_u8(out, 0),
                }
                put_u32(out, *ret_tag);
            }
            Instr::ThreadJoin { span, dst, handle } => {
                head!(43, *span);
                put_u32(out, *dst);
                put_u32(out, *handle);
            }
            Instr::PoolInit { span, dst, id, workers } => {
                head!(44, *span);
                put_u32(out, *dst);
                put_u32(out, *id);
                put_u32(out, *workers);
            }
            Instr::PoolSubmit { span, dst, pool, func, arg, closure, ret_tag } => {
                head!(45, *span);
                put_u32(out, *dst);
                put_u32(out, *pool);
                put_usize(out, *func);
                match arg {
                    Some(v) => {
                        put_u8(out, 1);
                        put_u32(out, *v);
                    }
                    None => put_u8(out, 0),
                }
                match closure {
                    Some(v) => {
                        put_u8(out, 1);
                        put_u32(out, *v);
                    }
                    None => put_u8(out, 0),
                }
                put_u32(out, *ret_tag);
            }
            Instr::PoolParallelFor { span, pool, start, end, chunk, func, closure } => {
                head!(46, *span);
                put_u32(out, *pool);
                put_u32(out, *start);
                put_u32(out, *end);
                put_u32(out, *chunk);
                put_usize(out, *func);
                match closure {
                    Some(v) => {
                        put_u8(out, 1);
                        put_u32(out, *v);
                    }
                    None => put_u8(out, 0),
                }
            }
            Instr::PoolJoin { span, pool } => {
                head!(47, *span);
                put_u32(out, *pool);
            }
            Instr::PoolShutdown { span, pool } => {
                head!(48, *span);
                put_u32(out, *pool);
            }
            Instr::VecNew { span, dst, kind, x, y, z, w } => {
                head!(49, *span);
                put_u32(out, *dst);
                put_vec_kind(out, *kind);
                put_u32(out, *x);
                put_u32(out, *y);
                put_u32(out, *z);
                put_u32(out, *w);
            }
            Instr::VecSplat { span, dst, kind, val } => {
                head!(50, *span);
                put_u32(out, *dst);
                put_vec_kind(out, *kind);
                put_u32(out, *val);
            }
            Instr::VecExtract { span, dst, vec, lane } => {
                head!(51, *span);
                put_u32(out, *dst);
                put_u32(out, *vec);
                put_u32(out, *lane);
            }
            Instr::VecInsert { span, dst, vec, lane, val } => {
                head!(52, *span);
                put_u32(out, *dst);
                put_u32(out, *vec);
                put_u8(out, *lane);
                put_u32(out, *val);
            }
            Instr::VecArith { span, dst, op, kind, lhs, rhs } => {
                head!(53, *span);
                put_u32(out, *dst);
                put_vec_op(out, *op);
                put_vec_kind(out, *kind);
                put_u32(out, *lhs);
                put_u32(out, *rhs);
            }
            Instr::VecUnary { span, dst, op, src } => {
                head!(54, *span);
                put_u32(out, *dst);
                put_vec_unary(out, *op);
                put_u32(out, *src);
            }
            Instr::VecDot { span, dst, lhs, rhs } => {
                head!(55, *span);
                put_u32(out, *dst);
                put_u32(out, *lhs);
                put_u32(out, *rhs);
            }
            Instr::ReleaseField { span, obj, field, local, } => {
                head!(56, *span);
                put_u32(out, *obj);
                put_usize(out, *field);
                put_u32(out, *local as u32);
            }
            Instr::Retain { span, obj, local, } => {
                head!(57, *span);
                put_u32(out, *obj);
                put_u32(out, *local as u32);
            }
            Instr::Release { span, obj, local, } => {
                head!(58, *span);
                put_u32(out, *obj);
                put_u32(out, *local as u32);
            }
            Instr::ReleaseAs { span, obj, class, local, } => {
                head!(59, *span);
                put_u32(out, *obj);
                put_usize(out, *class);
                put_u32(out, *local as u32);
            }
            Instr::Defer { span, body } => {
                head!(60, *span);
                put_count(out, body.len());
                for b in body.iter() {
                    put_instr(out, b);
                }
            }
            Instr::RunDefers { span, keep } => {
                head!(61, *span);
                put_usize(out, *keep);
            }
            Instr::Assert { span, cond, message } => {
                head!(62, *span);
                put_u32(out, *cond);
                put_u32(out, *message);
            }
            Instr::Panic { span, message } => {
                head!(63, *span);
                put_u32(out, *message);
            }
            Instr::StaticLoad { span, dst, slot } => {
                head!(64, *span);
                put_u32(out, *dst);
                put_usize(out, *slot);
            }
            Instr::StaticStore { span, slot, src } => {
                head!(65, *span);
                put_usize(out, *slot);
                put_u32(out, *src);
            }
            Instr::TlsLoad { span, dst, slot } => {
                head!(69, *span);
                put_u32(out, *dst);
                put_usize(out, *slot);
            }
            Instr::TlsStore { span, slot, src } => {
                head!(70, *span);
                put_usize(out, *slot);
                put_u32(out, *src);
            }
            Instr::InlineAsm(data) => {
                let span = data.span;
                head!(66, span);
                put_str(out, &data.arch);
                put_str(out, &data.mnemonic);
                put_u32(out, data.implicit_tail);
                put_count(out, {
                    let n = data.operands.len();
                    n
                });
                for op in &data.operands {
                    match op {
                        AsmOperand::Reg {
                            idx,
                            reg,
                            src,
                            out: dst,
                            kind,
                        } => {
                            put_u8(out, 1);
                            put_u32(out, *idx);
                            put_i64(out, *reg);
                            put_u32(out, *src);
                            put_u32(out, *dst);
                            put_u8(
                                out,
                                match kind {
                                    AsmRegKind::Reg => 1,
                                    AsmRegKind::WReg => 2,
                                    AsmRegKind::VReg => 3,
                                },
                            );
                        }
                        AsmOperand::Imm { src } => {
                            put_u8(out, 2);
                            put_u32(out, *src);
                        }
                        AsmOperand::Mem { addr } => {
                            put_u8(out, 3);
                            put_u32(out, *addr);
                        }
                        AsmOperand::Sym { name } => {
                            put_u8(out, 4);
                            put_str(out, name);
                        }
                        AsmOperand::Label { name } => {
                            put_u8(out, 5);
                            put_str(out, name);
                        }
                    }
                }
            }
            Instr::AsmLabel { span, name } => {
                head!(67, *span);
                put_str(out, name);
            }
        }
    }

    fn opt_local(c: &mut Cursor) -> Option<Option<u32>> {
        match c.u8v()? {
            0 => Some(None),
            1 => Some(Some(c.u32v()?)),
            _ => None,
        }
    }

    fn instr(c: &mut Cursor, depth: usize) -> Option<Instr> {
        if depth > 16 {
            return None;
        }
        let tag = c.u8v()?;
        let span = c.spanv()?;
        Some(match tag {
            1 => Instr::Const { span, dst: c.u32v()?, lit: c.lit()? },
            2 => Instr::Copy { span, dst: c.u32v()?, src: c.u32v()? },
            3 => Instr::Cast { span, dst: c.u32v()?, src: c.u32v()? },
            4 => Instr::Convert { span, dst: c.u32v()?, src: c.u32v()?, kind: convert(c)? },
            5 => Instr::Arith { span, op: arith(c)?, kind: num_kind(c)?, dst: c.u32v()?, lhs: c.u32v()?, rhs: c.u32v()? },
            6 => Instr::Fma { span, dst: c.u32v()?, a: c.u32v()?, b: c.u32v()?, c: c.u32v()? },
            7 => Instr::Cmp { span, op: cmp(c)?, kind: num_kind(c)?, dst: c.u32v()?, lhs: c.u32v()?, rhs: c.u32v()? },
            8 => Instr::Not { span, dst: c.u32v()?, src: c.u32v()? },
            9 => Instr::Neg { span, kind: num_kind(c)?, dst: c.u32v()?, src: c.u32v()? },
            10 => Instr::Concat { span, dst: c.u32v()?, lhs: c.u32v()?, rhs: c.u32v()? },
            11 => Instr::ToStr { span, dst: c.u32v()?, src: c.u32v()? },
            12 => Instr::Range { span, dst: c.u32v()?, lo: c.u32v()?, hi: c.u32v()?, inclusive: c.boolv()? },
            13 => Instr::Stride { span, dst: c.u32v()?, range: c.u32v()?, step: c.u32v()? },
            14 => Instr::ArrayNew { span, dst: c.u32v()?, cap: c.usizev()?, elem_size: c.usizev()? },
            15 => Instr::ArrayPush { span, arr: c.u32v()?, value: c.u32v()?, elem_size: c.usizev()? },
            16 => Instr::ArrayPop { span, dst: c.u32v()?, arr: c.u32v()? },
            17 => Instr::ArrayLen { span, dst: c.u32v()?, arr: c.u32v()? },
            18 => Instr::ArrayGet { span, dst: c.u32v()?, arr: c.u32v()?, index: c.u32v()?, elem_size: c.usizev()?, unchecked: c.boolv()? },
            19 => Instr::ArraySet { span, arr: c.u32v()?, index: c.u32v()?, value: c.u32v()?, elem_size: c.usizev()?, unchecked: c.boolv()? },
            20 => Instr::ObjNew { span, dst: c.u32v()?, class: c.usizev()?, instance_size: c.usizev()? },
            68 => Instr::ObjNewArena { span, dst: c.u32v()?, arena: c.u32v()?, class: c.usizev()?, instance_size: c.usizev()? },
            21 => Instr::StackAlloc { span, dst: c.u32v()?, class: c.usizev()?, instance_size: c.usizev()? },
            22 => Instr::EnumNew { span, dst: c.u32v()?, enu: c.usizev()?, variant: c.usizev()?, payload: c.locals()? },
            23 => Instr::EnumPayload { span, dst: c.u32v()?, scrut: c.u32v()?, index: c.usizev()? },
            24 => Instr::EnumTag { span, dst: c.u32v()?, scrut: c.u32v()? },
            25 => Instr::Extract { span, dst: c.u32v()?, base: c.u32v()?, index: c.usizev()?, field: c.strv()?.into() },
            26 => Instr::AddrOf { span, dst: c.u32v()?, src: c.u32v()? },
            27 => Instr::PtrLoad { span, dst: c.u32v()?, ptr: c.u32v()?, volatile: c.boolv()? },
            28 => Instr::PtrStore { span, ptr: c.u32v()?, val: c.u32v()?, volatile: c.boolv()? },
            29 => Instr::RangeLo { span, dst: c.u32v()?, range: c.u32v()? },
            30 => Instr::RangeHi { span, dst: c.u32v()?, range: c.u32v()? },
            31 => Instr::RangeStep { span, dst: c.u32v()?, range: c.u32v()? },
            32 => Instr::GetField { span, dst: c.u32v()?, obj: c.u32v()?, field: c.usizev()? },
            33 => Instr::GetFieldByName { span, dst: c.u32v()?, obj: c.u32v()?, field: c.strv()?.into() },
            34 => Instr::SetField { span, obj: c.u32v()?, field: c.usizev()?, value: c.u32v()? },
            35 => Instr::SetFieldByName { span, obj: c.u32v()?, field: c.strv()?.into(), value: c.u32v()? },
            36 => Instr::ClosureNew { span, dst: c.u32v()?, func: c.usizev()?, captures: c.locals()?, decay: c.boolv()?, decay_this: c.boolv()? },
            37 => Instr::Call(Box::new(CallData { span, dsts: c.locals()?, err: opt_local(c)?, target: call_target(c)?, args: c.locals()? })),
            38 => Instr::GenRefOf { span, dst: c.u32v()?, obj: c.u32v()? },
            39 => Instr::GenRefEmpty { span, dst: c.u32v()? },
            40 => Instr::GenRefGet { span, dst: c.u32v()?, gref: c.u32v()? },
            41 => Instr::GenRefInvalidate { span, obj: c.u32v()? },
            42 => Instr::ThreadSpawn { span, dst: c.u32v()?, func: c.usizev()?, closure: opt_local(c)?, ret_tag: c.u32v()? },
            43 => Instr::ThreadJoin { span, dst: c.u32v()?, handle: c.u32v()? },
            44 => Instr::PoolInit { span, dst: c.u32v()?, id: c.u32v()?, workers: c.u32v()? },
            45 => Instr::PoolSubmit { span, dst: c.u32v()?, pool: c.u32v()?, func: c.usizev()?, arg: opt_local(c)?, closure: opt_local(c)?, ret_tag: c.u32v()? },
            46 => Instr::PoolParallelFor { span, pool: c.u32v()?, start: c.u32v()?, end: c.u32v()?, chunk: c.u32v()?, func: c.usizev()?, closure: opt_local(c)? },
            47 => Instr::PoolJoin { span, pool: c.u32v()? },
            48 => Instr::PoolShutdown { span, pool: c.u32v()? },
            49 => Instr::VecNew { span, dst: c.u32v()?, kind: vec_kind(c)?, x: c.u32v()?, y: c.u32v()?, z: c.u32v()?, w: c.u32v()? },
            50 => Instr::VecSplat { span, dst: c.u32v()?, kind: vec_kind(c)?, val: c.u32v()? },
            51 => Instr::VecExtract { span, dst: c.u32v()?, vec: c.u32v()?, lane: c.u32v()? },
            52 => Instr::VecInsert { span, dst: c.u32v()?, vec: c.u32v()?, lane: c.u8v()?, val: c.u32v()? },
            53 => Instr::VecArith { span, dst: c.u32v()?, op: vec_op(c)?, kind: vec_kind(c)?, lhs: c.u32v()?, rhs: c.u32v()? },
            54 => Instr::VecUnary { span, dst: c.u32v()?, op: vec_unary(c)?, src: c.u32v()? },
            55 => Instr::VecDot { span, dst: c.u32v()?, lhs: c.u32v()?, rhs: c.u32v()? },
            56 => Instr::ReleaseField { span, obj: c.u32v()?, field: c.usizev()?, local: c.u32v()? != 0 },
            57 => Instr::Retain { span, obj: c.u32v()?, local: c.u32v()? != 0 },
            58 => Instr::Release { span, obj: c.u32v()?, local: c.u32v()? != 0 },
            59 => Instr::ReleaseAs { span, obj: c.u32v()?, class: c.usizev()?, local: c.u32v()? != 0 },
            60 => {
                let n = c.count()?;
                let mut body = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    body.push(instr(c, depth + 1)?);
                }
                Instr::Defer { span, body: std::sync::Arc::from(body) }
            }
            61 => Instr::RunDefers { span, keep: c.usizev()? },
            62 => Instr::Assert { span, cond: c.u32v()?, message: c.u32v()? },
            63 => Instr::Panic { span, message: c.u32v()? },
            64 => Instr::StaticLoad { span, dst: c.u32v()?, slot: c.usizev()? },
            65 => Instr::StaticStore { span, slot: c.usizev()?, src: c.u32v()? },
            69 => Instr::TlsLoad { span, dst: c.u32v()?, slot: c.usizev()? },
            70 => Instr::TlsStore { span, slot: c.usizev()?, src: c.u32v()? },
            66 => {
                let arch: Arc<str> = Arc::from(c.strv()?.as_str());
                let mnemonic: Arc<str> = Arc::from(c.strv()?.as_str());
                let implicit_tail = c.u32v()?;
                let n = c.usizev()?;
                let mut operands = Vec::with_capacity(n);
                for _ in 0..n {
                    operands.push(match c.u8v()? {
                        1 => AsmOperand::Reg {
                            idx: c.u32v()?,
                            reg: c.i64v()?,
                            src: c.u32v()?,
                            out: c.u32v()?,
                            kind: match c.u8v()? {
                                1 => AsmRegKind::Reg,
                                2 => AsmRegKind::WReg,
                                3 => AsmRegKind::VReg,
                                _ => return None,
                            },
                        },
                        2 => AsmOperand::Imm { src: c.u32v()? },
                        3 => AsmOperand::Mem { addr: c.u32v()? },
                        4 => AsmOperand::Sym { name: c.strv()?.into() },
                        5 => AsmOperand::Label { name: c.strv()?.into() },
                        _ => return None,
                    });
                }
                Instr::InlineAsm(Box::new(InlineAsmData {
                    span,
                    arch,
                    mnemonic,
                    operands,
                    implicit_tail,
                }))
            }
            67 => Instr::AsmLabel { span, name: c.strv()?.into() },
            _ => return None,
        })
    }

    fn put_switch_pat(out: &mut Vec<u8>, p: &SwitchPat) {
        match p {
            SwitchPat::Int(v) => {
                put_u8(out, 0);
                put_i64(out, *v);
            }
            SwitchPat::Is { tag, source, check } => {
                put_u8(out, 1);
                put_str(out, tag);
                put_u32(out, *source);
                put_is_decision(out, check);
            }
            SwitchPat::Range { lo, hi, inclusive } => {
                put_u8(out, 2);
                put_i64(out, *lo);
                put_i64(out, *hi);
                put_bool(out, *inclusive);
            }
            SwitchPat::Enum { enu, variant } => {
                put_u8(out, 3);
                put_usize(out, *enu);
                put_usize(out, *variant);
            }
        }
    }

    fn switch_pat(c: &mut Cursor) -> Option<SwitchPat> {
        Some(match c.u8v()? {
            0 => SwitchPat::Int(c.i64v()?),
            1 => SwitchPat::Is {
                tag: c.strv()?.into(),
                source: c.u32v()?,
                check: is_decision(c)?,
            },
            2 => SwitchPat::Range {
                lo: c.i64v()?,
                hi: c.i64v()?,
                inclusive: c.boolv()?,
            },
            3 => SwitchPat::Enum {
                enu: c.usizev()?,
                variant: c.usizev()?,
            },
            _ => return None,
        })
    }

    fn put_term(out: &mut Vec<u8>, t: &Terminator) {
        match t {
            Terminator::Ret(v) => {
                put_u8(out, 0);
                put_locals(out, v);
            }
            Terminator::Br(bb) => {
                put_u8(out, 1);
                put_usize(out, *bb);
            }
            Terminator::BrIf { span, cond, then_bb, else_bb } => {
                put_u8(out, 2);
                put_span(out, *span);
                put_u32(out, *cond);
                put_usize(out, *then_bb);
                put_usize(out, *else_bb);
            }
            Terminator::BrErr { span, err, catch_bb, catch_bind, next_bb, depth } => {
                put_u8(out, 3);
                put_span(out, *span);
                put_u32(out, *err);
                put_usize(out, *catch_bb);
                put_u32(out, *catch_bind);
                put_usize(out, *next_bb);
                put_usize(out, *depth);
            }
            Terminator::Switch { span, scrut, cases, default } => {
                put_u8(out, 4);
                put_span(out, *span);
                put_u32(out, *scrut);
                put_count(out, cases.len());
                for (pat, bb) in cases {
                    put_switch_pat(out, pat);
                    put_usize(out, *bb);
                }
                put_usize(out, *default);
            }
            Terminator::Throw { span, src, catch } => {
                put_u8(out, 5);
                put_span(out, *span);
                put_u32(out, *src);
                match catch {
                    Some((bb, local, depth)) => {
                        put_u8(out, 1);
                        put_usize(out, *bb);
                        put_u32(out, *local);
                        put_usize(out, *depth);
                    }
                    None => put_u8(out, 0),
                }
            }
            Terminator::Rethrow { span, catch_bb, err, depth } => {
                put_u8(out, 6);
                put_span(out, *span);
                put_usize(out, *catch_bb);
                put_u32(out, *err);
                put_usize(out, *depth);
            }
            Terminator::Unreachable { span } => {
                put_u8(out, 7);
                put_span(out, *span);
            }
        }
    }

    fn term(c: &mut Cursor) -> Option<Terminator> {
        Some(match c.u8v()? {
            0 => Terminator::Ret(c.locals()?),
            1 => Terminator::Br(c.usizev()?),
            2 => Terminator::BrIf {
                span: c.spanv()?,
                cond: c.u32v()?,
                then_bb: c.usizev()?,
                else_bb: c.usizev()?,
            },
            3 => Terminator::BrErr {
                span: c.spanv()?,
                err: c.u32v()?,
                catch_bb: c.usizev()?,
                catch_bind: c.u32v()?,
                next_bb: c.usizev()?,
                depth: c.usizev()?,
            },
            4 => {
                let span = c.spanv()?;
                let scrut = c.u32v()?;
                let n = c.count()?;
                let mut cases = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    let pat = switch_pat(c)?;
                    let bb = c.usizev()?;
                    cases.push((pat, bb));
                }
                Terminator::Switch {
                    span,
                    scrut,
                    cases,
                    default: c.usizev()?,
                }
            }
            5 => {
                let span = c.spanv()?;
                let src = c.u32v()?;
                let catch = match c.u8v()? {
                    0 => None,
                    1 => Some((c.usizev()?, c.u32v()?, c.usizev()?)),
                    _ => return None,
                };
                Terminator::Throw { span, src, catch }
            }
            6 => Terminator::Rethrow {
                span: c.spanv()?,
                catch_bb: c.usizev()?,
                err: c.u32v()?,
                depth: c.usizev()?,
            },
            7 => Terminator::Unreachable { span: c.spanv()? },
            _ => return None,
        })
    }

    fn put_function(out: &mut Vec<u8>, f: &Function) {
        put_str(out, &f.name);
        put_tys(out, &f.params);
        put_tys(out, &f.sig_params);
        put_ty(out, &f.ret);
        put_bool(out, f.throws);
        put_bool(out, f.is_unsafe);
        put_bool(out, f.method_self);
        put_bool(out, f.is_pub);
        put_bool(out, f.is_closure);
        put_strs(out, &f.target_features);
        put_bool(out, f.naked);
        put_str(out, &f.section);
        put_usize(out, f.align);
        put_bool(out, f.asm_export.is_some());
        if let Some(name) = &f.asm_export {
            put_str(out, name);
        }
        put_tys(out, &f.locals);
        put_count(out, f.blocks.len());
        for b in &f.blocks {
            put_count(out, b.instrs.len());
            for ins in &b.instrs {
                put_instr(out, ins);
            }
            put_term(out, &b.term);
        }
    }

    fn function(c: &mut Cursor) -> Option<Function> {
        let name = c.strv()?;
        let params = Arc::from(c.tys()?);
        let sig_params = Arc::from(c.tys()?);
        let ret = c.ty(0)?;
        let throws = c.boolv()?;
        let is_unsafe = c.boolv()?;
        let method_self = c.boolv()?;
        let is_pub = c.boolv()?;
        let is_closure = c.boolv()?;
        let target_features: Arc<[_]> = c.strs()?.into_iter().map(Arc::from).collect();
        let naked = c.boolv()?;
        let section: Arc<str> = c.strv()?.into();
        let align = c.usizev()?;
        let asm_export: Option<Arc<str>> = if c.boolv()? { Some(c.strv()?.into()) } else { None };
        let locals = c.tys()?;
        let nb = c.count()?;
        let mut blocks = Vec::with_capacity(nb.min(64));
        for _ in 0..nb {
            let ni = c.count()?;
            let mut instrs = Vec::with_capacity(ni.min(64));
            for _ in 0..ni {
                instrs.push(instr(c, 0)?);
            }
            let t = term(c)?;
            blocks.push(Block { instrs, term: t });
        }
        Some(Function {
            name: name.into(),
            params,
            sig_params,
            ret,
            throws,
            is_unsafe,
            method_self,
            is_pub,
            is_closure,
            target_features,
            naked,
            section,
            align,
            asm_export,
            locals,
            blocks,
        })
    }

    fn put_opt_usize_map(out: &mut Vec<u8>, m: &BTreeMap<Arc<str>, usize>) {
        put_count(out, m.len());
        for (k, v) in m {
            put_str(out, k);
            put_usize(out, *v);
        }
    }

    fn usize_map(c: &mut Cursor) -> Option<BTreeMap<Arc<str>, usize>> {
        let n = c.count()?;
        let mut out = BTreeMap::new();
        for _ in 0..n {
            let k = c.strv()?;
            if out.contains_key(k.as_str()) {
                return None;
            }
            let v = c.usizev()?;
            out.insert(k.into(), v);
        }
        Some(out)
    }

    fn put_module(out: &mut Vec<u8>, m: &Module) {
        put_count(out, m.classes.len());
        for cl in &m.classes {
            put_str(out, &cl.name);
            put_bool(out, cl.is_struct);
            put_strs(out, &cl.type_params);
            put_count(out, cl.fields.len());
            for fld in &cl.fields {
                put_str(out, &fld.name);
                put_ty(out, &fld.ty);
                put_bool(out, fld.private);
                put_str(out, &fld.owner);
            }
            put_opt_usize_map(out, &cl.field_index);
            put_count(out, cl.methods.len());
            for (name, mr) in &cl.methods {
                put_str(out, name);
                put_usize(out, mr.id);
                put_bool(out, mr.private);
                put_str(out, &mr.owner);
            }
            put_opt_usize(out, cl.deinit);
            put_opt_usize(out, cl.dtor);
            put_usizes(out, &cl.ifaces);
            put_opt_usize(out, cl.parent);
        }
        put_opt_usize_map(out, &m.class_index);
        put_count(out, m.specializations.len());
        for ((a, b), v) in &m.specializations {
            put_str(out, a);
            put_str(out, b);
            put_str(out, v);
        }
        put_count(out, m.interfaces.len());
        for it in &m.interfaces {
            put_str(out, &it.name);
            put_strs(out, &it.type_params);
            put_count(out, it.methods.len());
            for mm in &it.methods {
                put_str(out, &mm.name);
                put_tys(out, &mm.params);
                put_ty(out, &mm.ret);
                put_bool(out, mm.throws);
            }
            put_opt_usize_map(out, &it.method_index);
        }
        put_opt_usize_map(out, &m.interface_index);
        put_count(out, m.enums.len());
        for e in &m.enums {
            put_str(out, &e.name);
            put_count(out, e.variants.len());
            for v in &e.variants {
                put_str(out, &v.name);
                put_tys(out, &v.payload);
            }
            put_opt_usize_map(out, &e.variant_index);
            put_opt_usize(out, e.dtor);
        }
        put_opt_usize_map(out, &m.enum_index);
        put_count(out, m.functions.len());
        for f in &m.functions {
            put_function(out, f);
        }
        put_opt_usize_map(out, &m.fn_index);
        put_opt_usize_map(out, &m.array_dtors);
        put_count(out, m.foreign.len());
        for fr in &m.foreign {
            put_str(out, &fr.local);
            put_str(out, &fr.lib);
            put_str(out, &fr.symbol);
            put_tys(out, &fr.params);
            put_ty(out, &fr.ret);
        }
        put_opt_usize_map(out, &m.foreign_index);
        put_count(out, m.namespaces.len());
        for (k, ns) in &m.namespaces {
            put_str(out, k);
            put_str(out, &ns.alias);
            put_str(out, &ns.key);
            put_count(out, ns.exports.len());
            for ex in &ns.exports {
                put_str(out, &ex.name);
                match &ex.kind {
                    NsKind::Function => put_u8(out, 0),
                    NsKind::Class => put_u8(out, 1),
                    NsKind::Enum => put_u8(out, 2),
                    NsKind::Const(lit) => {
                        put_u8(out, 3);
                        put_lit(out, lit);
                    }
                }
            }
        }
        put_tys(out, &m.statics);
        put_count(out, m.transform_receipts.len());
        for r in &m.transform_receipts {
            put_str(out, &r.func);
            put_u8(out, match r.kind {
                ReceiptKind::AccumV1 => 0,
                ReceiptKind::AccumPeel => 1,
                ReceiptKind::BceVersioned => 2,
            });
            put_span(out, r.span);
        }
        put_count(out, m.missed_reductions.len());
        for r in &m.missed_reductions {
            put_str(out, &r.func);
            put_u8(out, match r.reason {
                MissedReason::Alias => 0,
                MissedReason::ZeroInit => 1,
                MissedReason::CostGate => 2,
                MissedReason::SubscriptRole => 3,
            });
            put_span(out, r.span);
            put_i64(out, r.inner_trip);
            put_opt_span(out, r.alloc);
        }
        put_count(out, m.perf_lints.len());
        for l in &m.perf_lints {
            put_str(out, &l.func);
            put_u8(out, match l.code {
                PerfCode::P101 => 0,
                PerfCode::P102 => 1,
                PerfCode::P201 => 2,
                PerfCode::P202 => 3,
                PerfCode::P203 => 4,
            });
            put_span(out, l.span);
            put_str(out, &l.message);
            put_str(out, &l.hint);
        }
    }

    fn module(c: &mut Cursor) -> Option<Module> {
        let mut out = Module::default();
        let nc = c.count()?;
        let mut classes = Vec::with_capacity(nc.min(64));
        for _ in 0..nc {
            let name = c.strv()?;
            let is_struct = c.boolv()?;
            let type_params = c.strs()?;
            let nf = c.count()?;
            let mut fields = Vec::with_capacity(nf.min(64));
            for _ in 0..nf {
                fields.push(FieldDesc {
                    name: c.strv()?.into(),
                    ty: c.ty(0)?,
                    private: c.boolv()?,
                    owner: c.strv()?.into(),
                });
            }
            let field_index = usize_map(c)?;
            let nm = c.count()?;
            let mut methods = BTreeMap::new();
            for _ in 0..nm {
                let k = c.strv()?;
                if methods.contains_key(k.as_str()) {
                    return None;
                }
                methods.insert(k.into(), MethodRef {
                    id: c.usizev()?,
                    private: c.boolv()?,
                    owner: c.strv()?.into(),
                });
            }
            classes.push(ClassDesc {
                name: name.into(),
                is_struct,
                type_params: type_params.into_iter().map(Arc::from).collect(),
                fields,
                field_index,
                methods,
                deinit: c.opt_usize()?,
                dtor: c.opt_usize()?,
                ifaces: c.usizes()?,
                parent: c.opt_usize()?,
            });
        }
        out.classes = classes;
        out.class_index = usize_map(c)?;
        let nspec = c.count()?;
        let mut specializations = BTreeMap::new();
        for _ in 0..nspec {
            let a = c.strv()?;
            let b = c.strv()?;
            let v = c.strv()?;
            if specializations.contains_key(&(Arc::from(a.as_str()), Arc::from(b.as_str()))) {
                return None;
            }
            specializations.insert((a.into(), b.into()), v.into());
        }
        out.specializations = specializations;
        let ni = c.count()?;
        let mut interfaces = Vec::with_capacity(ni.min(64));
        for _ in 0..ni {
            let name = c.strv()?;
            let type_params = c.strs()?;
            let nm = c.count()?;
            let mut methods = Vec::with_capacity(nm.min(64));
            for _ in 0..nm {
                methods.push(IfaceMethod {
                    name: c.strv()?.into(),
                    params: Arc::from(c.tys()?),
                    ret: c.ty(0)?,
                    throws: c.boolv()?,
                });
            }
            interfaces.push(InterfaceDesc {
                name: name.into(),
                type_params: type_params.into_iter().map(Arc::from).collect(),
                methods,
                method_index: usize_map(c)?,
            });
        }
        out.interfaces = interfaces;
        out.interface_index = usize_map(c)?;
        let ne = c.count()?;
        let mut enums = Vec::with_capacity(ne.min(64));
        for _ in 0..ne {
            let name = c.strv()?;
            let nv = c.count()?;
            let mut variants = Vec::with_capacity(nv.min(64));
            for _ in 0..nv {
                variants.push(VariantDesc {
                    name: c.strv()?.into(),
                    payload: Arc::from(c.tys()?),
                });
            }
            enums.push(EnumDesc {
                name: name.into(),
                variants,
                variant_index: usize_map(c)?,
                dtor: c.opt_usize()?,
            });
        }
        out.enums = enums;
        out.enum_index = usize_map(c)?;
        let nfn = c.count()?;
        let mut functions = Vec::with_capacity(nfn.min(64));
        for _ in 0..nfn {
            functions.push(function(c)?);
        }
        out.functions = functions;
        out.fn_index = usize_map(c)?;
        out.array_dtors = usize_map(c)?;
        let nfo = c.count()?;
        let mut foreign = Vec::with_capacity(nfo.min(64));
        for _ in 0..nfo {
            foreign.push(ForeignFn {
                local: c.strv()?.into(),
                lib: c.strv()?.into(),
                symbol: c.strv()?.into(),
                params: Arc::from(c.tys()?),
                ret: c.ty(0)?,
            });
        }
        out.foreign = foreign;
        out.foreign_index = usize_map(c)?;
        let nns = c.count()?;
        let mut namespaces = BTreeMap::new();
        for _ in 0..nns {
            let k = c.strv()?;
            if namespaces.contains_key(k.as_str()) {
                return None;
            }
            let alias = c.strv()?;
            let key = c.strv()?;
            let nx = c.count()?;
            let mut exports = Vec::with_capacity(nx.min(64));
            for _ in 0..nx {
                let name = c.strv()?;
                let kind = match c.u8v()? {
                    0 => NsKind::Function,
                    1 => NsKind::Class,
                    2 => NsKind::Enum,
                    3 => NsKind::Const(c.lit()?),
                    _ => return None,
                };
                exports.push(NsExport { name: name.into(), kind });
            }
            namespaces.insert(k.into(), NamespaceDesc { alias: alias.into(), key: key.into(), exports });
        }
        out.namespaces = namespaces;
        out.statics = Arc::from(c.tys()?);
        let nr = c.count()?;
        let mut receipts = Vec::with_capacity(nr.min(64));
        for _ in 0..nr {
            let func = c.strv()?;
            let kind = match c.u8v()? {
                0 => ReceiptKind::AccumV1,
                1 => ReceiptKind::AccumPeel,
                2 => ReceiptKind::BceVersioned,
                _ => return None,
            };
            receipts.push(TransformReceipt {
                func: func.into(),
                kind,
                span: c.spanv()?,
            });
        }
        out.transform_receipts = receipts;
        let nmr = c.count()?;
        let mut missed = Vec::with_capacity(nmr.min(64));
        for _ in 0..nmr {
            let func = c.strv()?;
            let reason = match c.u8v()? {
                0 => MissedReason::Alias,
                1 => MissedReason::ZeroInit,
                2 => MissedReason::CostGate,
                3 => MissedReason::SubscriptRole,
                _ => return None,
            };
            let span = c.spanv()?;
            let inner_trip = c.i64v()?;
            let alloc = c.opt_span()?;
            missed.push(MissedReduction {
                func: func.into(),
                reason,
                span,
                inner_trip,
                alloc,
            });
        }
        out.missed_reductions = missed;
        let npl = c.count()?;
        let mut lints = Vec::with_capacity(npl.min(64));
        for _ in 0..npl {
            let func = c.strv()?;
            let code = match c.u8v()? {
                0 => PerfCode::P101,
                1 => PerfCode::P102,
                2 => PerfCode::P201,
                3 => PerfCode::P202,
                4 => PerfCode::P203,
                _ => return None,
            };
            let span = c.spanv()?;
            let message = c.strv()?;
            let hint = c.strv()?;
            lints.push(PerfLint {
                func: func.into(),
                code,
                span,
                message,
                hint,
            });
        }
        out.perf_lints = lints;
        Some(out)
    }

    #[cfg(test)]
    fn encode_module(m: &Module) -> Vec<u8> {
        let mut out = Vec::new();
        put_module(&mut out, m);
        out
    }

    #[cfg(test)]
    fn decode_module(data: &[u8]) -> Option<Module> {
        let mut c = Cursor { data, pos: 0 };
        let m = module(&mut c)?;
        if c.pos != data.len() {
            return None;
        }
        Some(m)
    }

    fn put_diagnostic(out: &mut Vec<u8>, d: &Diagnostic) {
        put_str(out, d.code.as_str());
        put_str(out, &d.message);
        put_opt_span(out, d.span);
        put_opt_str(out, d.hint.as_deref());
        match &d.file {
            Some(f) => {
                put_u8(out, 1);
                put_str(out, &f.to_string_lossy());
            }
            None => put_u8(out, 0),
        }
    }

    fn diagnostic(c: &mut Cursor) -> Option<Diagnostic> {
        let code = Code::from_str(&c.strv()?)?;
        let message = c.strv()?;
        let span = c.opt_span()?;
        let hint = c.opt_str()?;
        let file = match c.u8v()? {
            0 => None,
            1 => Some(PathBuf::from(c.strv()?)),
            _ => return None,
        };
        Some(Diagnostic {
            code,
            message,
            span,
            hint,
            file,
        })
    }

    fn encode_bundle(
        key: &str,
        m: &Module,
        warnings: &[Diagnostic],
        decl_files: &diagnostics::DeclFiles,
        fn_lines: &BTreeMap<Arc<str>, frontend::modules::FnLine>,
        source_paths: &[PathBuf],
        root: &Path,
    ) -> Vec<u8> {
        let mut payload = Vec::new();
        put_str(&mut payload, &lir::codegen_hash::module_salt(m));
        let hashes: Vec<String> = m
            .functions
            .iter()
            .map(|f| lir::codegen_hash::fn_hash(f))
            .collect();
        put_strs(&mut payload, &hashes);
        put_module(&mut payload, m);
        put_count(&mut payload, warnings.len());
        for d in warnings {
            put_diagnostic(&mut payload, d);
        }
        put_count(&mut payload, decl_files.len());
        for ((start, end), file) in decl_files {
            put_u32(&mut payload, *start);
            put_u32(&mut payload, *end);
            put_str(&mut payload, &file.to_string_lossy());
        }
        put_count(&mut payload, fn_lines.len());
        for (name, fl) in fn_lines {
            put_str(&mut payload, name);
            put_u32(&mut payload, fl.line);
            put_u32(&mut payload, fl.col);
        }
        put_count(&mut payload, source_paths.len());
        for p in source_paths {
            put_str(&mut payload, &p.to_string_lossy());
        }
        put_str(&mut payload, &root.to_string_lossy());
        put_str(&mut payload, &project_root_for(root).to_string_lossy());
        let mut out = Vec::with_capacity(payload.len() + 64);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        put_str(&mut out, key);
        out.extend_from_slice(&payload);
        let digest = frontend::cache::fingerprint_hex(&[out.as_slice()]);
        out.extend_from_slice(digest.as_bytes());
        out
    }

    fn decode_bundle(data: &[u8], expected_key: &str) -> Option<Cached> {
        if data.len() < 64 {
            return None;
        }
        let (body, trailer) = data.split_at(data.len() - 64);
        if frontend::cache::fingerprint_hex(&[body]).as_bytes() != trailer {
            return None;
        }
        let mut c = Cursor { data: body, pos: 0 };
        if c.take(8)? != MAGIC {
            return None;
        }
        let raw: [u8; 4] = c.take(4)?.try_into().ok()?;
        if u32::from_le_bytes(raw) != FORMAT_VERSION {
            return None;
        }
        if c.strv()? != expected_key {
            return None;
        }
        let salt = c.strv()?;
        let hashes = c.strs()?;
        let m = module(&mut c)?;
        if lir::codegen_hash::module_salt(&m) != salt {
            return None;
        }
        if hashes.len() != m.functions.len() {
            return None;
        }
        for (f, h) in m.functions.iter().zip(hashes.iter()) {
            if &lir::codegen_hash::fn_hash(f) != h {
                return None;
            }
        }
        let nw = c.count()?;
        let mut warnings = Vec::with_capacity(nw.min(64));
        for _ in 0..nw {
            warnings.push(diagnostic(&mut c)?);
        }
        let nd = c.count()?;
        let mut decl_files = diagnostics::DeclFiles::new();
        for _ in 0..nd {
            let start = c.u32v()?;
            let end = c.u32v()?;
            let file = PathBuf::from(c.strv()?);
            if decl_files.insert((start, end), file).is_some() {
                return None;
            }
        }
        let nfl = c.count()?;
        let mut fn_lines = BTreeMap::new();
        for _ in 0..nfl {
            let name = c.strv()?;
            let line = c.u32v()?;
            let col = c.u32v()?;
            if fn_lines
                .insert(Arc::from(name), frontend::modules::FnLine { line, col })
                .is_some()
            {
                return None;
            }
        }
        let nsp = c.count()?;
        let mut source_paths = Vec::with_capacity(nsp.min(64));
        for _ in 0..nsp {
            source_paths.push(PathBuf::from(c.strv()?));
        }
        let root = PathBuf::from(c.strv()?);
        let project_root = PathBuf::from(c.strv()?);
        if c.pos != body.len() {
            return None;
        }
        Some(Cached {
            module: m,
            warnings,
            decl_files,
            fn_lines,
            source_paths,
            root,
            project_root,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn sp(n: u32) -> Span {
            Span {
                start: n,
                end: n + 1,
            }
        }

        fn all_tys() -> Vec<LirType> {
            vec![
                LirType::I64,
                LirType::U64,
                LirType::I8,
                LirType::F64(FloatKind::Strict),
                LirType::F64(FloatKind::Fast),
                LirType::Bool,
                LirType::Str,
                LirType::Null,
                LirType::Any,
                LirType::Obj("Widget".into()),
                LirType::Enum(0),
                LirType::Pointer(Arc::new(LirType::Array(Arc::new(LirType::I64)))),
                LirType::Pool,
                LirType::Vec4f,
                LirType::Vec4i,
                LirType::Array(Arc::new(LirType::Tuple(Arc::from(vec![LirType::I64, LirType::Str])))),
                LirType::Tuple(Arc::from(vec![LirType::Bool])),
                LirType::Closure,
                LirType::GenRef(Some("Widget".into())),
                LirType::GenRef(None),
                LirType::Range,
                LirType::Error,
                LirType::Void,
            ]
        }

        fn synthetic() -> Module {
            let s = sp(3);
            let instrs = vec![
                Instr::Const { span: s, dst: 0, lit: Lit::Int(-5) },
                Instr::Const { span: s, dst: 1, lit: Lit::UInt(9) },
                Instr::Const { span: s, dst: 2, lit: Lit::Float(-0.0, FloatKind::Fast) },
                Instr::Const { span: s, dst: 3, lit: Lit::Bool(true) },
                Instr::Const { span: s, dst: 4, lit: Lit::Str(std::sync::Arc::from("hi")) },
                Instr::Const { span: s, dst: 5, lit: Lit::Null },
                Instr::Copy { span: s, dst: 6, src: 0 },
                Instr::Cast { span: s, dst: 6, src: 0 },
                Instr::Convert { span: s, dst: 6, src: 2, kind: ConvertKind::IntToFloat(FloatKind::Strict) },
                Instr::Convert { span: s, dst: 6, src: 2, kind: ConvertKind::FloatToInt },
                Instr::Arith { span: s, op: ArithOp::Zshr, kind: NumKind::Float(FloatKind::Fast), dst: 6, lhs: 0, rhs: 1 },
                Instr::Arith { span: s, op: ArithOp::BitXor, kind: NumKind::UInt, dst: 6, lhs: 0, rhs: 1 },
                Instr::Fma { span: s, dst: 6, a: 0, b: 1, c: 2 },
                Instr::Cmp { span: s, op: CmpOp::GtEq, kind: NumKind::Int, dst: 6, lhs: 0, rhs: 1 },
                Instr::Not { span: s, dst: 6, src: 0 },
                Instr::Neg { span: s, kind: NumKind::Int, dst: 6, src: 0 },
                Instr::Concat { span: s, dst: 6, lhs: 0, rhs: 1 },
                Instr::ToStr { span: s, dst: 6, src: 0 },
                Instr::Range { span: s, dst: 6, lo: 0, hi: 1, inclusive: true },
                Instr::Stride { span: s, dst: 6, range: 0, step: 1 },
                Instr::ArrayNew { span: s, dst: 6, cap: 4, elem_size: 8 },
                Instr::ArrayPush { span: s, arr: 6, value: 0, elem_size: 8 },
                Instr::ArrayPop { span: s, dst: 6, arr: 0 },
                Instr::ArrayLen { span: s, dst: 6, arr: 0 },
                Instr::ArrayGet { span: s, dst: 6, arr: 0, index: 1, elem_size: 8, unchecked: true },
                Instr::ArraySet { span: s, arr: 0, index: 1, value: 2, elem_size: 8, unchecked: false },
                Instr::ObjNew { span: s, dst: 6, class: 0, instance_size: 16 },
                Instr::StackAlloc { span: s, dst: 6, class: 0, instance_size: 16 },
                Instr::EnumNew { span: s, dst: 6, enu: 0, variant: 1, payload: vec![0, 1] },
                Instr::EnumPayload { span: s, dst: 6, scrut: 0, index: 2 },
                Instr::EnumTag { span: s, dst: 6, scrut: 0 },
                Instr::Extract { span: s, dst: 6, base: 0, index: 1, field: "f".into() },
                Instr::AddrOf { span: s, dst: 6, src: 0 },
                Instr::PtrLoad { span: s, dst: 6, ptr: 0, volatile: true },
                Instr::PtrStore { span: s, ptr: 0, val: 1, volatile: false },
                Instr::RangeLo { span: s, dst: 6, range: 0 },
                Instr::RangeHi { span: s, dst: 6, range: 0 },
                Instr::RangeStep { span: s, dst: 6, range: 0 },
                Instr::GetField { span: s, dst: 6, obj: 0, field: 1 },
                Instr::GetFieldByName { span: s, dst: 6, obj: 0, field: "g".into() },
                Instr::SetField { span: s, obj: 0, field: 1, value: 2 },
                Instr::SetFieldByName { span: s, obj: 0, field: "g".into(), value: 2 },
                Instr::ClosureNew { span: s, dst: 6, func: 1, captures: vec![0, 2], decay: true, decay_this: false },
                Instr::Call(Box::new(CallData { span: s, dsts: vec![6], err: Some(7), target: CallTarget::Fn(1), args: vec![0]  })),
                Instr::Call(Box::new(CallData { span: s, dsts: vec![], err: None, target: CallTarget::Method { class: 0, method: 2 }, args: vec![]  })),
                Instr::Call(Box::new(CallData { span: s, dsts: vec![], err: None, target: CallTarget::Dyn { obj: 0, method: "m".into() }, args: vec![]  })),
                Instr::Call(Box::new(CallData { span: s, dsts: vec![], err: None, target: CallTarget::Builtin("println".into()), args: vec![]  })),
                Instr::Call(Box::new(CallData { span: s, dsts: vec![], err: None, target: CallTarget::Value(3), args: vec![]  })),
                Instr::Call(Box::new(CallData { span: s, dsts: vec![], err: None, target: CallTarget::Foreign { lib: "m".into(), symbol: "f".into() }, args: vec![]  })),
                Instr::GenRefOf { span: s, dst: 6, obj: 0 },
                Instr::GenRefEmpty { span: s, dst: 6 },
                Instr::GenRefGet { span: s, dst: 6, gref: 0 },
                Instr::GenRefInvalidate { span: s, obj: 0 },
                Instr::ThreadSpawn { span: s, dst: 6, func: 1, closure: Some(0), ret_tag: 3 },
                Instr::ThreadSpawn { span: s, dst: 6, func: 1, closure: None, ret_tag: 0 },
                Instr::ThreadJoin { span: s, dst: 6, handle: 0 },
                Instr::PoolInit { span: s, dst: 6, id: 0, workers: 1 },
                Instr::PoolSubmit { span: s, dst: 6, pool: 0, func: 1, arg: Some(2), closure: None, ret_tag: 4 },
                Instr::PoolSubmit { span: s, dst: 6, pool: 0, func: 1, arg: None, closure: Some(2), ret_tag: 4 },
                Instr::PoolParallelFor { span: s, pool: 0, start: 0, end: 1, chunk: 2, func: 1, closure: Some(3) },
                Instr::PoolJoin { span: s, pool: 0 },
                Instr::PoolShutdown { span: s, pool: 0 },
                Instr::VecNew { span: s, dst: 6, kind: VecKind::F, x: 0, y: 1, z: 2, w: 3 },
                Instr::VecSplat { span: s, dst: 6, kind: VecKind::I, val: 0 },
                Instr::VecExtract { span: s, dst: 6, vec: 0, lane: 1 },
                Instr::VecInsert { span: s, dst: 6, vec: 0, lane: 2, val: 1 },
                Instr::VecArith { span: s, dst: 6, op: VecOp::Max, kind: VecKind::F, lhs: 0, rhs: 1 },
                Instr::VecUnary { span: s, dst: 6, op: VecUnaryOp::Sqrt, src: 0 },
                Instr::VecDot { span: s, dst: 6, lhs: 0, rhs: 1 },
                Instr::ReleaseField { span: s, obj: 0, field: 1, local: false, },
                Instr::Retain { span: s, obj: 0, local: false, },
                Instr::Release { span: s, obj: 0, local: false, },
                Instr::ReleaseAs { span: s, obj: 0, class: 1, local: false, },
                Instr::Defer { span: s, body: std::sync::Arc::from(vec![Instr::Retain { span: s, obj: 0, local: false, }]) },
                Instr::RunDefers { span: s, keep: 2 },
                Instr::Assert { span: s, cond: 0, message: 1 },
                Instr::Panic { span: s, message: 1 },
                Instr::StaticLoad { span: s, dst: 6, slot: 2 },
                Instr::StaticStore { span: s, slot: 2, src: 0 },
            ];
            let switch = Terminator::Switch {
                span: s,
                scrut: 0,
                cases: vec![
                    (SwitchPat::Int(7), 1),
                    (SwitchPat::Is { tag: "int".into(), source: 0, check: IsDecision::Const(true) }, 1),
                    (SwitchPat::Is { tag: "x".into(), source: 0, check: IsDecision::Tag(3) }, 1),
                    (SwitchPat::Is { tag: "x".into(), source: 0, check: IsDecision::Class(0) }, 1),
                    (SwitchPat::Is { tag: "x".into(), source: 0, check: IsDecision::Iface(0) }, 1),
                    (SwitchPat::Is { tag: "x".into(), source: 0, check: IsDecision::EnumVar { enu: 0, variant: 1 } }, 1),
                    (SwitchPat::Range { lo: 1, hi: 9, inclusive: false }, 1),
                    (SwitchPat::Enum { enu: 0, variant: 0 }, 1),
                ],
                default: 1,
            };
            let empty = |term: Terminator| Block { instrs: Vec::new(), term };
            let main_fn = Function {
                name: "Main".into(),
                params: Arc::from(all_tys()),
                sig_params: Arc::from(vec![LirType::I64, LirType::Str]),
                ret: LirType::I64,
                throws: true,
                is_unsafe: true,
                method_self: true,
                is_pub: true,
                is_closure: true,
                target_features: Arc::from(Vec::new()),
                naked: false,
                section: Arc::from(""),
                align: 0,
                asm_export: None,
                locals: all_tys(),
                blocks: vec![
                    Block { instrs, term: switch },
                    empty(Terminator::Ret(vec![0, 1])),
                    empty(Terminator::Br(1)),
                    empty(Terminator::BrIf { span: s, cond: 0, then_bb: 1, else_bb: 1 }),
                    empty(Terminator::BrErr { span: s, err: 0, catch_bb: 1, catch_bind: 2, next_bb: 1, depth: 3 }),
                    empty(Terminator::Throw { span: s, src: 0, catch: Some((1, 2, 3)) }),
                    empty(Terminator::Throw { span: s, src: 0, catch: None }),
                    empty(Terminator::Rethrow { span: s, catch_bb: 1, err: 0, depth: 1 }),
                    empty(Terminator::Unreachable { span: s }),
                ],
            };
            let mut m = Module::default();
            m.classes.push(ClassDesc {
                name: "Widget".into(),
                is_struct: true,
                type_params: vec!["T".into()],
                fields: vec![FieldDesc {
                    name: "f".into(),
                    ty: LirType::I64,
                    private: true,
                    owner: "Widget".into(),
                }],
                field_index: BTreeMap::from([("f".into(), 0)]),
                methods: BTreeMap::from([("m".into(), MethodRef { id: 2, private: false, owner: "Widget".into() })]),
                deinit: Some(3),
                dtor: Some(4),
                ifaces: vec![0],
                parent: Some(1),
            });
            m.class_index.insert("Widget".into(), 0);
            m.specializations.insert(("Widget".into(), "Int".into()), "Widget<i64>".into());
            m.interfaces.push(InterfaceDesc {
                name: "Draw".into(),
                type_params: vec!["U".into()],
                methods: vec![IfaceMethod {
                    name: "draw".into(),
                    params: Arc::from(vec![LirType::I64]),
                    ret: LirType::Void,
                    throws: true,
                }],
                method_index: BTreeMap::from([("draw".into(), 0)]),
            });
            m.interface_index.insert("Draw".into(), 0);
            m.enums.push(EnumDesc {
                name: "Shape".into(),
                variants: vec![
                    VariantDesc { name: "A".into(), payload: Arc::from(vec![]) },
                    VariantDesc { name: "B".into(), payload: Arc::from(vec![LirType::Str]) },
                ],
                variant_index: BTreeMap::from([("A".into(), 0), ("B".into(), 1)]),
                dtor: Some(5),
            });
            m.enum_index.insert("Shape".into(), 0);
            m.functions.push(main_fn);
            m.fn_index.insert("Main".into(), 0);
            m.array_dtors.insert("i64".into(), 6);
            m.foreign.push(ForeignFn {
                local: "f".into(),
                lib: "m".into(),
                symbol: "f".into(),
                params: Arc::from(vec![LirType::I64]),
                ret: LirType::Bool,
            });
            m.foreign_index.insert("f".into(), 0);
            m.namespaces.insert("io".into(), NamespaceDesc {
                alias: "io".into(),
                key: "io".into(),
                exports: vec![
                    NsExport { name: "write".into(), kind: NsKind::Function },
                    NsExport { name: "Widget".into(), kind: NsKind::Class },
                    NsExport { name: "Shape".into(), kind: NsKind::Enum },
                    NsExport { name: "PI".into(), kind: NsKind::Const(Lit::Float(3.5, FloatKind::Strict)) },
                ],
            });
            m.statics = Arc::from(all_tys());
            m.transform_receipts = vec![
                TransformReceipt { func: Arc::from("Main"), kind: ReceiptKind::AccumV1, span: s },
                TransformReceipt { func: Arc::from("Main"), kind: ReceiptKind::AccumPeel, span: s },
                TransformReceipt { func: Arc::from("Main"), kind: ReceiptKind::BceVersioned, span: s },
            ];
            m.missed_reductions = vec![
                MissedReduction { func: Arc::from("Main"), reason: MissedReason::Alias, span: s, inner_trip: -1, alloc: Some(s) },
                MissedReduction { func: Arc::from("Main"), reason: MissedReason::ZeroInit, span: s, inner_trip: 0, alloc: None },
                MissedReduction { func: Arc::from("Main"), reason: MissedReason::CostGate, span: s, inner_trip: 1, alloc: None },
                MissedReduction { func: Arc::from("Main"), reason: MissedReason::SubscriptRole, span: s, inner_trip: 2, alloc: None },
            ];
            m.perf_lints = vec![
                PerfLint { func: Arc::from("Main"), code: PerfCode::P101, span: s, message: "a".to_string(), hint: "h".to_string() },
                PerfLint { func: Arc::from("Main"), code: PerfCode::P102, span: s, message: "b".to_string(), hint: "h".to_string() },
                PerfLint { func: Arc::from("Main"), code: PerfCode::P201, span: s, message: "c".to_string(), hint: "h".to_string() },
                PerfLint { func: Arc::from("Main"), code: PerfCode::P202, span: s, message: "d".to_string(), hint: "h".to_string() },
                PerfLint { func: Arc::from("Main"), code: PerfCode::P203, span: s, message: "e".to_string(), hint: "h".to_string() },
            ];
            m
        }

        #[test]
        fn synthetic_module_roundtrips() {
            let m = synthetic();
            let bytes = encode_module(&m);
            let back = decode_module(&bytes).expect("decode synthetic module");
            assert_eq!(format!("{m:?}"), format!("{back:?}"));
            assert_eq!(lir::codegen_hash::module_salt(&m), lir::codegen_hash::module_salt(&back));
            for (a, b) in m.functions.iter().zip(back.functions.iter()) {
                assert_eq!(lir::codegen_hash::fn_hash(a), lir::codegen_hash::fn_hash(b));
            }
            assert_eq!(encode_module(&back), bytes);
            assert!(decode_module(&bytes[..bytes.len() - 1]).is_none());
        }

        #[test]
        fn bundle_rejects_corruption_and_wrong_key() {
            let m = synthetic();
            let warnings = vec![Diagnostic::new(Code::W104, "w").with_span(sp(1)).with_hint("h")];
            let decl_files: diagnostics::DeclFiles =
                BTreeMap::from([((1, 2), PathBuf::from("main.rnx"))]);
            let fn_lines = BTreeMap::from([(
                Arc::from("Main"),
                frontend::modules::FnLine { line: 3, col: 5 },
            )]);
            let paths = vec![PathBuf::from("main.rnx")];
            let bytes = encode_bundle("key-a", &m, &warnings, &decl_files, &fn_lines, &paths, Path::new("."));
            let ok = decode_bundle(&bytes, "key-a").expect("decode bundle");
            assert_eq!(ok.warnings, warnings);
            assert_eq!(ok.decl_files, decl_files);
            assert_eq!(ok.project_root, project_root_for(Path::new(".")));
            assert_eq!(lir::codegen_hash::module_salt(&ok.module), lir::codegen_hash::module_salt(&m));
            assert!(decode_bundle(&bytes, "key-b").is_none());
            assert!(decode_bundle(&[], "key-a").is_none());
            assert!(decode_bundle(&bytes[..bytes.len() / 2], "key-a").is_none());
            let mut flipped = bytes.clone();
            let mid = flipped.len() / 2;
            flipped[mid] ^= 0xff;
            assert!(decode_bundle(&flipped, "key-a").is_none());
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert!(decode_bundle(&trailing, "key-a").is_none());
        }

        #[test]
        fn rebase_moves_only_paths_under_the_stored_project_root() {
            let mut cached = Cached {
                module: synthetic(),
                warnings: vec![
                    Diagnostic::new(Code::W104, "w")
                        .with_span(sp(1))
                        .with_file(PathBuf::from("/tmp/checkout-a/src/main.rnx")),
                    Diagnostic::new(Code::W104, "outside")
                        .with_span(sp(2))
                        .with_file(PathBuf::from("/usr/include/stdio.h")),
                ],
                decl_files: BTreeMap::from([
                    ((1, 2), PathBuf::from("/tmp/checkout-a/src/main.rnx")),
                    ((3, 4), PathBuf::from("/tmp/checkout-a/deps/dep/src/lib.rnx")),
                    ((5, 6), PathBuf::from("/tmp/checkout-a2/src/sibling.rnx")),
                    ((7, 8), PathBuf::from("relative/src/main.rnx")),
                ]),
                fn_lines: BTreeMap::new(),
                source_paths: vec![
                    PathBuf::from("/tmp/checkout-a/src/main.rnx"),
                    PathBuf::from("/tmp/checkout-a/deps/dep/src/lib.rnx"),
                    PathBuf::from("/home/dev/other/src/lib.rnx"),
                ],
                root: PathBuf::from("/tmp/checkout-a/src/main.rnx"),
                project_root: PathBuf::from("/tmp/checkout-a"),
            };
            rebase(&mut cached, Path::new("/tmp/checkout-b"));
            assert_eq!(cached.warnings[0].file.as_deref(), Some(Path::new("/tmp/checkout-b/src/main.rnx")));
            assert_eq!(cached.warnings[1].file.as_deref(), Some(Path::new("/usr/include/stdio.h")));
            assert_eq!(cached.decl_files[&(1, 2)], PathBuf::from("/tmp/checkout-b/src/main.rnx"));
            assert_eq!(cached.decl_files[&(3, 4)], PathBuf::from("/tmp/checkout-b/deps/dep/src/lib.rnx"));
            assert_eq!(cached.decl_files[&(5, 6)], PathBuf::from("/tmp/checkout-a2/src/sibling.rnx"));
            assert_eq!(cached.decl_files[&(7, 8)], PathBuf::from("relative/src/main.rnx"));
            assert_eq!(cached.source_paths[0], PathBuf::from("/tmp/checkout-b/src/main.rnx"));
            assert_eq!(cached.source_paths[1], PathBuf::from("/tmp/checkout-b/deps/dep/src/lib.rnx"));
            assert_eq!(cached.source_paths[2], PathBuf::from("/home/dev/other/src/lib.rnx"));
            assert_eq!(cached.root, PathBuf::from("/tmp/checkout-b/src/main.rnx"));
            rebase(&mut cached, Path::new("/tmp/checkout-b"));
            assert_eq!(cached.root, PathBuf::from("/tmp/checkout-b/src/main.rnx"));
        }

        fn load_fixture(tag: &str, src: &str) -> (crate::scratch::Scratch, PathBuf) {
            let dir = crate::scratch::dir(tag);
            let main = dir.join("main.rnx");
            std::fs::write(&main, src).unwrap();
            (dir, main)
        }

        #[test]
        fn fib_and_std_heavy_modules_roundtrip() {
            let fib = "fn Fib(n: Int): Int {\n    if n < 2 {\n        return n;\n    }\n    return Fib(n - 1) + Fib(n - 2);\n}\n\nfn Main(): Int {\n    return Fib(10);\n}\n";
            let (_dir, main) = load_fixture("lir-cache-fib", fib);
            let prog = crate::load_program_cfg(main.to_str().unwrap(), 1, "Main", &crate::CompileConfig::default())
                .unwrap_or_else(|e| panic!("{e:?}"));
            let back = decode_module(&encode_module(&prog.lir)).expect("decode fib module");
            assert_eq!(format!("{:?}", prog.lir), format!("{back:?}"));
            assert_eq!(
                lir::codegen_hash::module_salt(&prog.lir),
                lir::codegen_hash::module_salt(&back)
            );
            let std_src = "import io, { ColorLevel } from \"@std/io\";\nimport { ByteBuffer } from \"@std/bytes\";\n\nfn Main(): Int {\n    io.write(\"line-one\");\n    io.write(42);\n    io.write(true);\n    io.writeRaw(ByteBuffer.fromString(\"AB\"));\n    println!(\"a\", 1, true);\n    if !(io.colorProfile() == ColorLevel.Ascii) {\n        return 1;\n    }\n    return 7;\n}\n";
            let (_dir2, main2) = load_fixture("lir-cache-std", std_src);
            let prog2 = crate::load_program_cfg(main2.to_str().unwrap(), 1, "Main", &crate::CompileConfig::default())
                .unwrap_or_else(|e| panic!("{e:?}"));
            let back2 = decode_module(&encode_module(&prog2.lir)).expect("decode std module");
            assert_eq!(format!("{:?}", prog2.lir), format!("{back2:?}"));
            assert_eq!(
                lir::codegen_hash::module_salt(&prog2.lir),
                lir::codegen_hash::module_salt(&back2)
            );
        }

        #[test]
        fn cache_key_is_stable_and_tracks_source_edits() {
            let (_dir, main) = load_fixture(
                "lir-cache-key",
                "fn Main(): Int {\n    return 1;\n}\n",
            );
            let cfg = crate::CompileConfig::default();
            let a = context(main.to_str().unwrap(), 1, "Main", &cfg).expect("cache context");
            let b = context(main.to_str().unwrap(), 1, "Main", &cfg).expect("cache context");
            assert_eq!(a.key, b.key);
            assert_eq!(a.key.len(), 64);
            std::fs::write(&main, "fn Main(): Int {\n    return 22222;\n}\n").unwrap();
            let changed = context(main.to_str().unwrap(), 1, "Main", &cfg).expect("cache context");
            assert_ne!(a.key, changed.key);
            let other_opt = context(main.to_str().unwrap(), 0, "Main", &cfg).expect("cache context");
            assert_ne!(changed.key, other_opt.key);
            let mut scan_cfg = cfg.clone();
            scan_cfg.perf_scan = true;
            let scan_on = context(main.to_str().unwrap(), 1, "Main", &scan_cfg).expect("cache context");
            assert_ne!(changed.key, scan_on.key);
        }
    }
}

fn legacy_surface_warnings<'a>(
    has_cabi: bool,
    has_lib: bool,
    names: impl Iterator<Item = &'a str>,
) -> Vec<diagnostics::Diagnostic> {
    if has_cabi {
        return Vec::new();
    }
    if has_lib {
        return names
            .map(|name| {
                diagnostics::Diagnostic::new(
                    diagnostics::Code::W205,
                    format!(
                        "export fn `{name}` is part of the legacy entries.lib surface; declare entries.cabi and write the surface explicitly"
                    ),
                )
            })
            .collect();
    }
    vec![diagnostics::Diagnostic::new(
        diagnostics::Code::W206,
        "no entries.cabi or entries.lib: emitting the main entry's export fn set; declare entries.cabi to fail fast",
    )]
}

pub struct LibBuild {
    pub object: Vec<u8>,
    pub header: String,
    pub package: String,
    pub exports: Vec<frontend::header::ExportedFn>,
    pub warnings: Vec<diagnostics::Diagnostic>,
}

pub fn sanitize_lib_name(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' })
        .collect()
}

pub fn package_name_for(path: &str) -> String {
    let p = std::path::Path::new(path);
    let start = if p.is_file() {
        p.parent().unwrap_or(std::path::Path::new(".")).to_path_buf()
    } else {
        p.to_path_buf()
    };
    if let Some(root) = frontend::project::find_project_root(&start) {
        if let Ok(Some(cfg)) = frontend::project::ProjectConfig::load_from_dir(&root) {
            if !cfg.name.is_empty() {
                return sanitize_lib_name(&cfg.name);
            }
        }
    }
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "lib".to_string());
    sanitize_lib_name(&stem)
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

pub(crate) fn cabi_surface_for(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let root = frontend::project::find_project_root(path)?;
    let cfg = frontend::project::ProjectConfig::load_from_dir(&root).ok().flatten()?;
    let cabi = cfg.cabi_path(&root)?;
    cabi.is_file().then_some(cabi)
}

fn surface_fn_names(
    graph: &frontend::modules::ModuleGraph,
    surface: &std::path::Path,
) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for f in &graph.files {
        if !same_file(&f.path, surface) {
            continue;
        }
        for decl in f.module.decls.iter() {
            if let frontend::ast::Decl::Fn(fd) = &decl.node
                && fd.access == frontend::ast::Access::Export
                && !fd.is_test
            {
                out.insert(if f.key.is_empty() {
                    fd.name.to_string()
                } else {
                    format!("{}.{}", f.key, fd.name)
                });
            }
        }
    }
    out
}

fn collect_exports(
    module: &frontend::ast::Module,
    files: &diagnostics::DeclFiles,
    cabi_surface: Option<&std::path::Path>,
) -> Result<Vec<frontend::header::ExportedFn>, diagnostics::Diagnostic> {
    use diagnostics::{Code, Diagnostic};
    use frontend::header::{CABI, ExportedFn};
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for decl in module.decls.iter() {
        let f = match &decl.node {
            frontend::ast::Decl::Fn(f) => f,
            _ => continue,
        };
        if f.access != frontend::ast::Access::Export || f.is_test || f.is_macro {
            continue;
        }
        if let Some(path) = diagnostics::decl_file(files, decl.span)
            && path.to_string_lossy().starts_with("@std/")
        {
            continue;
        }
        if let Some(surface) = cabi_surface {
            let inside = diagnostics::decl_file(files, decl.span)
                .is_some_and(|p| same_file(&p, surface));
            if !inside {
                continue;
            }
        }
        let short = f.name.rsplit('.').next().unwrap_or(&f.name).to_string();
        if !seen.insert(short.clone()) {
            return Err(Diagnostic::new(Code::E108, format!("duplicate C export `{short}`"))
                .with_span(decl.span));
        }
        if f.is_async {
            return Err(Diagnostic::new(
                Code::E108,
                format!("export fn `{short}` is async and has no C ABI"),
            )
            .with_span(decl.span));
        }
        if f.throws {
            return Err(Diagnostic::new(
                Code::E108,
                format!("export fn `{short}` cannot throw across the C boundary"),
            )
            .with_span(decl.span)
            .with_hint(
                "return a status code or sentinel and report details with rnx_last_error()",
            ));
        }
        let mut params = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let t = match &p.ty {
                Some(t) => t,
                None => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!(
                            "export fn `{short}` param `{}` needs a C-ABI type annotation",
                            p.name
                        ),
                    )
                    .with_span(decl.span));
                }
            };
            match CABI::of_ast(t) {
                Some(CABI::Void) | None => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!(
                            "export fn `{short}` param `{}` has non-C-ABI type; use Int, Float, Byte, Bool, String, or Pointer<Byte>",
                            p.name
                        ),
                    )
                    .with_span(decl.span));
                }
                Some(c) => params.push((p.name.clone(), c)),
            }
        }
        for (name, c) in &params {
            if !matches!(c, CABI::PtrByte) {
                continue;
            }
            let want = format!("{name}_len");
            let has_len = params.iter().any(|(n, t)| &**n == want.as_str() && matches!(t, CABI::Int));
            if !has_len {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "export fn `{short}` param `{name}` is Pointer<Byte> without an explicit length; add `{want}: Int`",
                    ),
                )
                .with_span(decl.span));
            }
        }
        let ret = match &f.ret {
            Some(t) => match CABI::of_ast(t) {
                Some(CABI::Int) => CABI::Int,
                Some(CABI::Float) => CABI::Float,
                Some(CABI::Bool) => CABI::Bool,
                Some(CABI::Void) => CABI::Void,
                _ => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!(
                            "export fn `{short}` has non-C-ABI return type; use Int, Float, Byte, Bool, or Void",
                        ),
                    )
                    .with_span(decl.span));
                }
            },
            None => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("export fn `{short}` needs a C-ABI return type annotation"),
                )
                .with_span(decl.span));
            }
        };
        let exported_name: std::sync::Arc<str> = if f.name.contains('.') {
            std::sync::Arc::from(short.as_str())
        } else {
            f.name.clone()
        };
        out.push(ExportedFn { name: exported_name, params, ret, docs: f.docs.clone() });
    }
    Ok(out)
}

pub fn validate_target(triple: &str) -> Result<(), diagnostics::Diagnostic> {
    sysroot::target::Target::parse(triple)
        .map(|_| ())
        .map_err(|e| diagnostics::Diagnostic::new(diagnostics::Code::E108, e.to_string()))
}

pub fn build_lib_files(
    path: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
) -> Result<LibBuild, Vec<diagnostics::Diagnostic>> {
    build_lib_files_cfg(path, release, opt_level, target, "", &CompileConfig::default())
}

pub fn build_lib_files_cfg(
    path: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    lib_prefix: &str,
    cfg: &CompileConfig,
) -> Result<LibBuild, Vec<diagnostics::Diagnostic>> {
    build_lib_files_cfg_failure(path, release, opt_level, target, lib_prefix, cfg)
        .map_err(|f| f.into_diags())
}

pub fn build_lib_files_cfg_failure(
    path: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    lib_prefix: &str,
    cfg: &CompileConfig,
) -> Result<LibBuild, report::CompileFailure> {
    let opt_level = if release { opt_level.max(1) } else { opt_level };
    let mut profiler = cfg.profiler();
    profiler.start("lex_parse");
    let root = std::path::Path::new(path);
    let project = frontend::project::find_project_root(root).and_then(|dir| {
        frontend::project::ProjectConfig::load_from_dir(&dir)
            .ok()
            .flatten()
            .map(|cfg| (dir, cfg))
    });
    let mut cabi = None;
    let mut lib_entry = None;
    let mut main_entry = None;
    if let Some((dir, cfg)) = &project {
        cabi = cfg.cabi_path(dir).filter(|p| p.is_file());
        lib_entry = cfg.entries.lib.as_ref().map(|l| dir.join(l));
        main_entry = Some(cfg.main_path(dir));
    }
    let surface = cabi.clone().or_else(|| {
        if lib_entry.is_none() {
            main_entry.clone()
        } else {
            None
        }
    });
    let mut extra: Vec<std::path::PathBuf> = surface.iter().cloned().collect();
    if let Some((dir, proj)) = &project
        && let Some(shim) = proj.shims_path(dir)
        && shim.is_file()
    {
        extra.push(shim);
    }
    let graph =
        frontend::modules::ModuleGraph::build_collecting_extra_parallel(root, &extra, cfg.jobs);
    let graph = match graph {
        Ok(g) => g,
        Err(errs) => return Err(report::CompileFailure::new(errs, None)),
    };
    let snapshot = Some(report::GraphSnapshot::from_graph(&graph));
    let root_pre = graph.root.clone();
    let total_lines_pre = cfg.time_passes.then(|| {
        let mut n = 0;
        for f in &graph.files {
            if let Ok(src) = std::fs::read_to_string(&f.path) {
                n += src.lines().count();
            }
        }
        n
    });
    let fn_lines_pre = if cfg.debug {
        frontend::modules::fn_lines(&graph)
    } else {
        std::collections::BTreeMap::new()
    };
    let decl_files_pre = frontend::modules::merged_decl_files(&graph);
    let runtime_diags_pre = frontend::security::verify_runtime_imports(&graph);
    let surface_names_pre = surface.as_ref().map(|s| surface_fn_names(&graph, s));
    let isolation_diags_pre = graph.isolation_errors();
    let module = match graph.resolve_owned() {
        Ok(m) => m,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    profiler.stop();
    let base_dir = runtime::comptime::base_dir_for(&root_pre);
    if let Some(total_lines) = total_lines_pre {
        profiler.set_lines(total_lines);
    }
    let debug = if cfg.debug {
        let file = root_pre
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "main.rnx".to_string());
        let dir = root_pre
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        let lines = fn_lines_pre
            .into_iter()
            .map(|(k, v)| (k, (v.line, v.col)))
            .collect();
        Some(llvm::codegen::DebugInfo { file, dir, lines })
    } else {
        None
    };
    let mut module = module;
    profiler.start("typecheck");
    frontend::harness::strip_tests(&mut module);
    frontend::harness::strip_benches(&mut module);
    let decl_files = decl_files_pre;
    let surface_names = surface_names_pre;
    let package = package_name_for(path);
    let dump = runtime::comptime::dump_dir_for(&base_dir, cfg.expand_macros);
    let exp_diags = crate::comptime::expand_all(&mut module, &base_dir, dump, Some(&mut profiler));
    let mut exp_errs: Vec<Diagnostic> = Vec::new();
    for d in exp_diags {
        if !d.code.is_warning() {
            exp_errs.push(d);
        }
    }
    if !exp_errs.is_empty() {
        return Err(report::CompileFailure::new(exp_errs, snapshot.clone()));
    }
    let mut errors = frontend::desugar::desugar(&mut module);
    if errors.is_empty() {
        let mut warnings = Vec::new();
        for d in frontend::semantic::check_with_files_and_surface(
            &module,
            &decl_files,
            surface.as_deref(),
        ) {
            if d.code.is_warning() {
                warnings.push(d);
            } else {
                errors.push(d);
            }
        }
        errors.extend(runtime_diags_pre);
        let _ = warnings;
    }
    profiler.stop();
    if !errors.is_empty() {
        return Err(report::CompileFailure::new(errors, snapshot.clone()));
    }
    let exports = match collect_exports(&module, &decl_files, surface.as_deref()) {
        Ok(e) => e,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    let warnings = legacy_surface_warnings(
        cabi.is_some(),
        lib_entry.is_some(),
        exports.iter().map(|e| &*e.name),
    );
    profiler.start("lower");
    let lowered = match lir::lower::lower(&module) {
        Ok(l) => l,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    profiler.stop();
    drop(module);
    profiler.start("opt_pipeline");
    let mut lowered = lowered;
    if let Some(names) = &surface_names {
        for f in &mut lowered.functions {
            if f.is_pub && !names.contains(&*f.name) {
                f.is_pub = false;
            }
        }
    }
    let opt_timings = lir::opt::optimize_lir_lib_timed(&mut lowered, opt_level);
    record_opt_subs(&mut profiler, &opt_timings);
    profiler.stop();
    profiler.start("verify");
    errors.extend(lir::verify::verify(&lowered));
    profiler.stop();
    if errors.is_empty() {
        errors.extend(isolation_diags_pre);
    }
    if !errors.is_empty() {
        return Err(report::CompileFailure::new(errors, snapshot.clone()));
    }
    let opt =
        if release { llvm::codegen::OptLevel::Release } else { llvm::codegen::OptLevel::Dev };
    let debug = if release { None } else { debug.as_ref() };
    profiler.start("codegen");
    let object = llvm::codegen::emit_library_with_debug_versions(
        &lowered,
        "rnx_module",
        opt,
        target,
        debug,
        lib_prefix,
        cfg.cpu_versions,
    )
    .map_err(|e| report::CompileFailure::new(vec![e], snapshot.clone()));
    profiler.stop();
    let object = object?;
    profiler.finish();
    let header = frontend::header::generate_c_header_prefixed(&package, &exports, lib_prefix);
    Ok(LibBuild { object, header, package, exports, warnings })
}

pub struct DocTargets {
    pub root: std::path::PathBuf,
    pub packages: Vec<(String, std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)>,
    pub workspace: bool,
}

type DocPackage = (String, std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>);

fn seeded_std_doc_package(pkg: &str, anchors: &[std::path::PathBuf]) -> Option<DocPackage> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for anchor in anchors {
        if let Some(dir) = frontend::fetch::local_override_dir(pkg, anchor)
            && !dirs.contains(&dir)
        {
            dirs.push(dir);
        }
    }
    if let Some(dir) = frontend::stdvfs::seeded_std_package_dir(pkg)
        && !dirs.contains(&dir)
    {
        dirs.push(dir);
    }
    for dir in dirs {
        if let Ok(Some(cfg)) = frontend::project::ProjectConfig::load_from_dir(&dir)
            && !cfg.name.is_empty()
        {
            let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
            return Some((cfg.name.clone(), dir, cfg));
        }
    }
    None
}

fn std_filtered_doc_package(
    name: &str,
    cwd: &std::path::Path,
    root: &std::path::Path,
) -> Option<DocPackage> {
    let top = name.strip_prefix("@std/")?;
    if top.is_empty() || top.contains('/') || top.contains('\\') || top == "." || top == ".." {
        return None;
    }
    let anchors = vec![
        cwd.to_path_buf(),
        frontend::fetch::cache_anchor(cwd),
        root.to_path_buf(),
        frontend::fetch::cache_anchor(root),
    ];
    seeded_std_doc_package(name, &anchors)
}

fn scan_std_tops(dir: &std::path::Path) -> std::collections::BTreeSet<String> {
    let mut tops = std::collections::BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        let mut paths: Vec<std::path::PathBuf> =
            entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                let skip = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        matches!(name, "tests" | "docs" | "target" | ".vendor" | ".git")
                    });
                if !skip {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "rnx")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                for (index, _) in text.match_indices("\"@std/") {
                    let rest = &text[index + 6..];
                    let top: String = rest
                        .chars()
                        .take_while(|c| {
                            c.is_ascii_alphanumeric() || *c == '_' || *c == '-'
                        })
                        .collect();
                    if !top.is_empty() {
                        tops.insert(top);
                    }
                }
            }
        }
    }
    tops
}

fn imported_std_tops(
    dir: &std::path::Path,
    cfg: &frontend::project::ProjectConfig,
) -> std::collections::BTreeSet<String> {
    let entry = cfg.main_path(dir);
    if let Ok(graph) = frontend::modules::ModuleGraph::build(&entry) {
        let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let mut tops = std::collections::BTreeSet::new();
        for file in &graph.files {
            if !file.path.extension().is_some_and(|ext| ext == "rnx") {
                continue;
            }
            if !file.path.starts_with(dir) && !file.path.starts_with(&canon) {
                continue;
            }
            for (source, _) in frontend::modules::module_sources(&file.module.decls) {
                if let Some(rest) = source.strip_prefix("@std/")
                    && let Some(top) = rest.split('/').next()
                    && !top.is_empty()
                {
                    tops.insert(top.to_string());
                }
            }
        }
        return tops;
    }
    scan_std_tops(dir)
}

fn std_doc_packages(
    seeds: &[DocPackage],
    existing: &[DocPackage],
    cwd: &std::path::Path,
) -> Vec<DocPackage> {
    let mut tops = std::collections::BTreeSet::new();
    for (name, dir, cfg) in seeds {
        if name.starts_with("@std/") {
            continue;
        }
        tops.extend(imported_std_tops(dir, cfg));
    }
    let mut anchors: Vec<std::path::PathBuf> = vec![
        cwd.to_path_buf(),
        frontend::fetch::cache_anchor(cwd),
    ];
    for (_, dir, _) in seeds {
        for anchor in [dir.clone(), frontend::fetch::cache_anchor(dir)] {
            if !anchors.contains(&anchor) {
                anchors.push(anchor);
            }
        }
    }
    let mut out: Vec<DocPackage> = Vec::new();
    for top in tops {
        let pkg = format!("@std/{top}");
        if existing.iter().any(|(name, _, _)| name == &pkg)
            || out.iter().any(|(name, _, _)| name == &pkg)
        {
            continue;
        }
        if let Some(entry) = seeded_std_doc_package(&pkg, &anchors)
            && !existing.iter().any(|(name, _, _)| name == &entry.0)
            && !out.iter().any(|(name, _, _)| name == &entry.0)
        {
            out.push(entry);
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub fn resolve_doc_targets(
    cwd: &std::path::Path,
    package: Option<&str>,
    no_deps: bool,
) -> Result<DocTargets, diagnostics::Diagnostic> {
    use diagnostics::{Code, Diagnostic};
    if let Some(ws_root) = workspace_scope_of(cwd) {
        let manifest = frontend::project::load_manifest(&ws_root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "workspace has no Project.config".to_string())
        })?;
        let ws = manifest.workspace.clone().ok_or_else(|| {
            Diagnostic::new(Code::E108, "workspace has no [workspace] section".to_string())
        })?;
        let members = frontend::project::resolve_workspace_members(&ws_root, &ws)?;
        let mut packages = Vec::new();
        if let Some(name) = package {
            if let Some((dir, cfg)) = members.get(name) {
                packages.push((name.to_string(), dir.clone(), cfg.clone()));
            } else if let Some(entry) = std_filtered_doc_package(name, cwd, &ws_root) {
                packages.push(entry);
            } else {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("unknown workspace member `{name}`"),
                ));
            }
        } else {
            for (name, (dir, cfg)) in &members {
                packages.push((name.clone(), dir.clone(), cfg.clone()));
            }
        }
        if !no_deps {
            let mut extra: Vec<(String, std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> =
                Vec::new();
            for (_, dir, cfg) in &packages {
                for (dep_name, dep) in &cfg.dependencies {
                    let path = match dep {
                        frontend::project::DependencySpec::Path { path, .. } => Some(path.clone()),
                        frontend::project::DependencySpec::Alias { .. } => {
                            let scope = frontend::project::find_workspace_root(dir)
                                .unwrap_or_else(|| dir.clone());
                            match frontend::modules::resolve_alias_spec(
                                &scope,
                                cfg,
                                dep_name,
                                &mut Vec::new(),
                            ) {
                                Ok((
                                    _,
                                    frontend::project::DependencySpec::Path { path, .. },
                                )) => Some(path),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some(path) = path {
                        let dep_dir = dir.join(path);
                        if let Ok(Some(dcfg)) =
                            frontend::project::ProjectConfig::load_from_dir(&dep_dir)
                        {
                            if !dcfg.name.is_empty()
                                && !packages.iter().any(|(n, _, _)| n == &dcfg.name)
                                && !extra.iter().any(|(n, _, _)| n == &dcfg.name)
                            {
                                extra.push((dcfg.name.clone(), dep_dir, dcfg));
                            }
                        }
                    }
                }
            }
            extra.sort_by(|a, b| a.0.cmp(&b.0));
            packages.extend(extra);
            let seeds = packages.clone();
            packages.extend(std_doc_packages(&seeds, &packages, cwd));
        }
        return Ok(DocTargets { root: ws_root, packages, workspace: true });
    }
    if let Some(proj_root) = frontend::project::find_project_root(cwd) {
        let cfg = frontend::project::ProjectConfig::load_from_dir(&proj_root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "project has no Project.config".to_string())
        })?;
        let mut packages = if let Some(name) = package {
            if name == cfg.name {
                vec![(cfg.name.clone(), proj_root.clone(), cfg)]
            } else if let Some(entry) = std_filtered_doc_package(name, cwd, &proj_root) {
                vec![entry]
            } else {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("unknown workspace member `{name}`"),
                ));
            }
        } else {
            vec![(cfg.name.clone(), proj_root.clone(), cfg)]
        };
        if !no_deps {
            let (_, dir, cfg) = &packages[0].clone();
            for (dep_name, dep) in &cfg.dependencies {
                let path = match dep {
                    frontend::project::DependencySpec::Path { path, .. } => Some(path.clone()),
                    frontend::project::DependencySpec::Alias { .. } => {
                        let scope = frontend::project::find_workspace_root(dir)
                            .unwrap_or_else(|| dir.clone());
                        match frontend::modules::resolve_alias_spec(
                            &scope,
                            cfg,
                            dep_name,
                            &mut Vec::new(),
                        ) {
                            Ok((_, frontend::project::DependencySpec::Path { path, .. })) => {
                                Some(path)
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some(path) = path {
                    let dep_dir = dir.join(path);
                    if let Ok(Some(dcfg)) = frontend::project::ProjectConfig::load_from_dir(&dep_dir) {
                        if !dcfg.name.is_empty() {
                            packages.push((dcfg.name.clone(), dep_dir, dcfg));
                        }
                    }
                }
            }
            let seeds = packages.clone();
            packages.extend(std_doc_packages(&seeds, &packages, cwd));
        }
        return Ok(DocTargets { root: proj_root, packages, workspace: false });
    }
    Err(Diagnostic::new(
        Code::E108,
        "no project found; run `rnx doc` inside a project or workspace".to_string(),
    ))
}

pub fn render_package_docs(
    name: &str,
    dir: &std::path::Path,
    cfg: &frontend::project::ProjectConfig,
    out_dir: &std::path::Path,
    include_private: bool,
) -> Result<(), diagnostics::Diagnostic> {
    let entry = cfg.main_path(dir);
    let graph = frontend::modules::ModuleGraph::build(&entry)?;
    let mut inputs = Vec::new();
    for f in &graph.files {
        if f.path.extension().is_some_and(|e| e == "rnx") && f.path.starts_with(dir) {
            let modname = if f.key.is_empty() { name.to_string() } else { f.key.clone() };
            inputs.push(frontend::doc::DocInput { name: modname, module: (*f.module).clone() });
        }
    }
    let manifest =
        frontend::project::Manifest { project: Some(std::sync::Arc::new(cfg.clone())), workspace: None };
    frontend::doc::generate_package_docs(&manifest, &inputs, out_dir, include_private)
}

pub fn generate_docs(
    cwd: &std::path::Path,
    package: Option<&str>,
    no_deps: bool,
    include_private: bool,
) -> Result<std::path::PathBuf, diagnostics::Diagnostic> {
    let targets = resolve_doc_targets(cwd, package, no_deps)?;
    let out_root = targets.root.join("target").join("doc");
    if targets.packages.len() == 1 && !targets.workspace {
        let (name, dir, cfg) = &targets.packages[0];
        render_package_docs(name, dir, cfg, &out_root, include_private)?;
        return Ok(out_root.join("index.html"));
    }
    let mut members: Vec<(String, String, String)> = Vec::new();
    for (name, dir, cfg) in &targets.packages {
        let out_dir = out_root.join(name);
        render_package_docs(name, dir, cfg, &out_dir, include_private)?;
        members.push((name.clone(), cfg.version.clone(), cfg.description.clone()));
    }
    members.sort_by(|a, b| a.0.cmp(&b.0));
    std::fs::create_dir_all(&out_root).map_err(|e| {
        diagnostics::Diagnostic::new(
            diagnostics::Code::E108,
            format!("cannot write {}: {e}", out_root.display()),
        )
    })?;
    let index = frontend::doc::render_workspace_index(&members, "style.css");
    std::fs::write(out_root.join("index.html"), index).map_err(|e| {
        diagnostics::Diagnostic::new(
            diagnostics::Code::E108,
            format!("cannot write index: {e}"),
        )
    })?;
    std::fs::write(out_root.join("style.css"), frontend::doc::render_css()).map_err(|e| {
        diagnostics::Diagnostic::new(
            diagnostics::Code::E108,
            format!("cannot write style: {e}"),
        )
    })?;
    Ok(out_root.join("index.html"))
}

pub fn collect_package_docs(
    name: &str,
    dir: &std::path::Path,
    cfg: &frontend::project::ProjectConfig,
    include_private: bool,
) -> Result<Vec<frontend::doc::DocModuleDoc>, diagnostics::Diagnostic> {
    let entry = cfg.main_path(dir);
    let manifest = frontend::project::Manifest {
        project: Some(std::sync::Arc::new(cfg.clone())),
        workspace: None,
    };
    let mut extra = frontend::pack::bindgen_output_files(dir, &manifest);
    if let Some(shim) = cfg.shims_path(dir)
        && shim.is_file()
    {
        extra.push(shim);
    }
    let graph = frontend::modules::ModuleGraph::build_with_extra(&entry, &extra)?;
    let mut docs = Vec::new();
    for f in &graph.files {
        if f.path.extension().is_some_and(|e| e == "rnx") && f.path.starts_with(dir) {
            let modname = if f.key.is_empty() { name.to_string() } else { f.key.clone() };
            docs.push(frontend::doc::collect_module(&modname, &f.module, include_private));
        }
    }
    docs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(docs)
}

pub fn generate_docs_json(
    cwd: &std::path::Path,
    package: Option<&str>,
    no_deps: bool,
    include_private: bool,
) -> Result<std::path::PathBuf, diagnostics::Diagnostic> {
    let targets = resolve_doc_targets(cwd, package, no_deps)?;
    let out_root = targets.root.join("target").join("doc");
    std::fs::create_dir_all(&out_root).map_err(|e| {
        diagnostics::Diagnostic::new(
            diagnostics::Code::E108,
            format!("cannot write {}: {e}", out_root.display()),
        )
    })?;
    let mut all: Vec<frontend::doc::DocModuleDoc> = Vec::new();
    for (name, dir, cfg) in &targets.packages {
        all.extend(collect_package_docs(name, dir, cfg, include_private)?);
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    let out_path = out_root.join("api.json");
    std::fs::write(&out_path, frontend::doc::modules_to_json(&all)).map_err(|e| {
        diagnostics::Diagnostic::new(
            diagnostics::Code::E108,
            format!("cannot write {}: {e}", out_path.display()),
        )
    })?;
    Ok(out_path)
}

pub fn generate_stdlib_docs_json(
    out_dir: &std::path::Path,
) -> Result<std::path::PathBuf, diagnostics::Diagnostic> {
    docgen::generate_stdlib_docs_json(out_dir)
}

pub struct PackTargets {
    pub root: std::path::PathBuf,
    pub packages: Vec<(String, std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)>,
}

pub fn resolve_pack_targets(
    cwd: &std::path::Path,
    package: Option<&str>,
) -> Result<PackTargets, diagnostics::Diagnostic> {
    use diagnostics::{Code, Diagnostic};
    if let Some(ws_root) = workspace_scope_of(cwd) {
        let manifest = frontend::project::load_manifest(&ws_root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "workspace has no Project.config".to_string())
        })?;
        let ws = manifest.workspace.clone().ok_or_else(|| {
            Diagnostic::new(Code::E108, "workspace has no [workspace] section".to_string())
        })?;
        let members = frontend::project::resolve_workspace_members(&ws_root, &ws)?;
        let mut packages = Vec::new();
        if let Some(name) = package {
            let (dir, cfg) = members.get(name).ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("unknown workspace member `{name}`"))
            })?;
            packages.push((name.to_string(), dir.clone(), cfg.clone()));
        } else {
            for (name, (dir, cfg)) in &members {
                packages.push((name.clone(), dir.clone(), cfg.clone()));
            }
        }
        return Ok(PackTargets { root: ws_root, packages });
    }
    if let Some(proj_root) = frontend::project::find_project_root(cwd) {
        let cfg = frontend::project::ProjectConfig::load_from_dir(&proj_root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "project has no Project.config".to_string())
        })?;
        if let Some(name) = package {
            if name != cfg.name {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("unknown workspace member `{name}`"),
                ));
            }
        }
        return Ok(PackTargets {
            root: proj_root.clone(),
            packages: vec![(cfg.name.clone(), proj_root, cfg)],
        });
    }
    Err(Diagnostic::new(
        Code::E108,
        "no project found; run `rnx pack` inside a project or workspace".to_string(),
    ))
}

pub fn pack_targets(
    targets: &PackTargets,
    out_dir: &std::path::Path,
    gzip: bool,
) -> Result<Vec<(String, std::path::PathBuf)>, diagnostics::Diagnostic> {
    let mut done = Vec::new();
    for (name, dir, cfg) in &targets.packages {
        let manifest =
            frontend::project::Manifest { project: Some(cfg.clone()), workspace: None };
        let (tar, _) = if gzip {
            frontend::pack::pack_package_gz(dir, &manifest, out_dir)?
        } else {
            frontend::pack::pack_package(dir, &manifest, out_dir)?
        };
        done.push((name.clone(), tar));
    }
    done.sort();
    Ok(done)
}

pub fn pack_targets_minified(
    targets: &PackTargets,
    out_dir: &std::path::Path,
) -> Result<Vec<(String, std::path::PathBuf, Vec<(String, u64)>)>, diagnostics::Diagnostic> {
    let mut done = Vec::new();
    for (name, dir, cfg) in &targets.packages {
        let manifest =
            frontend::project::Manifest { project: Some(cfg.clone()), workspace: None };
        let (gz, _, sizes) = frontend::pack::pack_package_gz_minified(dir, &manifest, out_dir)?;
        done.push((name.clone(), gz, sizes));
    }
    done.sort();
    Ok(done)
}

pub fn check_files(path: &str) -> CheckReport {
    let checked = frontend::check::check_package_with_dump_and_graph(std::path::Path::new(path), None);
    let snapshot = checked.graph.as_ref().map(|g| report::GraphSnapshot {
        root: g.root.clone(),
        files: g.files.clone(),
    });
    match checked.result {
        Ok(warnings) => CheckReport {
            errors: Vec::new(),
            warnings,
            snapshot,
        },
        Err(errors) => CheckReport {
            errors,
            warnings: Vec::new(),
            snapshot,
        },
    }
}

pub fn check_files_opt(path: &str, opt_level: u8) -> CheckReport {
    match load_program_opt(path, opt_level, "Main") {
        Ok(prog) => CheckReport {
            errors: Vec::new(),
            warnings: prog.warnings,
            snapshot: None,
        },
        Err(errors) => CheckReport {
            errors,
            warnings: Vec::new(),
            snapshot: None,
        },
    }
}

pub fn run_files(path: &str, entry: &str, args: Vec<Value>) -> RunResult {
    run_files_opt(path, entry, args, 1)
}

pub fn run_files_opt(
    path: &str,
    entry: &str,
    args: Vec<Value>,
    opt_level: u8,
) -> RunResult {
    run_files_cfg(
        path,
        entry,
        args,
        opt_level,
        TestBackend::Interpreter,
        &CompileConfig::default(),
        frontend::native::NativePrefer::from_env(),
    )
}

/// Register the patch wrappers and the bundled artifact directories with the
/// runtime loader before codegen asks it to resolve foreign symbols.
pub fn set_native_search_paths(
    entry: &str,
    prefer: frontend::native::NativePrefer,
    native_libs: &[String],
) -> Result<(), diagnostics::Diagnostic> {
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    if let Some(dir) = frontend::patch::active_wrappers() {
        paths.push(dir);
    }
    if let Some(root) = frontend::project::find_workspace_root(std::path::Path::new(entry)) {
        paths.extend(frontend::native::native_search_dirs(&root, prefer, native_libs)?);
        let bridge_root = root.join(".rnx-cache/rust-bridge");
        let bridge_lib = format!("lib{}.so", frontend::rustdep::artifact::NATIVE_LIB_NAME);
        let mut bridge_dirs: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&bridge_root) {
            for entry in entries.flatten() {
                let dir = entry.path();
                let shared = dir.join(&bridge_lib);
                if let Ok(meta) = shared.metadata() {
                    if let Ok(modified) = meta.modified() {
                        bridge_dirs.push((modified, dir));
                    }
                }
            }
        }
        // A refreshed bridge stages a new .so under a new key. Prefer the
        // newest so the loader binds against the build that has the symbols
        // the current program needs.
        bridge_dirs.sort_by(|a, b| b.0.cmp(&a.0));
        paths.extend(bridge_dirs.into_iter().map(|(_, dir)| dir));
    }
    if !paths.is_empty() {
        runtime::native::set_native_search_paths(paths);
    }
    Ok(())
}

fn jit_args(args: &[Value]) -> Result<Vec<i64>, String> {
    let mut out = Vec::with_capacity(args.len());
    for v in args {
        match v {
            Value::Int(n) => out.push(*n),
            other => {
                return Err(format!(
                    "jit backends pass integer args only, got `{}`",
                    other.display()
                ))
            }
        }
    }
    Ok(out)
}

fn uncaught_payload(e: &diagnostics::Diagnostic) -> Option<&str> {
    e.message.strip_prefix("uncaught error: ")
}

fn fatal_payload(e: &diagnostics::Diagnostic) -> Option<&str> {
    e.message.strip_prefix("fatal: ")
}

fn finish_trace(
    mode: frontend::project::BacktraceMode,
    mut frames: Vec<diagnostics::backtrace::StackFrame>,
    native: Option<String>,
    limit: usize,
    error_handle: i64,
) -> (Vec<diagnostics::backtrace::StackFrame>, usize) {
    use frontend::project::BacktraceMode;
    if mode == BacktraceMode::Off {
        if error_handle > 0 {
            runtime::native::rnx_error_record_release(error_handle);
        }
        return (Vec::new(), 0);
    }
    if matches!(mode, BacktraceMode::On | BacktraceMode::Full)
        && let Some(text) = native
    {
        frames.extend(diagnostics::backtrace::native_frames(&text));
    }
    if error_handle > 0 {
        let location = runtime::native::error_location_text(error_handle);
        let backtrace = runtime::native::error_backtrace_text(error_handle);
        frames.extend(report::error_native_frames(&location, &backtrace));
        runtime::native::rnx_error_record_release(error_handle);
    }
    let total = frames.len();
    let shown = total.min(limit);
    frames.truncate(limit);
    (frames, total.saturating_sub(shown))
}

fn fatal_trace(
    prog: &FileProgram,
    mode: frontend::project::BacktraceMode,
    limit: usize,
    span: diagnostics::Span,
) -> (Vec<diagnostics::backtrace::StackFrame>, usize) {
    let sites = [report::FrameSite {
        func: None,
        span: Some(span),
    }];
    let frames = report::build_trace(
        &prog.lir,
        &prog.decl_files,
        &prog.source_paths,
        &prog.fn_lines,
        &prog.root,
        &sites,
    );
    finish_trace(mode, frames, runtime::native::take_fatal_trace(), limit, 0)
}

pub fn run_files_cfg(
    path: &str,
    entry: &str,
    args: Vec<Value>,
    opt_level: u8,
    backend: TestBackend,
    cfg: &CompileConfig,
    prefer: frontend::native::NativePrefer,
) -> RunResult {
    struct AssertStrictGuard {
        prev: bool,
    }
    impl AssertStrictGuard {
        fn enter() -> Self {
            let prev = runtime::native::assert_strict();
            runtime::native::rnx_set_assert_strict(true);
            AssertStrictGuard { prev }
        }
    }
    impl Drop for AssertStrictGuard {
        fn drop(&mut self) {
            runtime::native::rnx_set_assert_strict(self.prev);
        }
    }
    let _assert_strict = AssertStrictGuard::enter();
    let mut prog = match load_program_cfg_failure(path, opt_level, entry, cfg) {
        Ok(p) => p,
        Err(failure) => {
            return RunResult {
                outcome: RunOutcome::Compile(failure),
                output: Vec::new(),
            };
        }
    };
    if let Err(e) = set_native_search_paths(path, prefer, &prog.native_libs) {
        return RunResult {
            outcome: RunOutcome::Compile(report::CompileFailure::new(vec![e], None)),
            output: Vec::new(),
        };
    }
    let mut cmdline = vec![path.to_string()];
    cmdline.extend(args.iter().map(|v| v.display()));
    runtime::native::rnx_set_args(&cmdline);
    let entry = resolve_entry(&prog.lir, entry);
    let entry_params = prog
        .lir
        .fn_id(entry)
        .map(|id| prog.lir.functions[id].params.len())
        .unwrap_or(0);
    if cfg.perf_map && backend == TestBackend::Interpreter {
        eprintln!("warning: --perf-map needs a JIT backend (cranelift|llvm); ignored");
    }
    let settings = frontend::config::resolve::current();
    let mode = settings.backtrace();
    let frame_limit = if mode == frontend::project::BacktraceMode::Full {
        settings.max_frames_full()
    } else {
        settings.max_frames()
    };
    prog.profiler.start("codegen");
    let (outcome, output) = match backend {
        TestBackend::Interpreter => {
            let leaked: &'static lir::instr::Module = Box::leak(Box::new(prog.lir));
            let mut machine = Machine::new(leaked);
            machine.set_trace_limit(settings.max_frames_full());
            prog.profiler.stop();
            prog.profiler.start("exec");
            let result = machine.call(entry, args);
            let pending_message = runtime::native::take_uncaught_message();
            let error_handle = runtime::native::take_last_error_handle();
            let sites: Vec<report::FrameSite> = machine
                .take_backtrace()
                .into_iter()
                .rev()
                .map(|frame| report::FrameSite {
                    func: Some(frame.func),
                    span: Some(frame.span),
                })
                .collect();
            let error_span = machine.error_span;
            let error_func = machine.error_func.clone();
            let build_rnx = || {
                report::build_trace(
                    leaked,
                    &prog.decl_files,
                    &prog.source_paths,
                    &prog.fn_lines,
                    &prog.root,
                    &sites,
                )
            };
            let uncaught = |message: String| {
                let (trace, omitted_frames) = if mode == frontend::project::BacktraceMode::Off {
                    if error_handle > 0 {
                        runtime::native::rnx_error_record_release(error_handle);
                    }
                    (
                        report::uncaught_trace(
                            std::path::Path::new(path),
                            error_span,
                            error_func.as_deref(),
                        ),
                        0,
                    )
                } else {
                    finish_trace(mode, build_rnx(), None, frame_limit, error_handle)
                };
                RunOutcome::Uncaught {
                    message,
                    span: error_span,
                    func: error_func.clone(),
                    trace,
                    omitted_frames,
                }
            };
            let outcome = match result {
                Ok(v) => match pending_message {
                    Some(message) => uncaught(message),
                    None => RunOutcome::Value(v),
                },
                Err(ExecError::Throw(v)) => uncaught(v.display()),
                Err(ExecError::Fatal(m)) => {
                    let (trace, omitted_frames) = finish_trace(mode, build_rnx(), None, frame_limit, error_handle);
                    RunOutcome::Fatal {
                        message: m,
                        span: error_span,
                        func: error_func,
                        trace,
                        omitted_frames,
                    }
                }
            };
            prog.profiler.stop();
            (outcome, machine.output.clone())
        }
        TestBackend::Cranelift => {
            let iargs = if entry_params == 0 {
                Vec::new()
            } else {
                match jit_args(&args) {
                    Ok(a) => a,
                    Err(m) => {
                        prog.profiler.stop();
                        return RunResult {
                            outcome: RunOutcome::Fatal {
                                message: m,
                                span: None,
                                func: None,
                                trace: Vec::new(),
                                omitted_frames: 0,
                            },
                            output: Vec::new(),
                        };
                    }
                }
            };
            let mut jit = match cranelift::jit::Jit::compile_with_timings_jobs(&prog.lir, cfg.jobs) {
                Ok((j, t)) => {
                    record_codegen_subs(&mut prog.profiler, &t);
                    j
                }
                Err(e) => {
                    prog.profiler.stop();
                    return RunResult {
                        outcome: RunOutcome::Compile(report::CompileFailure::new(vec![e], None)),
                        output: Vec::new(),
                    };
                }
            };
            if cfg.perf_map {
                write_perf_map(&jit.perf_entries());
            }
            prog.profiler.stop();
            prog.profiler.start("exec");
            let call_result = jit.call(entry, &iargs);
            let error_handle = runtime::native::take_last_error_handle();
            let outcome = match call_result {
                Ok(v) => RunOutcome::Value(Value::Int(v)),
                Err(e) => match uncaught_payload(&e) {
                    Some(message) => {
                        let (trace, omitted_frames) =
                            finish_trace(mode, Vec::new(), None, frame_limit, error_handle);
                        RunOutcome::Uncaught {
                            message: message.to_string(),
                            span: None,
                            func: None,
                            trace,
                            omitted_frames,
                        }
                    }
                    None => match fatal_payload(&e) {
                        Some(message) => {
                            let (trace, omitted_frames) = match e.span {
                                Some(span) => fatal_trace(&prog, mode, frame_limit, span),
                                None => (Vec::new(), 0),
                            };
                            RunOutcome::Fatal {
                                message: message.to_string(),
                                span: e.span,
                                func: None,
                                trace,
                                omitted_frames,
                            }
                        }
                        None => RunOutcome::Fatal {
                            message: e.message.clone(),
                            span: None,
                            func: None,
                            trace: Vec::new(),
                            omitted_frames: 0,
                        },
                    },
                },
            };
            prog.profiler.stop();
            (outcome, Vec::new())
        }
        TestBackend::Llvm => {
            if !args.is_empty() && entry_params > 0 {
                prog.profiler.stop();
                return RunResult {
                    outcome: RunOutcome::Fatal {
                        message: "llvm backend passes no args to the entry".to_string(),
                        span: None,
                        func: None,
                        trace: Vec::new(),
                        omitted_frames: 0,
                    },
                    output: Vec::new(),
                };
            }
            prog.profiler.stop();
            prog.profiler.start("exec");
            let outcome = if cfg.perf_map {
                match llvm::codegen::execute_with_map(&prog.lir, entry) {
                    Ok((v, entries)) => {
                        write_perf_map(&entries);
                        RunOutcome::Value(Value::Int(v))
                    }
                    Err(e) => match uncaught_payload(&e) {
                        Some(message) => {
                            let handle = runtime::native::take_last_error_handle();
                            let (trace, omitted_frames) =
                                finish_trace(mode, Vec::new(), None, frame_limit, handle);
                            RunOutcome::Uncaught {
                                message: message.to_string(),
                                span: None,
                                func: None,
                                trace,
                                omitted_frames,
                            }
                        }
                        None => match fatal_payload(&e) {
                            Some(message) => {
                                let (trace, omitted_frames) = match e.span {
                                    Some(span) => fatal_trace(&prog, mode, frame_limit, span),
                                    None => (Vec::new(), 0),
                                };
                                RunOutcome::Fatal {
                                    message: message.to_string(),
                                    span: e.span,
                                    func: None,
                                    trace,
                                    omitted_frames,
                                }
                            }
                            None => RunOutcome::Compile(report::CompileFailure::new(vec![e], None)),
                        },
                    },
                }
            } else {
                match llvm::codegen::execute(&prog.lir, entry) {
                    Ok(v) => RunOutcome::Value(Value::Int(v)),
                    Err(e) => match uncaught_payload(&e) {
                        Some(message) => {
                            let handle = runtime::native::take_last_error_handle();
                            let (trace, omitted_frames) =
                                finish_trace(mode, Vec::new(), None, frame_limit, handle);
                            RunOutcome::Uncaught {
                                message: message.to_string(),
                                span: None,
                                func: None,
                                trace,
                                omitted_frames,
                            }
                        }
                        None => match fatal_payload(&e) {
                            Some(message) => {
                                let (trace, omitted_frames) = match e.span {
                                    Some(span) => fatal_trace(&prog, mode, frame_limit, span),
                                    None => (Vec::new(), 0),
                                };
                                RunOutcome::Fatal {
                                    message: message.to_string(),
                                    span: e.span,
                                    func: None,
                                    trace,
                                    omitted_frames,
                                }
                            }
                            None => RunOutcome::Compile(report::CompileFailure::new(vec![e], None)),
                        },
                    },
                }
            };
            prog.profiler.stop();
            (outcome, Vec::new())
        }
    };
    prog.profiler.stop();
    prog.profiler.finish();
    RunResult { outcome, output }
}

pub fn build_files(path: &str, entry: &str, release: bool) -> Result<Vec<u8>, Vec<Diagnostic>> {
    build_files_opt(path, entry, release, 1, None)
}

pub fn build_files_opt(
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    build_files_cfg(path, entry, release, opt_level, target, &CompileConfig::default())
}

pub fn build_files_cfg(
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    build_files_cfg_failure(path, entry, release, opt_level, target, cfg)
        .map_err(|f| f.into_diags())
}

pub fn build_files_cfg_with_graph_failure(
    graph: frontend::modules::ModuleGraph,
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
) -> Result<Vec<u8>, report::CompileFailure> {
    let mut out = build_files_staged_units(path, entry, release, opt_level, target, cfg, Some(1), false, Some(Ok(graph)))?.objects;
    if out.len() != 1 {
        return Err(report::CompileFailure::new(
            vec![Diagnostic::new(
                Code::E108,
                "single-object emit produced multiple units",
            )],
            None,
        ));
    }
    Ok(out.pop().unwrap_or_default())
}

pub fn build_files_cfg_with_graph_result_failure(
    graph: Result<frontend::modules::ModuleGraph, Vec<diagnostics::Diagnostic>>,
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
) -> Result<Vec<u8>, report::CompileFailure> {
    let mut out = build_files_staged_units(path, entry, release, opt_level, target, cfg, Some(1), false, Some(graph))?.objects;
    if out.len() != 1 {
        return Err(report::CompileFailure::new(
            vec![Diagnostic::new(
                Code::E108,
                "single-object emit produced multiple units",
            )],
            None,
        ));
    }
    Ok(out.pop().unwrap_or_default())
}

pub fn build_files_cfg_failure(
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
) -> Result<Vec<u8>, report::CompileFailure> {
    let mut out = build_files_staged_units(path, entry, release, opt_level, target, cfg, Some(1), false, None)?.objects;
    if out.len() != 1 {
        return Err(report::CompileFailure::new(
            vec![Diagnostic::new(
                Code::E108,
                "single-object emit produced multiple units",
            )],
            None,
        ));
    }
    Ok(out.pop().unwrap_or_default())
}

pub struct BuildOutput {
    pub objects: Vec<Vec<u8>>,
    pub stages: Vec<(String, f64)>,
    pub native_libs: Vec<String>,
    pub native_symbols: Vec<String>,
    pub perf_diags: Vec<diagnostics::Diagnostic>,
}

pub fn codegen_units(cfg: &CompileConfig, release: bool) -> usize {
    if cfg.jobs <= 1 {
        return 1;
    }
    let est_unit: u64 = if release { 256 * 1024 * 1024 } else { 128 * 1024 * 1024 };
    let by_mem = (cfg.memory_cap / est_unit).max(1).min(usize::MAX as u64) as usize;
    cfg.jobs.min(by_mem).max(1)
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_process_heap() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe {
        malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim_process_heap() {}

pub fn build_files_staged_cfg(
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
    emit_bitcode: bool,
) -> Result<BuildOutput, Vec<Diagnostic>> {
    build_files_staged_cfg_failure(path, entry, release, opt_level, target, cfg, emit_bitcode)
        .map_err(|f| f.into_diags())
}

pub fn build_files_staged_cfg_failure(
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
    emit_bitcode: bool,
) -> Result<BuildOutput, report::CompileFailure> {
    build_files_staged_units(path, entry, release, opt_level, target, cfg, None, emit_bitcode, None)
}

pub fn build_files_staged_cfg_with_graph_failure(
    graph: frontend::modules::ModuleGraph,
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
    emit_bitcode: bool,
) -> Result<BuildOutput, report::CompileFailure> {
    build_files_staged_units(path, entry, release, opt_level, target, cfg, None, emit_bitcode, Some(Ok(graph)))
}

pub fn build_files_staged_cfg_with_graph_result_failure(
    graph: Result<frontend::modules::ModuleGraph, Vec<diagnostics::Diagnostic>>,
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
    emit_bitcode: bool,
) -> Result<BuildOutput, report::CompileFailure> {
    build_files_staged_units(path, entry, release, opt_level, target, cfg, None, emit_bitcode, Some(graph))
}

fn build_files_staged_units(
    path: &str,
    entry: &str,
    release: bool,
    opt_level: u8,
    target: Option<&str>,
    cfg: &CompileConfig,
    units_override: Option<usize>,
    emit_bitcode: bool,
    prebuilt: Option<Result<frontend::modules::ModuleGraph, Vec<diagnostics::Diagnostic>>>,
) -> Result<BuildOutput, report::CompileFailure> {
    let opt_level = if release { opt_level.max(1) } else { opt_level };
    let mut prog = match prebuilt {
        Some(result) => load_program_cfg_with_graph_result_failure(result, path, opt_level, entry, cfg)?,
        None => load_program_cfg_failure(path, opt_level, entry, cfg)?,
    };
    trim_process_heap();
    let entry = resolve_entry(&prog.lir, entry);
    let native_symbols: Vec<String> = lir::instr::used_native_symbols(
        &prog.lir,
        frontend::rustdep::graph::BRIDGE_CRATE_NAME,
    )
    .into_iter()
    .map(|s| (*s).to_owned())
    .collect();
    let opt = if release {
        llvm::codegen::OptLevel::Release
    } else {
        llvm::codegen::OptLevel::Dev
    };
    let debug = if release { None } else { prog.debug.as_ref() };
    let single_object = units_override == Some(1);
    let units = units_override.unwrap_or_else(|| codegen_units(cfg, release));
    let cache_root = {
        let anchor = std::path::Path::new(path);
        let anchor = if anchor.is_file() {
            anchor.parent().unwrap_or_else(|| std::path::Path::new("."))
        } else {
            anchor
        };
        frontend::project::find_project_root(anchor)
            .or_else(|| Some(anchor.to_path_buf()))
    };
    prog.profiler.start("codegen");
    if emit_bitcode {
        let bytes = llvm::codegen::emit_bitcode_versions(&prog.lir, "rnx_module", entry, opt, target, cfg.cpu_versions)
            .map_err(|e| report::CompileFailure::new(vec![e], None))?;
        prog.profiler.stop();
        prog.profiler.finish();
        let stages = prog
            .profiler
            .records()
            .iter()
            .map(|(name, _, dur_ns)| (name.to_string(), *dur_ns as f64 / 1_000_000.0))
            .collect();
        return Ok(BuildOutput {
            objects: vec![bytes],
            stages,
            native_libs: prog.native_libs,
            native_symbols,
            perf_diags: prog.perf_diags,
        });
    }
    let out = match cache_root {
        Some(root) => {
            let host = linker::host_triple().0;
            let parts = frontend::cache::toolchain_parts(
                release,
                opt_level,
                target,
                &host,
                debug.is_some(),
                env!("CARGO_PKG_VERSION"),
                crate::runtime_archive_hash(),
                llvm::LLVM_VERSION,
            );
            let toolchain = frontend::cache::fingerprint_hex(
                &parts.iter().map(|b| b.as_slice()).collect::<Vec<_>>(),
            );
            let module_hash = lir::codegen_hash::module_salt(&prog.lir);
            let products_on = frontend::depcache::dep_cache_enabled();
            let cache = llvm::codegen::ObjectCache {
                module_hash: &module_hash,
                toolchain_hash: &toolchain,
                lookup: &|k: &str| {
                    if products_on {
                        if let Some(bytes) = frontend::products::read_global_object(k) {
                            return Some(bytes);
                        }
                    }
                    frontend::objects::read_object(&root, k)
                },
                store: &|k: &str, v: &[u8]| {
                    frontend::objects::write_object(&root, k, v);
                    if products_on {
                        frontend::products::write_global_object(k, v);
                    }
                },
            };
            if single_object {
                llvm::codegen::emit_object_cached_versions(
                    &prog.lir,
                    "rnx_module",
                    entry,
                    opt,
                    target,
                    debug,
                    &cache,
                    cfg.cpu_versions,
                )
                .map(|bytes| vec![bytes])
                .map_err(|e| report::CompileFailure::new(vec![e], None))
            } else {
                llvm::codegen::emit_objects_cached_versions(
                    &prog.lir,
                    "rnx_module",
                    entry,
                    opt,
                    target,
                    debug,
                    units,
                    Some(&cache),
                    cfg.cpu_versions,
                )
                .map_err(|e| report::CompileFailure::new(vec![e], None))
            }
        }
        None => {
            if single_object {
                llvm::codegen::emit_object_with_debug_versions(
                    &prog.lir,
                    "rnx_module",
                    entry,
                    opt,
                    target,
                    debug,
                    cfg.cpu_versions,
                )
                .map(|bytes| vec![bytes])
                .map_err(|e| report::CompileFailure::new(vec![e], None))
            } else {
                llvm::codegen::emit_objects_versions(
                    &prog.lir,
                    "rnx_module",
                    entry,
                    opt,
                    target,
                    debug,
                    units,
                    cfg.cpu_versions,
                )
                .map_err(|e| report::CompileFailure::new(vec![e], None))
            }
        }
    };
    prog.profiler.stop();
    let out = out?;
    trim_process_heap();
    prog.profiler.finish();
    let stages = prog
        .profiler
        .records()
        .iter()
        .map(|(name, _, dur_ns)| (name.to_string(), *dur_ns as f64 / 1_000_000.0))
        .collect();
    Ok(BuildOutput { objects: out, stages, native_libs: prog.native_libs, native_symbols, perf_diags: prog.perf_diags })
}

pub fn init_project(name: &str, cwd: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err(format!("invalid project name `{name}`"));
    }
    let root = cwd.join(name);
    if root.exists() {
        let non_empty = std::fs::read_dir(&root)
            .map(|mut d| d.next().is_some())
            .unwrap_or(true);
        if non_empty {
            return Err(format!(
                "`{}` already exists and is not empty",
                root.display()
            ));
        }
    }
    std::fs::create_dir_all(root.join("src"))
        .map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    let manifest = frontend::project::Manifest {
        project: Some(std::sync::Arc::new(frontend::project::ProjectConfig {
            name: name.to_string(),
            version: "0.1.0".to_string(),
            description: String::new(),
            engine: String::new(),
            targets: Vec::new(),
            capabilities: Vec::new(),
            profiles: Default::default(),
            entries: frontend::project::Entries {
                main: frontend::project::DEFAULT_ENTRY.to_string(),
                lib: None,
                cabi: None,
                docs: None,
                bins: std::collections::BTreeMap::new(),
            },
            registry: None,
            registries: std::collections::BTreeMap::new(),
            dependencies: std::collections::BTreeMap::new(),
            permissions: None,
            keywords: Vec::new(),
            artifacts: None,
            rust_bridge_artifacts: None,
            shims: None,
            license: None,
            native_pins: std::collections::BTreeMap::new(),
            patch: None,
            tasks: std::collections::BTreeMap::new(),
            bindgen: None,
        })),
        workspace: None,
    };
    let config = frontend::project::manifest_to_rnx(&manifest);
    std::fs::write(
        root.join(frontend::project::MANIFEST_FILE),
        config,
    )
    .map_err(|e| format!("cannot write Project.config: {e}"))?;
    // Gitignore first so a failure surfaces before src/main.rnx exists; init is not atomic.
    ensure_gitignore_entry(&root.join(".gitignore"))
        .map_err(|e| format!("cannot write .gitignore: {e}"))?;
    let main = format!(
        "fn Main(): Int {{\n    println!(\"Hello from {name}!\");\n    return 0;\n}}\n"
    );
    std::fs::write(root.join(frontend::project::DEFAULT_ENTRY), main)
        .map_err(|e| format!("cannot write src/main.rnx: {e}"))?;
    Ok(root)
}

fn ensure_gitignore_entry(path: &std::path::Path) -> std::io::Result<()> {
    for entry in [".rnx-cache/", "/.rnx-cache/", ".vendor/", "/.vendor/"] {
        append_gitignore_entry(path, entry)?;
    }
    Ok(())
}

fn append_gitignore_entry(path: &std::path::Path, entry: &str) -> std::io::Result<()> {
    let alt = if let Some(rest) = entry.strip_prefix('/') {
        format!("{rest}")
    } else {
        format!("/{entry}")
    };
    match std::fs::read_to_string(path) {
        Ok(existing) => {
            let present = existing.lines().any(|line| {
                let line = line.strip_suffix('\r').unwrap_or(line);
                line == entry || line == alt
            });
            if present {
                return Ok(());
            }
            let eol = if existing.contains("\r\n") { "\r\n" } else { "\n" };
            let mut out = existing;
            if !out.is_empty() && !out.ends_with('\n') {
                out.push_str(eol);
            }
            out.push_str(entry);
            out.push_str(eol);
            std::fs::write(path, out)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::write(path, format!("{entry}\n"))
        }
        Err(e) => Err(e),
    }
}

pub struct ScopeTarget {
    pub scope_root: Option<std::path::PathBuf>,
    pub entry: String,
    pub member: Option<String>,
}

fn no_manifest() -> Diagnostic {
    Diagnostic::new(Code::E108, "No file specified and no Project.config found")
}

fn scope_of(start: &std::path::Path) -> Result<std::path::PathBuf, Diagnostic> {
    frontend::project::find_workspace_root(&start).ok_or_else(no_manifest)
}

fn workspace_scope_of(start: &std::path::Path) -> Option<std::path::PathBuf> {
    let scope = frontend::project::find_workspace_root(start)?;
    let manifest = frontend::project::load_manifest(&scope).ok()??;
    manifest.workspace.is_some().then_some(scope)
}

pub fn resolve_member(
    ws_root: &std::path::Path,
    name: &str,
) -> Result<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>), Diagnostic> {
    let unknown = || Diagnostic::new(Code::E108, format!("unknown workspace member `{name}`"));
    let manifest = frontend::project::load_manifest(ws_root)?.ok_or_else(unknown)?;
    let ws = manifest.workspace.ok_or_else(unknown)?;
    let members = frontend::project::resolve_workspace_members(ws_root, &ws)?;
    members.get(name).cloned().ok_or_else(unknown)
}

pub fn resolve_scope_target(
    path: Option<&str>,
    package: Option<&str>,
) -> Result<ScopeTarget, Diagnostic> {
    if let Some(p) = path {
        let start = {
            let p = std::path::Path::new(p);
            if p.is_file() {
                p.parent().unwrap_or(std::path::Path::new(".")).to_path_buf()
            } else {
                p.to_path_buf()
            }
        };
        let scope_root = frontend::project::find_workspace_root(&start);
        return Ok(ScopeTarget {
            scope_root,
            entry: p.to_string(),
            member: None,
        });
    }
    let cwd = std::env::current_dir()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read working directory: {e}")))?;
    if let Some(name) = package {
        let ws_root = frontend::project::find_workspace_root_strict(&cwd).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("unknown workspace member `{name}`"))
        })?;
        let (member_root, cfg) = resolve_member(&ws_root, name)?;
        let entry = cfg.main_path(&member_root).to_string_lossy().into_owned();
        return Ok(ScopeTarget {
            scope_root: Some(ws_root),
            entry,
            member: Some(name.to_string()),
        });
    }
    let scope_root = scope_of(&cwd)?;
    let manifest = frontend::project::load_manifest(&scope_root)?.ok_or_else(no_manifest)?;
    if manifest.workspace.is_none() {
        let cfg = manifest.project.ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("{}: missing [project] section", scope_root.display()))
        })?;
        let entry = cfg.main_path(&scope_root).to_string_lossy().into_owned();
        return Ok(ScopeTarget {
            scope_root: Some(scope_root),
            entry,
            member: None,
        });
    }
    let nearest = frontend::project::find_project_root(&cwd).ok_or_else(no_manifest)?;
    if nearest != scope_root {
        let cfg =
            frontend::project::ProjectConfig::load_from_dir(&nearest)?.ok_or_else(no_manifest)?;
        let entry = cfg.main_path(&nearest).to_string_lossy().into_owned();
        return Ok(ScopeTarget {
            scope_root: Some(scope_root),
            entry,
            member: Some(cfg.name.clone()),
        });
    }
    match manifest.project {
        Some(cfg) => {
            let entry = cfg.main_path(&scope_root).to_string_lossy().into_owned();
            Ok(ScopeTarget {
                scope_root: Some(scope_root),
                entry,
                member: None,
            })
        }
        None => {
            let ws = manifest.workspace.ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("{}: missing [project] section", scope_root.display()))
            })?;
            let members = frontend::project::resolve_workspace_members(&scope_root, &ws)?;
            let mut names: Vec<&str> = members.keys().map(|s| s.as_str()).collect();
            names.sort();
            Err(Diagnostic::new(
                Code::E108,
                format!(
                    "multiple packages in workspace, specify -p <package> ({})",
                    names.join(", ")
                ),
            ))
        }
    }
}

pub fn lock_scope(path: Option<&str>, package: Option<&str>) -> Result<usize, Diagnostic> {
    lock_scope_with(path, package, frontend::native::NativePrefer::from_env())
}

pub fn lock_scope_with(
    path: Option<&str>,
    package: Option<&str>,
    prefer: frontend::native::NativePrefer,
) -> Result<usize, Diagnostic> {
    lock_scope_with_target(path, package, prefer, None)
}

pub fn lock_scope_with_target(
    path: Option<&str>,
    package: Option<&str>,
    prefer: frontend::native::NativePrefer,
    target: Option<&str>,
) -> Result<usize, Diagnostic> {
    if let Some(triple) = target {
        frontend::project::set_evaluation_target_for_triple(triple);
        if let Ok(selected) = sysroot::target::Target::parse(triple) {
            sysroot::target::set_active_target(selected);
        }
    }
    let scope_root = match (path, package) {
        (Some(p), _) => {
            let target = resolve_scope_target(Some(p), None)?;
            target.scope_root.ok_or_else(no_manifest)?
        }
        (None, Some(name)) => {
            let target = resolve_scope_target(None, Some(name))?;
            target.scope_root.ok_or_else(no_manifest)?
        }
        (None, None) => {
            let cwd = std::env::current_dir().map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot read working directory: {e}"))
            })?;
            scope_of(&cwd)?
        }
    };
    let manifest = frontend::project::load_manifest(&scope_root)?.ok_or_else(no_manifest)?;
    let manifest_snapshot = manifest.clone();
    let mut targets: Vec<String> = manifest
        .project
        .as_ref()
        .map(|cfg| cfg.targets.clone())
        .unwrap_or_default();
    let entry_paths: Vec<std::path::PathBuf> = match &manifest_snapshot.workspace {
        Some(ws) => frontend::project::resolve_workspace_members(&scope_root, ws)?
            .values()
            .map(|(_, cfg)| scope_root.join(&cfg.entries.main))
            .collect(),
        None => manifest_snapshot.project.as_ref()
            .map(|cfg| vec![scope_root.join(&cfg.entries.main)])
            .unwrap_or_default(),
    };
    let imported = imported_rust_configs(&entry_paths, 1);
    let mut lock = match manifest.workspace {
        Some(ws) => {
            let members = frontend::project::resolve_workspace_members(&scope_root, &ws)?;
            for (_, cfg) in members.values() {
                targets.extend(cfg.targets.iter().cloned());
            }
            if imported.is_empty() {
                frontend::deplock::ProjectDepLock::resolve_workspace_with(&scope_root, &members, prefer)?
            } else {
                frontend::deplock::ProjectDepLock::resolve_workspace_with_skip_rust(&scope_root, &members, prefer)?
            }
        }
        None => {
            let cfg = manifest.project.ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("{}: missing [project] section", scope_root.display()))
            })?;
            targets.extend(cfg.targets.iter().cloned());
            if imported.is_empty() {
                frontend::deplock::ProjectDepLock::resolve_with(&scope_root, &cfg, prefer)?
            } else {
                frontend::deplock::ProjectDepLock::resolve_with_skip_rust(&scope_root, &cfg, prefer)?
            }
        }
    };
    if !imported.is_empty() {
        let members_snapshot = manifest_snapshot.workspace.as_ref()
            .map(|ws| frontend::project::resolve_workspace_members(&scope_root, ws))
            .transpose()?;
        let mut configs: Vec<(&std::path::Path, &frontend::project::ProjectConfig)> = match &members_snapshot {
            Some(members) => members.values().map(|(dir, cfg)| (dir.as_path(), &**cfg)).collect(),
            None => manifest_snapshot.project.iter().map(|cfg| (scope_root.as_path(), &**cfg)).collect(),
        };
        configs.extend(imported.iter().map(|(dir, cfg)| (dir.as_path(), cfg)));
        lock.rust = frontend::deplock::resolve_rust_graph_for_configs(&scope_root, &configs)?;
        if let Some(name) = manifest_snapshot.project.as_ref().map(|cfg| cfg.name.as_str()) {
            frontend::deplock::grant_imported_rust_capabilities(&mut lock, name);
        }
    }
    targets.sort();
    targets.dedup();
    if let Some(triple) = target {
        let chosen = sysroot::target::select_target(Some(triple), &targets)
            .map_err(|e| Diagnostic::new(Code::E108, e.to_string()))?;
        if !targets.contains(&chosen.triple) {
            targets.push(chosen.triple);
        }
    }
    if let Some(graph) = &lock.rust
        && !frontend::rustdep::toolchain::llvm_compatible(&graph.llvm_version, llvm::LLVM_VERSION_TRIPLET)
    {
        let warning = frontend::rustdep::toolchain::llvm_fallback_warning(
            &graph.llvm_version,
            llvm::LLVM_VERSION_TRIPLET,
        );
        let strict = std::env::var("RNX_STRICT_RUST_LLVM")
            .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
        if strict {
            return Err(Diagnostic::new(Code::E108, warning));
        }
        eprintln!("{warning}");
    }
    lock.pin_sysroots(&targets);
    let count = lock.packages.len();
    lock.write(&scope_root)?;
    Ok(count)
}

pub fn missing_lock() -> Diagnostic {
    Diagnostic::new(Code::E108, "Project.deplock not found, run 'rnx lock'")
}

pub fn update_scope_with(
    path: Option<&str>,
    package: Option<&str>,
    selections: Vec<String>,
    allow_major: bool,
    prefer: frontend::native::NativePrefer,
) -> Result<frontend::deplock::UpdateSummary, Diagnostic> {
    let parsed: Vec<frontend::deplock::UpdateSelection> = selections
        .iter()
        .map(|s| frontend::deplock::parse_update_selector(s))
        .collect::<Result<Vec<_>, _>>()?;
    let scope_root = match (path, package) {
        (Some(p), _) => {
            let target = resolve_scope_target(Some(p), None)?;
            target.scope_root.ok_or_else(no_manifest)?
        }
        (None, Some(name)) => {
            let target = resolve_scope_target(None, Some(name))?;
            target.scope_root.ok_or_else(no_manifest)?
        }
        (None, None) => {
            let cwd = std::env::current_dir().map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot read working directory: {e}"))
            })?;
            scope_of(&cwd)?
        }
    };
    let manifest = frontend::project::load_manifest(&scope_root)?.ok_or_else(no_manifest)?;
    let (lock, summary) = match manifest.workspace {
        Some(ws) => {
            let members = frontend::project::resolve_workspace_members(&scope_root, &ws)?;
            frontend::deplock::ProjectDepLock::update_workspace_lock(
                &scope_root,
                &members,
                prefer,
                &parsed,
                allow_major,
            )?
        }
        None => {
            let cfg = manifest.project.ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("{}: missing [project] section", scope_root.display()))
            })?;
            frontend::deplock::ProjectDepLock::update_lock(&scope_root, &cfg, prefer, &parsed, allow_major)?
        }
    };
    lock.write(&scope_root)?;
    Ok(summary)
}

pub fn enforce_locked_at(scope_root: &std::path::Path) -> Result<(), Diagnostic> {
    enforce_locked_at_with(scope_root, frontend::native::NativePrefer::from_env())
}

pub fn enforce_locked_at_with(
    scope_root: &std::path::Path,
    prefer: frontend::native::NativePrefer,
) -> Result<(), Diagnostic> {
    let manifest = frontend::project::load_manifest(scope_root)?.ok_or_else(no_manifest)?;
    let lock = frontend::deplock::ProjectDepLock::load(scope_root)?.ok_or_else(missing_lock)?;
    match manifest.workspace {
        Some(ws) => {
            let members = frontend::project::resolve_workspace_members(scope_root, &ws)?;
            frontend::deplock::verify_workspace_lock_with(scope_root, &members, &lock, prefer)
        }
        None => {
            let cfg = manifest.project.ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("{}: missing [project] section", scope_root.display()))
            })?;
            frontend::deplock::verify_lock_with(scope_root, &cfg, &lock, prefer)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TestBackend {
    Interpreter,
    Cranelift,
    Llvm,
}

pub enum TestOutcome {
    Completed { output: Vec<String>, failed: i64 },
    Compile(report::CompileFailure),
    Runtime(String),
}

fn is_nested_package(dir: &std::path::Path) -> bool {
    dir.join("Project.config").is_file()
}

pub fn discover_test_files(pkg_root: &std::path::Path) -> Result<Vec<std::path::PathBuf>, Diagnostic> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for sub in ["src", "tests"] {
        let base = pkg_root.join(sub);
        if !base.is_dir() || is_nested_package(&base) {
            continue;
        }
        let mut stack = vec![base];
        while let Some(dir) = stack.pop() {
            let mut entries: Vec<std::path::PathBuf> = Vec::new();
            let read = std::fs::read_dir(&dir).map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", dir.display()))
            })?;
            for entry in read {
                let entry = entry.map_err(|e| {
                    Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", dir.display()))
                })?;
                entries.push(entry.path());
            }
            entries.sort();
            for path in entries {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if path.is_dir() {
                    if !name.starts_with('.') && !is_nested_package(&path) {
                        stack.push(path);
                    }
                } else if name.ends_with(".rnx") {
                    out.push(path);
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

pub fn test_targets(
    package: Option<&str>,
) -> Result<Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)>, Diagnostic> {
    let cwd = std::env::current_dir()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read working directory: {e}")))?;
    if let Some(name) = package {
        let ws_root = frontend::project::find_workspace_root_strict(&cwd).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("unknown workspace member `{name}`"))
        })?;
        let (root, cfg) = resolve_member(&ws_root, name)?;
        return Ok(vec![(root, cfg)]);
    }
    let scope_root = scope_of(&cwd)?;
    let manifest = frontend::project::load_manifest(&scope_root)?.ok_or_else(no_manifest)?;
    if manifest.workspace.is_none() {
        let cfg = manifest.project.ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("{}: missing [project] section", scope_root.display()))
        })?;
        return Ok(vec![(scope_root, cfg)]);
    }
    let nearest = frontend::project::find_project_root(&cwd).ok_or_else(no_manifest)?;
    if nearest != scope_root {
        let cfg =
            frontend::project::ProjectConfig::load_from_dir(&nearest)?.ok_or_else(no_manifest)?;
        return Ok(vec![(nearest, cfg)]);
    }
    match manifest.project {
        Some(cfg) => Ok(vec![(scope_root, cfg)]),
        None => {
            let ws = manifest.workspace.ok_or_else(no_manifest)?;
            let members = frontend::project::resolve_workspace_members(&scope_root, &ws)?;
            let mut names: Vec<&str> = members.keys().map(|s| s.as_str()).collect();
            names.sort();
            Err(Diagnostic::new(
                Code::E108,
                format!(
                    "multiple packages in workspace, specify -p <package> ({})",
                    names.join(", ")
                ),
            ))
        }
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut retry) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = pi;
            retry = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            retry += 1;
            ti = retry;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn member_matches(
    spec: &str,
    cfg_name: &str,
    root: &std::path::Path,
) -> bool {
    let short = match cfg_name.rfind('/') {
        Some(i) if cfg_name.starts_with('@') => &cfg_name[i + 1..],
        _ => cfg_name,
    };
    let dir_name = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let scoped = format!("@std/{short}");
    [cfg_name, short, scoped.as_str(), dir_name.as_str()]
        .iter()
        .any(|cand| glob_match(spec, cand))
}

pub fn test_targets_multi(
    specs: &[String],
) -> Result<Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)>, Diagnostic> {
    if specs.is_empty() {
        return test_targets(None);
    }
    let cwd = std::env::current_dir()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read working directory: {e}")))?;
    let ws_root = frontend::project::find_workspace_root_strict(&cwd).ok_or_else(|| {
        Diagnostic::new(
            Code::E108,
            format!("unknown workspace member `{}`", specs[0]),
        )
    })?;
    let manifest = frontend::project::load_manifest(&ws_root)?.ok_or_else(no_manifest)?;
    let ws = manifest.workspace.ok_or_else(|| {
        Diagnostic::new(
            Code::E108,
            format!("unknown workspace member `{}`", specs[0]),
        )
    })?;
    let members = frontend::project::resolve_workspace_members(&ws_root, &ws)?;
    let positives: Vec<&str> = specs
        .iter()
        .map(|s| s.as_str())
        .filter(|s| !s.starts_with('!'))
        .collect();
    let negatives: Vec<&str> = specs
        .iter()
        .filter_map(|s| s.strip_prefix('!'))
        .collect();
    for spec in &positives {
        if !members
            .values()
            .any(|(root, cfg)| member_matches(spec, &cfg.name, root))
        {
            return Err(Diagnostic::new(
                Code::E108,
                format!("unknown workspace member `{spec}`"),
            ));
        }
    }
    let mut out: Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> =
        Vec::new();
    for (root, cfg) in members.values() {
        let wanted = if positives.is_empty() {
            true
        } else {
            positives
                .iter()
                .any(|spec| member_matches(spec, &cfg.name, root))
        };
        let excluded = negatives
            .iter()
            .any(|spec| member_matches(spec, &cfg.name, root));
        if wanted && !excluded {
            out.push((root.clone(), cfg.clone()));
        }
    }
    if out.is_empty() {
        return Err(Diagnostic::new(
            Code::E108,
            "no packages selected by the given project patterns".to_string(),
        ));
    }
    Ok(out)
}

pub fn test_targets_workspace(
) -> Result<Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)>, Diagnostic> {
    let cwd = std::env::current_dir()
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read working directory: {e}")))?;
    let ws_root = frontend::project::find_workspace_root_strict(&cwd).ok_or_else(|| {
        Diagnostic::new(Code::E108, "`--workspace` needs a workspace root".to_string())
    })?;
    let manifest = frontend::project::load_manifest(&ws_root)?.ok_or_else(no_manifest)?;
    let ws = manifest.workspace.ok_or_else(|| {
        Diagnostic::new(Code::E108, "`--workspace` needs a workspace root".to_string())
    })?;
    let members = frontend::project::resolve_workspace_members(&ws_root, &ws)?;
    let mut out: Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> =
        members.into_values().collect();
    out.sort_by(|a, b| a.1.name.cmp(&b.1.name).then_with(|| a.0.cmp(&b.0)));
    if out.is_empty() {
        return Err(Diagnostic::new(
            Code::E108,
            "no packages selected by `--workspace`".to_string(),
        ));
    }
    Ok(out)
}

#[derive(Clone)]
pub struct ListedTest {
    pub file: String,
    pub name: String,
    pub span: diagnostics::Span,
    pub ignored: bool,
    pub serial: bool,
    pub concurrent: bool,
    pub reason: String,
}

pub fn list_tests(
    pkg_root: &std::path::Path,
    filter: Option<&str>,
    exact: bool,
    skip: &[String],
) -> Result<Vec<ListedTest>, Vec<Diagnostic>> {
    let config = frontend::project::ProjectConfig::load_from_dir(pkg_root)
        .map_err(|e| vec![e])?
        .ok_or_else(|| {
            vec![Diagnostic::new(
                Code::E108,
                format!("{}: missing [project] section", pkg_root.display()),
            )]
        })?;
    let entry = config.main_path(pkg_root);
    let mut extra = discover_test_files(pkg_root).map_err(|e| vec![e])?;
    if let Some(shim) = config.shims_path(pkg_root)
        && shim.is_file()
    {
        extra.push(shim);
    }
    let keep = harness_prelude_keep();
    let graph = frontend::modules::ModuleGraph::build_collecting_extra_parallel_with_keep(
        &entry,
        &extra,
        resolve_jobs(None),
        &keep,
    )?;
    let display_files: Vec<(String, String)> = graph
        .files
        .iter()
        .map(|f| {
            let display = f
                .path
                .strip_prefix(pkg_root)
                .unwrap_or(&f.path)
                .to_string_lossy()
                .replace('\\', "/");
            (f.key.clone(), display)
        })
        .collect();
    let module = graph.resolve_owned().map_err(|e| vec![e])?;
    let mut infos =
        frontend::harness::collect_tests_detailed(&module, filter, exact).map_err(|e| vec![e])?;
    infos.retain(|info| !skip.iter().any(|s| info.name.contains(s.as_str())));
    let mut out = Vec::new();
    for info in &infos {
        let name = &info.name;
        let span = module
            .decls
            .iter()
            .find_map(|d| match &d.node {
                frontend::ast::Decl::Fn(f) if f.is_test && &*f.name == name.as_str() => {
                    Some(d.span)
                }
                _ => None,
            })
            .unwrap_or(diagnostics::Span { start: 0, end: 0 });
        let bare = name.rsplit('.').next().unwrap_or(name.as_str()).to_string();
        out.push(ListedTest {
            file: frontend::harness::display_for(&display_files, name),
            name: bare,
            span,
            ignored: info.ignored.is_some(),
            serial: info.serial,
            concurrent: info.concurrent,
            reason: info.ignored.clone().unwrap_or_default(),
        });
    }
    Ok(out)
}

pub fn load_test_program(
    pkg_root: &std::path::Path,
    filter: Option<&str>,
) -> Result<lir::instr::Module, Vec<Diagnostic>> {
    load_test_program_opt(pkg_root, filter, false, 1)
}

pub fn load_test_program_opt(
    pkg_root: &std::path::Path,
    filter: Option<&str>,
    exact: bool,
    opt_level: u8,
) -> Result<lir::instr::Module, Vec<Diagnostic>> {
    Ok(load_test_program_cfg(pkg_root, filter, exact, opt_level, &CompileConfig::default())?.0)
}

pub fn load_test_program_cfg(
    pkg_root: &std::path::Path,
    filter: Option<&str>,
    exact: bool,
    opt_level: u8,
    cfg: &CompileConfig,
) -> Result<(lir::instr::Module, frontend::profiler::PassProfiler), Vec<Diagnostic>> {
    load_test_program_cfg_failure(pkg_root, filter, exact, opt_level, cfg).map_err(|f| f.into_diags())
}

pub fn load_test_program_cfg_failure(
    pkg_root: &std::path::Path,
    filter: Option<&str>,
    exact: bool,
    opt_level: u8,
    cfg: &CompileConfig,
) -> Result<(lir::instr::Module, frontend::profiler::PassProfiler), report::CompileFailure> {
    load_test_program_cfg_failure_skip(pkg_root, filter, exact, opt_level, cfg, &[])
        .map(|(m, p, _)| (m, p))
}

pub fn load_test_program_cfg_failure_skip(
    pkg_root: &std::path::Path,
    filter: Option<&str>,
    exact: bool,
    opt_level: u8,
    cfg: &CompileConfig,
    skip: &[String],
) -> Result<(lir::instr::Module, frontend::profiler::PassProfiler, usize), report::CompileFailure> {
    load_test_program_cfg_failure_skip_only(pkg_root, filter, exact, opt_level, cfg, skip, None, None)
}

pub fn load_test_program_cfg_failure_skip_only(
    pkg_root: &std::path::Path,
    filter: Option<&str>,
    exact: bool,
    opt_level: u8,
    cfg: &CompileConfig,
    skip: &[String],
    only_file: Option<&str>,
    order: Option<&[String]>,
) -> Result<(lir::instr::Module, frontend::profiler::PassProfiler, usize), report::CompileFailure> {
    let mut profiler = cfg.profiler();
    profiler.start("lex_parse");
    let config = frontend::project::ProjectConfig::load_from_dir(pkg_root)
        .map_err(|e| report::CompileFailure::new(vec![e], None))?
        .ok_or_else(|| {
            report::CompileFailure::new(
                vec![Diagnostic::new(
                    Code::E108,
                    format!("{}: missing [project] section", pkg_root.display()),
                )],
                None,
            )
        })?;
    let entry = config.main_path(pkg_root);
    let cache_ctx = {
        let mut cache_entry = format!("Main:test:{filter:?}:{exact}");
        if !skip.is_empty() {
            cache_entry.push_str(&format!(":{skip:?}"));
        }
        if let Some(only) = only_file {
            cache_entry.push_str(&format!(":file:{only}"));
        }
        if let Some(order) = order {
            cache_entry.push_str(&format!(":order:{order:?}"));
        }
        run_lir_cache::context(&entry.to_string_lossy(), opt_level, &cache_entry, cfg)
    };
    // Filtered runs rebuild so the caller gets an exact test count; a cache
    // hit cannot report how many tests the filter selected.
    if filter.is_none() && skip.is_empty() {
        if let Some(ctx) = &cache_ctx {
        if let Some(cached) = run_lir_cache::load(ctx, cfg.jobs) {
            profiler.stop();
            for pass in ["typecheck", "lower", "opt_pipeline", "verify"] {
                profiler.start(pass);
                profiler.stop();
            }
            profiler.note("lir_cache_hit", 1);
            if cfg.time_passes {
                let mut n = 0usize;
                for p in &cached.source_paths {
                    if let Ok(src) = std::fs::read_to_string(p) {
                        n += src.lines().count();
                    }
                }
                profiler.set_lines(n);
            }
            return Ok((cached.module, profiler, usize::MAX));
        }
        }
    }
    let mut extra = discover_test_files(pkg_root)
        .map_err(|e| report::CompileFailure::new(vec![e], None))?;
    if let Some(shim) = config.shims_path(pkg_root)
        && shim.is_file()
    {
        extra.push(shim);
    }
    let keep = harness_prelude_keep();
    let graph = frontend::modules::ModuleGraph::build_collecting_extra_parallel_with_keep(&entry, &extra, cfg.jobs, &keep)
        .map_err(|errs| report::CompileFailure::new(errs, None))?;
    let snapshot = Some(report::GraphSnapshot::from_graph(&graph));
    let root_pre = graph.root.clone();
    let total_lines_pre = cfg.time_passes.then(|| {
        let mut n = 0;
        for f in &graph.files {
            if let Ok(src) = std::fs::read_to_string(&f.path) {
                n += src.lines().count();
            }
        }
        n
    });
    let decl_files_pre = frontend::modules::merged_decl_files(&graph);
    let fn_lines_pre = frontend::modules::fn_lines(&graph);
    let source_paths_pre: Vec<std::path::PathBuf> =
        graph.files.iter().map(|f| f.path.clone()).collect();
    let runtime_diags_pre = frontend::security::verify_runtime_imports(&graph);
    let isolation_diags_pre = graph.isolation_errors();
    let display_files_pre: Vec<(String, String)> = graph
        .files
        .iter()
        .map(|f| {
            let display = f
                .path
                .strip_prefix(pkg_root)
                .unwrap_or(&f.path)
                .to_string_lossy()
                .replace('\\', "/");
            (f.key.clone(), display)
        })
        .collect();
    let module = match graph.resolve_owned() {
        Ok(m) => m,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    profiler.stop();
    let base_dir = runtime::comptime::base_dir_for(&root_pre);
    if let Some(total_lines) = total_lines_pre {
        profiler.set_lines(total_lines);
    }
    profiler.start("typecheck");
    let mut module = module;
    let display_files = display_files_pre;
    if !skip.is_empty() {
        let mut decls = module.decls.to_vec();
        decls.retain(|d| {
            !matches!(&d.node, frontend::ast::Decl::Fn(f) if f.is_test && skip.iter().any(|s| f.name.contains(s.as_str())))
        });
        module.decls = std::sync::Arc::from(decls);
    }
    let test_count =
        match frontend::harness::generate_test_harness_ordered(&mut module, filter, exact, &display_files, order, only_file) {
            Ok(names) => names.len(),
            Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
        };
    let dump = runtime::comptime::dump_dir_for(&base_dir, cfg.expand_macros);
    let exp_diags = crate::comptime::expand_all(&mut module, &base_dir, dump, Some(&mut profiler));
    let mut exp_errs: Vec<Diagnostic> = Vec::new();
    for d in exp_diags {
        if !d.code.is_warning() {
            exp_errs.push(d);
        }
    }
    if !exp_errs.is_empty() {
        return Err(report::CompileFailure::new(exp_errs, snapshot.clone()));
    }
    let mut errors = frontend::desugar::desugar(&mut module);
    if errors.is_empty() {
        let decl_files = decl_files_pre.clone();
        let surface = config.cabi_path(pkg_root).filter(|p| p.is_file());
        for d in frontend::semantic::check_with_files_and_surface(&module, &decl_files, surface.as_deref()) {
            if !d.code.is_warning() {
                errors.push(d);
            }
        }
        errors.extend(runtime_diags_pre);
    }
    profiler.stop();
    if !errors.is_empty() {
        return Err(report::CompileFailure::new(errors, snapshot.clone()));
    }
    profiler.start("lower");
    let lowered = match lir::lower::lower_parallel(&module, cfg.jobs) {
        Ok(l) => l,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    profiler.stop();
    drop(module);
    profiler.start("opt_pipeline");
    let mut lowered = lowered;
    let opt_timings = lir::opt::optimize_lir_parallel_with_perf_scan(&mut lowered, opt_level, "Main", cfg.jobs, cfg.perf_scan);
    record_opt_subs(&mut profiler, &opt_timings);
    profiler.stop();
    profiler.start("verify");
    errors.extend(lir::verify::verify_parallel(&lowered, cfg.jobs));
    profiler.stop();
    if errors.is_empty() {
        errors.extend(isolation_diags_pre);
    }
    if !errors.is_empty() {
        return Err(report::CompileFailure::new(errors, snapshot.clone()));
    }
    if let Some(ctx) = &cache_ctx {
        profiler.note("lir_cache_miss", 1);
        run_lir_cache::store(
            ctx,
            &lowered,
            &Vec::new(),
            &decl_files_pre,
            &fn_lines_pre,
            &source_paths_pre,
            &root_pre,
        );
    }
    Ok((lowered, profiler, test_count))
}

pub fn run_test_harness(lowered: lir::instr::Module, backend: TestBackend) -> TestOutcome {
    run_test_harness_cfg(
        lowered,
        backend,
        &CompileConfig::default(),
        &mut frontend::profiler::PassProfiler::disabled(),
    )
}

pub fn run_test_harness_cfg(
    lowered: lir::instr::Module,
    backend: TestBackend,
    cfg: &CompileConfig,
    profiler: &mut frontend::profiler::PassProfiler,
) -> TestOutcome {
    if cfg.perf_map && backend == TestBackend::Interpreter {
        eprintln!("warning: --perf-map needs a JIT backend (cranelift|llvm); ignored");
    }
    profiler.start("codegen");
    let outcome = match backend {
        TestBackend::Interpreter => {
            let mut machine = runtime::machine::Machine::new(&lowered);
            profiler.stop();
            profiler.start("exec");
            let outcome = match machine.call("Main", Vec::new()) {
                Ok(v) => match v {
                    runtime::value::Value::Int(f) => TestOutcome::Completed {
                        output: machine.output.clone(),
                        failed: f,
                    },
                    other => TestOutcome::Runtime(format!(
                        "test harness returned non-integer `{}`",
                        other.display()
                    )),
                },
                Err(runtime::machine::ExecError::Throw(v)) => {
                    TestOutcome::Runtime(format!("uncaught throw: {}", v.display()))
                }
                Err(runtime::machine::ExecError::Fatal(m)) => TestOutcome::Runtime(m),
            };
            profiler.stop();
            outcome
        }
        TestBackend::Cranelift => {
            let mut jit = match cranelift::jit::Jit::compile_with_timings_jobs(&lowered, cfg.jobs) {
                Ok((j, t)) => {
                    record_codegen_subs(profiler, &t);
                    j
                }
                Err(e) => {
                    profiler.stop();
                    return TestOutcome::Compile(report::CompileFailure::new(vec![e], None));
                }
            };
            if cfg.perf_map {
                write_perf_map(&jit.perf_entries());
            }
            profiler.stop();
            profiler.start("exec");
            let outcome = match jit.call("Main", &[]) {
                Ok(f) => TestOutcome::Completed {
                    output: Vec::new(),
                    failed: f,
                },
                Err(e) => TestOutcome::Runtime(e.message.clone()),
            };
            profiler.stop();
            outcome
        }
        TestBackend::Llvm => {
            profiler.stop();
            profiler.start("exec");
            let outcome = if cfg.perf_map {
                match llvm::codegen::execute_with_map(&lowered, "Main") {
                    Ok((f, entries)) => {
                        write_perf_map(&entries);
                        TestOutcome::Completed {
                            output: Vec::new(),
                            failed: f,
                        }
                    }
                    Err(e) => TestOutcome::Runtime(e.message.clone()),
                }
            } else {
                match llvm::codegen::execute(&lowered, "Main") {
                    Ok(f) => TestOutcome::Completed {
                        output: Vec::new(),
                        failed: f,
                    },
                    Err(e) => TestOutcome::Runtime(e.message.clone()),
                }
            };
            profiler.stop();
            outcome
        }
    };
    profiler.stop();
    profiler.finish();
    outcome
}

fn fetch_scope_root(package: Option<&str>) -> Result<std::path::PathBuf, Diagnostic> {
    match package {
        Some(name) => {
            let target = resolve_scope_target(None, Some(name))?;
            target.scope_root.ok_or_else(no_manifest)
        }
        None => {
            let cwd = std::env::current_dir().map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot read working directory: {e}"))
            })?;
            scope_of(&cwd)
        }
    }
}

pub fn fetch_scope(
    package: Option<&str>,
) -> Result<Vec<(String, String, String)>, Diagnostic> {
    let scope_root = fetch_scope_root(package)?;
    frontend::fetch::fetch_all_git_deps(&scope_root)
}

pub fn vendor_scope_packages(
    names: &[String],
    dir: Option<&std::path::Path>,
) -> Result<(Vec<String>, std::path::PathBuf), Diagnostic> {
    let cwd = std::env::current_dir().map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot read working directory: {e}"))
    })?;
    let scope_root = frontend::project::find_workspace_root(&cwd).unwrap_or_else(|| cwd.clone());
    let dest = match dir {
        Some(d) if d.is_absolute() => d.to_path_buf(),
        Some(d) => cwd.join(d),
        None => frontend::fetch::default_vendor_dir(&scope_root),
    };
    let (default, overrides) = frontend::stdlib_seed::std_registry_from_env();
    let done = frontend::fetch::vendor_packages(&scope_root, &dest, names, default.as_ref(), &overrides)?;
    Ok((done, dest))
}

pub enum AddResult {
    Added(String),
    Failed(Diagnostic),
    Headless(String),
}

pub fn add_package(
    package: &str,
    path: Option<&std::path::Path>,
    accept_caps: Option<&str>,
    accept_all_caps: bool,
) -> AddResult {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            return AddResult::Failed(Diagnostic::new(
                Code::E108,
                format!("cannot read working directory: {e}"),
            ));
        }
    };
    let Some(root) = frontend::project::find_project_root(&cwd) else {
        return AddResult::Failed(Diagnostic::new(
            Code::E108,
            "no Project.config found; run `rnx init` first",
        ));
    };
    let Some(rel) = path else {
        return add_registry_package(&root, package, accept_caps, accept_all_caps);
    };
    let dep_dir = if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        cwd.join(rel)
    };
    let dep_dir = match std::fs::canonicalize(&dep_dir) {
        Ok(d) => d,
        Err(_) => {
            return AddResult::Failed(Diagnostic::new(
                Code::E108,
                format!("dependency directory `{}` does not exist", rel.display()),
            ));
        }
    };
    let analysis = match frontend::security::analyze_dep_dir(&dep_dir) {
        Ok(a) => a,
        Err(e) => return AddResult::Failed(e),
    };
    if analysis.name != package {
        return AddResult::Failed(Diagnostic::new(
            Code::E108,
            format!(
                "package name mismatch: requested `{package}`, manifest says `{}`",
                analysis.name,
            ),
        ));
    }
    let tier = analysis.tier.to_string();
    let rerun = format!("rnx add {package} --path {} ", dep_dir.display());
    if let Err(outcome) = approve_add_capabilities(package, &rerun, &analysis, accept_caps, accept_all_caps) {
        return outcome;
    }
    if let Err(e) = record_dependency(&root, &dep_dir, &analysis.name) {
        return AddResult::Failed(e);
    }
    match record_lock_entry(&root, &dep_dir, &analysis) {
        Ok(()) => AddResult::Added(format!(
            "Added {package} v{} (tier {tier})",
            analysis.version,
        )),
        Err(e) => AddResult::Failed(e),
    }
}

fn approve_add_capabilities(
    package: &str,
    rerun_prefix: &str,
    analysis: &frontend::security::DepAnalysis,
    accept_caps: Option<&str>,
    accept_all_caps: bool,
) -> Result<(), AddResult> {
    if analysis.capabilities.is_empty() {
        return Ok(());
    }
    if accept_all_caps {
        return Ok(());
    }
    if let Some(list) = accept_caps {
        let accepted: std::collections::BTreeSet<String> = list
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let missing: Vec<&String> = analysis
            .capabilities
            .iter()
            .filter(|c| !accepted.contains(*c))
            .collect();
        if !missing.is_empty() {
            let missing = missing
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(AddResult::Failed(Diagnostic::new(
                Code::E108,
                format!("`--accept-caps` does not cover deduced {missing}"),
            )));
        }
        return Ok(());
    }
    if std::io::stdin().is_terminal() {
        let tier = analysis.tier.to_string();
        println!("package `{package}` (tier {tier}) requests:");
        for c in &analysis.capabilities {
            println!("  {c}");
        }
        return match prompt_grant(&analysis.traces) {
            GrantAnswer::Yes => Ok(()),
            GrantAnswer::No => Err(AddResult::Failed(Diagnostic::new(
                Code::E108,
                format!("add of `{package}` aborted; Project.deplock unchanged"),
            ))),
        };
    }
    let caps = analysis.capabilities.join(",");
    Err(AddResult::Headless(format!(
        "error[S101]: Package '{package}' requires unapproved capabilities: [{}]\nTo approve non-interactively, re-run with:\n  {rerun_prefix}--accept-caps=\"{caps}\"",
        analysis.capabilities.join(", "),
    )))
}

fn parse_add_selector(spec: &str) -> Result<(String, Option<String>), Diagnostic> {
    let bad = || {
        Diagnostic::new(
            Code::E108,
            format!("bad add target `{spec}`: expected `name` or `name@range`"),
        )
    };
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(bad());
    }
    match spec.rfind('@').filter(|&i| i > 0) {
        None => {
            if spec == "@" || !valid_add_name(spec) {
                return Err(bad());
            }
            Ok((spec.to_string(), None))
        }
        Some(i) => {
            let name = spec[..i].trim();
            let selector = spec[i + 1..].trim();
            if name.is_empty() || selector.is_empty() || !valid_add_name(name) {
                return Err(bad());
            }
            Ok((name.to_string(), Some(selector.to_string())))
        }
    }
}

fn valid_add_name(name: &str) -> bool {
    !name.starts_with('@') || name.contains('/')
}

fn add_registry_package(
    root: &std::path::Path,
    spec: &str,
    accept_caps: Option<&str>,
    accept_all_caps: bool,
) -> AddResult {
    let (name, selector) = match parse_add_selector(spec) {
        Ok(parsed) => parsed,
        Err(e) => return AddResult::Failed(e),
    };
    let range = selector.clone().unwrap_or_else(|| "latest".to_string());
    if !frontend::fetch::is_valid_range(&range) {
        return AddResult::Failed(Diagnostic::new(
            Code::E108,
            format!("selector `{range}` for package `{name}` is not a valid range (`*`, `latest`, `X.Y.Z`, `^`, `~`, `>=`); dist-tags are not resolved by this client"),
        ));
    }
    let manifest = match frontend::project::load_manifest(root) {
        Ok(Some(manifest)) => manifest,
        Ok(None) => {
            return AddResult::Failed(Diagnostic::new(
                Code::E108,
                "project has no Project.config".to_string(),
            ));
        }
        Err(e) => return AddResult::Failed(e),
    };
    let consumer = match manifest.project.as_ref() {
        Some(cfg) => cfg.clone(),
        None => {
            return AddResult::Failed(Diagnostic::new(
                Code::E108,
                "Project.config has no `project` object".to_string(),
            ));
        }
    };
    if let Some(existing) = consumer.dependencies.get(&name)
        && !matches!(existing, frontend::project::DependencySpec::Semver { .. })
    {
        return AddResult::Failed(Diagnostic::new(
            Code::E108,
            format!("dependency `{name}` already declared with a different source"),
        ));
    }
    let have = frontend::fetch::scan_cache_have();
    let (dep_dir, dep_cfg, resolved) = match frontend::fetch::resolve_registry_package(
        &name,
        &range,
        consumer.registry.as_ref(),
        &consumer.registries,
        None,
        &have,
        None,
    ) {
        Ok(resolved) => resolved,
        Err(e) => return AddResult::Failed(e),
    };
    if dep_cfg.name != name {
        return AddResult::Failed(Diagnostic::new(
            Code::E108,
            format!(
                "package name mismatch: requested `{name}`, registry says `{}`",
                dep_cfg.name,
            ),
        ));
    }
    let analysis = if dep_cfg.permissions.is_some() || name.starts_with("@std/") {
        match frontend::security::declared_dep_analysis(
            &dep_cfg.name,
            &resolved,
            dep_cfg.permissions.as_deref(),
        ) {
            Ok(analysis) => analysis,
            Err(e) => return AddResult::Failed(e),
        }
    } else {
        match frontend::security::analyze_dep_dir(&dep_dir) {
            Ok(analysis) => analysis,
            Err(e) => return AddResult::Failed(e),
        }
    };
    let rerun = format!("rnx add {spec} ");
    if let Err(outcome) =
        approve_add_capabilities(&name, &rerun, &analysis, accept_caps, accept_all_caps)
    {
        return outcome;
    }
    let stored = selector.unwrap_or_else(|| format!("^{resolved}"));
    if let Err(e) = record_registry_dependency(root, &name, &stored) {
        return AddResult::Failed(e);
    }
    let prefer = frontend::native::NativePrefer::from_env();
    let manifest = match frontend::project::load_manifest(root) {
        Ok(Some(manifest)) => manifest,
        Ok(None) => {
            return AddResult::Failed(Diagnostic::new(
                Code::E108,
                "project has no Project.config".to_string(),
            ));
        }
        Err(e) => return AddResult::Failed(e),
    };
    let lock = match manifest.workspace {
        Some(ws) => {
            let members = match frontend::project::resolve_workspace_members(root, &ws) {
                Ok(members) => members,
                Err(e) => return AddResult::Failed(e),
            };
            frontend::deplock::ProjectDepLock::resolve_workspace_with(root, &members, prefer)
        }
        None => {
            let cfg = match manifest.project {
                Some(cfg) => cfg,
                None => {
                    return AddResult::Failed(Diagnostic::new(
                        Code::E108,
                        "Project.config has no `project` object".to_string(),
                    ));
                }
            };
            frontend::deplock::ProjectDepLock::resolve_with(root, &cfg, prefer)
        }
    };
    let lock = match lock {
        Ok(lock) => lock,
        Err(e) => return AddResult::Failed(e),
    };
    if let Err(e) = lock.write(root) {
        return AddResult::Failed(e);
    }
    match lock.packages.iter().find(|p| p.name == name) {
        Some(pinned) => {
            let mut report = format!(
                "Added {name} v{} (tier {})\nchecksum: {}",
                pinned.version, pinned.tier, pinned.checksum,
            );
            if let Some(digest) = pinned.artifact_digest.as_deref() {
                report.push_str(&format!("\nartifactDigest: {digest}"));
            }
            AddResult::Added(report)
        }
        None => AddResult::Failed(Diagnostic::new(
            Code::E108,
            format!("package `{name}` missing from Project.deplock after lock"),
        )),
    }
}

fn record_registry_dependency(
    root: &std::path::Path,
    name: &str,
    range: &str,
) -> Result<(), Diagnostic> {
    let manifest_path = root.join(frontend::project::MANIFEST_FILE);
    let manifest = frontend::project::load_manifest(root)?.ok_or_else(|| {
        Diagnostic::new(Code::E108, "project has no Project.config".to_string())
    })?;
    let project = manifest.project.as_ref().ok_or_else(|| {
        Diagnostic::new(Code::E108, "Project.config has no `project` object".to_string())
    })?;
    let link = match project.dependencies.get(name) {
        Some(frontend::project::DependencySpec::Semver { version, link }) => {
            if version == range {
                return Ok(());
            }
            *link
        }
        Some(_) => {
            return Err(Diagnostic::new(
                Code::E108,
                format!("dependency `{name}` already declared with a different source"),
            ));
        }
        None => frontend::license::LinkPreference::Auto,
    };
    let spec = frontend::project::DependencySpec::Semver { version: range.to_string(), link };
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", manifest_path.display()))
    })?;
    let out = frontend::project::upsert_dependency_source(&text, name, &spec)?;
    std::fs::write(&manifest_path, out).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write `{}`: {e}", manifest_path.display()))
    })?;
    Ok(())
}

enum GrantAnswer {
    Yes,
    No,
}

fn prompt_grant(traces: &[frontend::capabilities::CallChain]) -> GrantAnswer {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        print!("Do you want to grant these capabilities? [y/N/inspect] ");
        let _ = std::io::stdout().flush();
        let answer = lines.next().and_then(|l| l.ok()).unwrap_or_default();
        let answer = answer.trim().to_ascii_lowercase();
        match answer.as_str() {
            "y" | "yes" => return GrantAnswer::Yes,
            "inspect" => {
                for t in traces {
                    println!("  {} (delegated: {})", t.capability, t.is_delegated);
                    for n in &t.nodes {
                        println!("    {}:{}:{} {}", n.file, n.line, n.col, n.symbol);
                    }
                }
            }
            _ => return GrantAnswer::No,
        }
    }
}

fn record_dependency(
    root: &std::path::Path,
    dep_dir: &std::path::Path,
    name: &str,
) -> Result<(), Diagnostic> {
    let manifest_path = root.join(frontend::project::MANIFEST_FILE);
    let manifest =
        frontend::project::load_manifest(root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "project has no Project.config".to_string())
        })?;
    let rel = pathdiff_relative(root, dep_dir);
    let project = manifest.project.as_ref().ok_or_else(|| {
        Diagnostic::new(Code::E108, "Project.config has no `project` object".to_string())
    })?;
    match project.dependencies.get(name) {
        Some(frontend::project::DependencySpec::Path { path, .. })
            if path.to_string_lossy().replace('\\', "/") == rel =>
        {
            return Ok(())
        }
        Some(_) => {
            return Err(Diagnostic::new(
                Code::E108,
                format!("dependency `{name}` already declared with a different source"),
            ));
        }
        None => {}
    }
    let spec = frontend::project::DependencySpec::Path { path: std::path::PathBuf::from(&rel), link: frontend::license::LinkPreference::Auto };
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", manifest_path.display()))
    })?;
    let out = frontend::project::upsert_dependency_source(&text, name, &spec)?;
    std::fs::write(&manifest_path, out).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write `{}`: {e}", manifest_path.display()))
    })?;
    Ok(())
}

fn pathdiff_relative(root: &std::path::Path, dir: &std::path::Path) -> String {
    if let Ok(rel) = dir.strip_prefix(root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    let mut r = root.components().peekable();
    let mut d = dir.components().peekable();
    while r.peek() == d.peek() {
        if r.peek().is_none() {
            break;
        }
        r.next();
        d.next();
    }
    let mut out = String::new();
    for _ in r {
        out.push_str("../");
    }
    for c in d {
        out.push_str(&c.as_os_str().to_string_lossy().replace('\\', "/"));
        out.push('/');
    }
    out.trim_end_matches('/').to_string()
}

fn record_lock_entry(
    root: &std::path::Path,
    dep_dir: &std::path::Path,
    analysis: &frontend::security::DepAnalysis,
) -> Result<(), Diagnostic> {
    let mut lock = frontend::deplock::ProjectDepLock::load(root)?.unwrap_or(
        frontend::deplock::ProjectDepLock {
            version: frontend::deplock::LOCK_VERSION,
            grants: Vec::new(),
            grants_hash: None,
            packages: Vec::new(),
            sysroots: Default::default(),
            rust: None,
        },
    );
    let checksum = frontend::checksum::compute_package_checksum(dep_dir)?;
    let rel = pathdiff_relative(root, dep_dir);
    let dep_license = frontend::project::ProjectConfig::load_from_dir(dep_dir)
        .ok()
        .flatten()
        .and_then(|c| c.license.clone());
    let dep_license = Some(frontend::license::resolve_package_license(dep_dir, dep_license.as_deref()));
    lock.packages.retain(|p| p.name != analysis.name);
    lock.packages.push(frontend::deplock::LockedPackage {
        name: analysis.name.clone(),
        alias: None,
        version: analysis.version.clone(),
        source: format!("path:{rel}"),
        checksum,
        artifact_digest: None,
        license: dep_license,
        link: Some("static".to_string()),
        dependencies: Vec::new(),
        tier: analysis.tier.to_string(),
        requires: analysis.capabilities.clone(),
        effective_requires: analysis.capabilities.clone(),
        dynamic_requires: Vec::new(),
    });
    ensure_root_entry(root, &mut lock)?;
    lock.packages.sort_by(|a, b| a.name.cmp(&b.name));
    let root_config = frontend::project::ProjectConfig::load_from_dir(root)?.ok_or_else(|| {
        Diagnostic::new(Code::E108, "no Project.config found; run `rnx init` first")
    })?;
    frontend::deplock::stamp_grants(&mut lock, &root_config)?;
    lock.write(root)
}

fn ensure_root_entry(
    root: &std::path::Path,
    lock: &mut frontend::deplock::ProjectDepLock,
) -> Result<(), Diagnostic> {
    if lock.packages.iter().any(|p| p.source == "root") {
        return Ok(());
    }
    let config = frontend::project::ProjectConfig::load_from_dir(root)?.ok_or_else(|| {
        Diagnostic::new(Code::E108, "no Project.config found; run `rnx init` first")
    })?;
    let checksum = frontend::checksum::compute_package_checksum(root)?;
    let root_license = Some(frontend::license::resolve_package_license(root, config.license.as_deref()));
    lock.packages.push(frontend::deplock::LockedPackage {
        name: config.name.clone(),
        alias: None,
        version: config.version.clone(),
        source: "root".to_string(),
        checksum,
        artifact_digest: None,
        license: root_license,
        link: Some("static".to_string()),
        dependencies: Vec::new(),
        tier: "pure".to_string(),
        requires: Vec::new(),
        effective_requires: Vec::new(),
        dynamic_requires: Vec::new(),
    });
    Ok(())
}

pub fn apply_locked_spawn_gate(scope_root: Option<&std::path::Path>) {
    let Some(root) = scope_root else {
        runtime::native::rnx_clear_spawn_restriction();
        return;
    };
    use std::str::FromStr;
    let mut allowed: Vec<String> = Vec::new();
    if let Ok(Some(lock)) = frontend::deplock::ProjectDepLock::load(root) {
        for pkg in &lock.packages {
            for cap in &pkg.effective_requires {
                if let Ok(frontend::capabilities::Capability::ProcessSpawn(bin)) =
                    frontend::capabilities::Capability::from_str(cap.trim())
                    && !bin.is_empty()
                    && !allowed.iter().any(|b| b == &bin)
                {
                    allowed.push(bin);
                }
            }
        }
    }
    let csv = allowed.join(",");
    runtime::native::rnx_set_spawn_allowlist(csv.as_ptr(), csv.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> crate::scratch::Scratch {
        crate::scratch::dir(&format!("gitignore-{tag}"))
    }

    #[test]
    fn add_selector_bare_name_resolves_latest() {
        assert_eq!(
            parse_add_selector("sqlite-rnx").unwrap(),
            ("sqlite-rnx".to_string(), None)
        );
    }

    #[test]
    fn add_selector_scoped_bare_name_keeps_scope() {
        assert_eq!(
            parse_add_selector("@std/fs").unwrap(),
            ("@std/fs".to_string(), None)
        );
    }

    #[test]
    fn add_selector_latest_and_ranges_split_on_last_at() {
        assert_eq!(
            parse_add_selector("@std/fs@latest").unwrap(),
            ("@std/fs".to_string(), Some("latest".to_string()))
        );
        assert_eq!(
            parse_add_selector("widget@^1.2.0").unwrap(),
            ("widget".to_string(), Some("^1.2.0".to_string()))
        );
        assert_eq!(
            parse_add_selector("widget@1.2.0").unwrap(),
            ("widget".to_string(), Some("1.2.0".to_string()))
        );
    }

    #[test]
    fn add_selector_rejects_bad_shapes() {
        for bad in ["", "   ", "@", "widget@", "@1.2.0", "  @  "] {
            assert!(parse_add_selector(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn gitignore_missing_file_is_created() {
        let dir = scratch("missing");
        let path = dir.join(".gitignore");
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ".rnx-cache/\n.vendor/\n");
    }

    #[test]
    fn gitignore_existing_content_survives() {
        let dir = scratch("append");
        let path = dir.join(".gitignore");
        std::fs::write(&path, "target/\n*.log").unwrap();
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "target/\n*.log\n.rnx-cache/\n.vendor/\n"
        );
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "target/\n*.log\n.rnx-cache/\n.vendor/\n"
        );
    }

    #[test]
    fn gitignore_existing_entry_left_untouched() {
        let dir = scratch("untouched");
        let path = dir.join(".gitignore");
        std::fs::write(&path, "target/\n.rnx-cache/\n").unwrap();
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "target/\n.rnx-cache/\n.vendor/\n"
        );
    }

    #[test]
    fn gitignore_anchored_entry_left_untouched() {
        let dir = scratch("anchored");
        let path = dir.join(".gitignore");
        std::fs::write(&path, "target/\n/.rnx-cache/\n").unwrap();
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "target/\n/.rnx-cache/\n.vendor/\n"
        );
    }

    #[test]
    fn gitignore_crlf_uses_crlf() {
        let dir = scratch("crlf");
        let path = dir.join(".gitignore");
        std::fs::write(&path, "target/\r\n*.log\r\n").unwrap();
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "target/\r\n*.log\r\n.rnx-cache/\r\n.vendor/\r\n"
        );
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "target/\r\n*.log\r\n.rnx-cache/\r\n.vendor/\r\n"
        );
    }

    #[test]
    fn gitignore_indented_entry_is_not_present() {
        let dir = scratch("indented");
        let path = dir.join(".gitignore");
        std::fs::write(&path, "target/\n .rnx-cache/\n").unwrap();
        ensure_gitignore_entry(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "target/\n .rnx-cache/\n.rnx-cache/\n.vendor/\n"
        );
    }

    #[test]
    fn toolchain_memo_key_covers_path_and_llvm_override() {
        assert_eq!(
            toolchain_memo_key(None, Some("  ".to_string())),
            (std::ffi::OsString::new(), None)
        );
        assert_eq!(
            toolchain_memo_key(Some(std::ffi::OsString::from("/a:/b")), Some("22.1".to_string())),
            (
                std::ffi::OsString::from("/a:/b"),
                Some("22.1".to_string())
            )
        );
        assert_ne!(
            toolchain_memo_key(Some(std::ffi::OsString::from("/a")), None),
            toolchain_memo_key(Some(std::ffi::OsString::from("/b")), None)
        );
    }

    #[test]
    fn toolchain_memo_reuses_success_and_reprobes_on_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let info = frontend::rustdep::toolchain::ToolchainInfo {
            cargo: "1.0".to_string(),
            rustc: "1.0".to_string(),
            llvm: "23.1".to_string(),
            host: "x86_64-unknown-linux-gnu".to_string(),
            cargo_path: std::path::PathBuf::from("cargo"),
            rustc_path: std::path::PathBuf::from("rustc"),
        };
        let cache = std::sync::Mutex::new(std::collections::BTreeMap::new());
        let calls = AtomicUsize::new(0);
        let key = toolchain_memo_key(Some(std::ffi::OsString::from("/a")), None);
        let first = detect_toolchain_with_memo(&cache, key.clone(), || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        let second = detect_toolchain_with_memo(&cache, key.clone(), || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let other = toolchain_memo_key(Some(std::ffi::OsString::from("/b")), None);
        detect_toolchain_with_memo(&cache, other.clone(), || {
            calls.fetch_add(1, Ordering::SeqCst);
            Err("missing".to_string())
        })
        .unwrap_err();
        let recovered = detect_toolchain_with_memo(&cache, other, || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        assert_eq!(recovered, info);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        detect_toolchain_with_memo(&cache, key, || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(info.clone())
        })
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn imported_rust_configs_direct_matches_graph_dirs() {
        struct VendorGuard(Option<std::ffi::OsString>);
        impl Drop for VendorGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(value) => unsafe {
                        std::env::set_var(frontend::fetch::LOCAL_VENDOR_ENV, value);
                    },
                    None => unsafe {
                        std::env::remove_var(frontend::fetch::LOCAL_VENDOR_ENV);
                    },
                }
            }
        }

        let dir = scratch("imported-rust-dirs");
        let app = dir.join("app");
        let helper = dir.join("helper");
        let vendor = dir.join("vendor");
        let probe = vendor.join("@std").join("probe");
        let prelude = vendor.join("@std").join("prelude");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::create_dir_all(helper.join("src")).unwrap();
        std::fs::create_dir_all(probe.join("src")).unwrap();
        std::fs::create_dir_all(prelude.join("src")).unwrap();
        std::fs::write(
            app.join("Project.config"),
            "export default {\n    project: { name: \"app\", version: \"0.1.0\" },\n    dependencies: { helper: { path: \"../helper\" } }\n}\n",
        )
        .unwrap();
        std::fs::write(
            app.join("src/main.rnx"),
            "import { f } from \"@std/probe\";\nimport { g } from \"helper\";\nfn Main(): Int {\n    return f() + g();\n}\n",
        )
        .unwrap();
        std::fs::write(
            helper.join("Project.config"),
            "export default {\n    project: { name: \"helper\", version: \"0.1.0\" },\n    entries: { main: \"src/lib.rnx\" },\n    dependencies: { helper_rust: { rust: \"0.4\" } }\n}\n",
        )
        .unwrap();
        std::fs::write(helper.join("src/lib.rnx"), "export fn g(): Int {\n    return 2;\n}\n").unwrap();
        std::fs::write(
            probe.join("Project.config"),
            "export default {\n    project: { name: \"@std/probe\", version: \"1.0.0\" },\n    entries: { main: \"src/lib.rnx\" },\n    dependencies: { probe_rust: { rust: \"0.4\" } }\n}\n",
        )
        .unwrap();
        std::fs::write(probe.join("src/lib.rnx"), "export fn f(): Int {\n    return 1;\n}\n").unwrap();
        std::fs::write(
            prelude.join("Project.config"),
            "export default {\n    project: { name: \"@std/prelude\", version: \"0.5.1\" },\n    entries: { main: \"src/lib.rnx\" }\n}\n",
        )
        .unwrap();
        std::fs::write(
            prelude.join("src/lib.rnx"),
            "export class Int {}\nexport class Float {}\nexport class FastFloat {}\nexport class Bool {}\nexport class String {}\nexport class Char {}\nexport class Array {}\nexport class Map {}\nexport class Set {}\nexport class Date {}\nexport class Error {}\nexport class Any {}\nexport class Void {}\nexport class GenRef {}\nexport class Result {}\nexport class Iterator {}\n",
        )
        .unwrap();
        let _vendor_guard = VendorGuard(std::env::var_os(frontend::fetch::LOCAL_VENDOR_ENV));
        unsafe {
            std::env::set_var(frontend::fetch::LOCAL_VENDOR_ENV, &vendor);
        }
        let entry = app.join("src/main.rnx");
        let graph = frontend::modules::ModuleGraph::build_collecting_parallel(&entry, 1)
            .expect("fixture graph builds");
        let from_graph = imported_rust_configs_with_graphs(&[entry.clone()], 1, &[graph]);
        let direct = imported_rust_configs(&[entry], 1);
        let canon = |dirs: &[(std::path::PathBuf, frontend::project::ProjectConfig)]| -> Vec<std::path::PathBuf> {
            let mut out: Vec<std::path::PathBuf> = dirs
                .iter()
                .map(|(d, _)| std::fs::canonicalize(d).unwrap_or_else(|_| d.clone()))
                .collect();
            out.sort();
            out
        };
        let expected = canon(&from_graph);
        let got = canon(&direct);
        assert_eq!(got, expected, "direct collection must match the graph-derived dirs");
        assert_eq!(
            got,
            vec![
                std::fs::canonicalize(&helper).unwrap(),
                std::fs::canonicalize(&probe).unwrap(),
            ],
            "fixture covers a path dep with a rust dep and an @std override with a rust dep"
        );
    }
}

#[cfg(test)]
mod legacy_surface_tests {
    use diagnostics::Code;

    #[test]
    fn cabi_silences_legacy_warnings() {
        let warnings = super::legacy_surface_warnings(true, true, ["a"].into_iter());
        assert!(warnings.is_empty());
    }

    #[test]
    fn lib_alias_warns_per_symbol() {
        let warnings = super::legacy_surface_warnings(false, true, ["add", "sub"].into_iter());
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().all(|w| w.code == Code::W205));
        assert!(warnings[0].message.contains("`add`"));
    }

    #[test]
    fn missing_surface_warns_once() {
        let warnings = super::legacy_surface_warnings(false, false, ["add"].into_iter());
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, Code::W206);
    }
}
