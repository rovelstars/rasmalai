#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

pub mod args;
pub mod audit;
pub mod check;
pub mod checkout;
pub mod comptime;
pub mod delta;
pub mod dev;
pub mod fix;
pub mod fmt;
pub mod mcp;
pub mod styles;
pub mod lint;
pub mod lsp;
pub mod publish;
pub mod repl;
pub mod report;
pub mod task;
pub mod telemetry;
pub mod term;
pub mod test_runner;
pub mod unpack;
pub mod version;
pub mod watcher;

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
            lir::opt::optimize_lir(&mut lm, 1, "Main");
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
    let entry = resolve_entry(&lowered, entry);
    lir::opt::optimize_lir(&mut lowered, 1, entry);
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
        Code::E402 => "align the file schema with the declared record type",
        Code::E501 => "pass --token <token> or set RNX_TOKEN in your environment",
        Code::S101 => "approve the capability and re-lock, or remove the offending use",
        Code::S102 => "narrow the package code or deliberately widen the `[permissions]` ceiling",
        Code::S201 => "pass the delegated value through untouched or request the ambient grant",
        Code::S301 => "never target `Project.config`, `Project.deplock`, `.git`, or cache dirs from dependency code",
        Code::S401 => "add a covering `sys:exec:<name>` grant with explicit approval",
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
    let entry = resolve_entry(&lowered, entry);
    lir::opt::optimize_lir(&mut lowered, 1, entry);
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
    pub fn_lines: std::collections::BTreeMap<String, frontend::modules::FnLine>,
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
    /// Replace the entry with the generated benchmark harness, keeping only
    /// bench blocks whose display name contains this filter. Empty means all.
    pub bench_harness: Option<String>,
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
            bench_harness: None,
        }
    }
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

pub fn write_perf_map(entries: &[(String, usize, usize)]) {
    let path = std::env::temp_dir().join(format!("perf-{}.map", std::process::id()));
    let mut text = String::new();
    for (name, addr, size) in entries {
        text.push_str(&format!("{addr:x} {size:x} {name}\n"));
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

fn imported_rust_configs_inner(
    entries: &[std::path::PathBuf],
    jobs: usize,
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
        .filter_map(|dir| frontend::project::ProjectConfig::load_from_dir(&dir).ok().flatten().map(|cfg| (dir, cfg)))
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
            for entry in entries {
                if let Ok(graph) =
                    frontend::modules::ModuleGraph::build_collecting_parallel(entry, jobs.max(1))
                {
                    override_dirs_from_graph(&graph, &anchor, &mut graph_dirs);
                }
            }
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
                imported.push((dir, cfg));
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
    load_program_cfg_inner(path, opt_level, entry, cfg, Some(graph))
}

fn load_program_cfg_inner(
    path: &str,
    opt_level: u8,
    entry: &str,
    cfg: &CompileConfig,
    prebuilt: Option<frontend::modules::ModuleGraph>,
) -> Result<FileProgram, report::CompileFailure> {
    let mut profiler = cfg.profiler();
    profiler.start("lex_parse");
    let graph = match prebuilt {
        Some(g) => Ok(g),
        None => frontend::modules::ModuleGraph::build_collecting_parallel(std::path::Path::new(path), cfg.jobs),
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
            .map(|(k, v)| (k.clone(), (v.line, v.col)))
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
    let mut errors = frontend::desugar::desugar(&mut module);
    let mut warnings = Vec::new();
    if errors.is_empty() {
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
    profiler.start("opt_pipeline");
    let mut lowered = lowered;
    let entry = resolve_entry(&lowered, entry);
    let opt_timings = lir::opt::optimize_lir_parallel(&mut lowered, opt_level, entry, cfg.jobs);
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
        for decl in &f.module.decls {
            if let frontend::ast::Decl::Fn(fd) = &decl.node
                && fd.access == frontend::ast::Access::Export
                && !fd.is_test
            {
                out.insert(if f.key.is_empty() {
                    fd.name.clone()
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
    for decl in &module.decls {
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
            let has_len = params.iter().any(|(n, t)| n == &want && matches!(t, CABI::Int));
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
        out.push(ExportedFn { name: short, params, ret, docs: f.docs.clone() });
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
    let extra: Vec<std::path::PathBuf> = surface.iter().cloned().collect();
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
        exports.iter().map(|e| e.name.as_str()),
    );
    profiler.start("lower");
    let lowered = match lir::lower::lower(&module) {
        Ok(l) => l,
        Err(e) => return Err(report::CompileFailure::new(vec![e], snapshot.clone())),
    };
    profiler.stop();
    profiler.start("opt_pipeline");
    let mut lowered = lowered;
    if let Some(names) = &surface_names {
        for f in &mut lowered.functions {
            if f.is_pub && !names.contains(&f.name) {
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
    let object = llvm::codegen::emit_library_with_debug(
        &lowered,
        "rnx_module",
        opt,
        target,
        debug,
        lib_prefix,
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
    pub packages: Vec<(String, std::path::PathBuf, frontend::project::ProjectConfig)>,
    pub workspace: bool,
}

pub fn resolve_doc_targets(
    cwd: &std::path::Path,
    package: Option<&str>,
    no_deps: bool,
) -> Result<DocTargets, diagnostics::Diagnostic> {
    use diagnostics::{Code, Diagnostic};
    if let Some(ws_root) = frontend::project::find_workspace_root_strict(cwd) {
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
        if !no_deps {
            let mut extra: Vec<(String, std::path::PathBuf, frontend::project::ProjectConfig)> =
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
        }
        return Ok(DocTargets { root: ws_root, packages, workspace: true });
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
        let mut packages = vec![(cfg.name.clone(), proj_root.clone(), cfg)];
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
            inputs.push(frontend::doc::DocInput { name: modname, module: f.module.clone() });
        }
    }
    let manifest =
        frontend::project::Manifest { project: Some(cfg.clone()), workspace: None };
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
        project: Some(cfg.clone()),
        workspace: None,
    };
    let extra = frontend::pack::bindgen_output_files(dir, &manifest);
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
    pub packages: Vec<(String, std::path::PathBuf, frontend::project::ProjectConfig)>,
}

pub fn resolve_pack_targets(
    cwd: &std::path::Path,
    package: Option<&str>,
) -> Result<PackTargets, diagnostics::Diagnostic> {
    use diagnostics::{Code, Diagnostic};
    if let Some(ws_root) = frontend::project::find_workspace_root_strict(cwd) {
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

#[cfg(target_os = "linux")]
fn trim_process_heap() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe {
        malloc_trim(0);
    }
}

#[cfg(not(target_os = "linux"))]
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
    prebuilt: Option<frontend::modules::ModuleGraph>,
) -> Result<BuildOutput, report::CompileFailure> {
    let opt_level = if release { opt_level.max(1) } else { opt_level };
    let mut prog = match prebuilt {
        Some(g) => load_program_cfg_with_graph_failure(g, path, opt_level, entry, cfg)?,
        None => load_program_cfg_failure(path, opt_level, entry, cfg)?,
    };
    trim_process_heap();
    let entry = resolve_entry(&prog.lir, entry);
    let native_symbols: Vec<String> = lir::instr::used_native_symbols(
        &prog.lir,
        frontend::rustdep::graph::BRIDGE_CRATE_NAME,
    )
    .into_iter()
    .collect();
    let opt = if release {
        llvm::codegen::OptLevel::Release
    } else {
        llvm::codegen::OptLevel::Dev
    };
    let debug = if release { None } else { prog.debug.as_ref() };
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
        let bytes = llvm::codegen::emit_bitcode(&prog.lir, "rnx_module", entry, opt, target)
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
            llvm::codegen::emit_objects_cached(
                &prog.lir,
                "rnx_module",
                entry,
                opt,
                target,
                debug,
                units,
                Some(&cache),
            )
            .map_err(|e| report::CompileFailure::new(vec![e], None))
        }
        None => llvm::codegen::emit_objects(
            &prog.lir,
            "rnx_module",
            entry,
            opt,
            target,
            debug,
            units,
        )
        .map_err(|e| report::CompileFailure::new(vec![e], None)),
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
        project: Some(frontend::project::ProjectConfig {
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
            license: None,
            native_pins: std::collections::BTreeMap::new(),
            patch: None,
            tasks: std::collections::BTreeMap::new(),
            bindgen: None,
        }),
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

pub fn resolve_member(
    ws_root: &std::path::Path,
    name: &str,
) -> Result<(std::path::PathBuf, frontend::project::ProjectConfig), Diagnostic> {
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
            member: Some(cfg.name),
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
    let mut lock = match manifest.workspace {
        Some(ws) => {
            let members = frontend::project::resolve_workspace_members(&scope_root, &ws)?;
            for (_, cfg) in members.values() {
                targets.extend(cfg.targets.iter().cloned());
            }
            frontend::deplock::ProjectDepLock::resolve_workspace_with(&scope_root, &members, prefer)?
        }
        None => {
            let cfg = manifest.project.ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("{}: missing [project] section", scope_root.display()))
            })?;
            targets.extend(cfg.targets.iter().cloned());
            frontend::deplock::ProjectDepLock::resolve_with(&scope_root, &cfg, prefer)?
        }
    };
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
    if !imported.is_empty() {
        let members_snapshot = manifest_snapshot.workspace.as_ref()
            .map(|ws| frontend::project::resolve_workspace_members(&scope_root, ws))
            .transpose()?;
        let mut configs: Vec<(&std::path::Path, &frontend::project::ProjectConfig)> = match &members_snapshot {
            Some(members) => members.values().map(|(dir, cfg)| (dir.as_path(), cfg)).collect(),
            None => manifest_snapshot.project.iter().map(|cfg| (scope_root.as_path(), cfg)).collect(),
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

pub fn discover_test_files(pkg_root: &std::path::Path) -> Result<Vec<std::path::PathBuf>, Diagnostic> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for sub in ["src", "tests"] {
        let base = pkg_root.join(sub);
        if !base.is_dir() {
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
                    if !name.starts_with('.') {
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
) -> Result<Vec<(std::path::PathBuf, frontend::project::ProjectConfig)>, Diagnostic> {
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
    let extra = discover_test_files(pkg_root)
        .map_err(|e| report::CompileFailure::new(vec![e], None))?;
    let graph = frontend::modules::ModuleGraph::build_collecting_extra_parallel(&entry, &extra, cfg.jobs)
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
    if let Err(e) =
        frontend::harness::generate_test_harness(&mut module, filter, exact, &display_files)
    {
        return Err(report::CompileFailure::new(vec![e], snapshot.clone()));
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
    let mut errors = frontend::desugar::desugar(&mut module);
    if errors.is_empty() {
        let decl_files = decl_files_pre;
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
    profiler.start("opt_pipeline");
    let mut lowered = lowered;
    let opt_timings = lir::opt::optimize_lir_parallel(&mut lowered, opt_level, "Main", cfg.jobs);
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
    Ok((lowered, profiler))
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
    let mut manifest = frontend::project::load_manifest(root)?.ok_or_else(|| {
        Diagnostic::new(Code::E108, "project has no Project.config".to_string())
    })?;
    let project = manifest.project.as_mut().ok_or_else(|| {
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
    project.dependencies.insert(
        name.to_string(),
        frontend::project::DependencySpec::Semver { version: range.to_string(), link },
    );
    let out = frontend::project::manifest_to_rnx(&manifest);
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
    let mut manifest =
        frontend::project::load_manifest(root)?.ok_or_else(|| {
            Diagnostic::new(Code::E108, "project has no Project.config".to_string())
        })?;
    let rel = pathdiff_relative(root, dep_dir);
    let project = manifest.project.as_mut().ok_or_else(|| {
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
    project.dependencies.insert(
        name.to_string(),
        frontend::project::DependencySpec::Path { path: std::path::PathBuf::from(&rel), link: frontend::license::LinkPreference::Auto },
    );
    let out = frontend::project::manifest_to_rnx(&manifest);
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
        capabilities: analysis.capabilities.clone(),
    });
    ensure_root_entry(root, &mut lock)?;
    lock.packages.sort_by(|a, b| a.name.cmp(&b.name));
    lock.version = frontend::deplock::LOCK_VERSION;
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
        name: config.name,
        alias: None,
        version: config.version,
        source: "root".to_string(),
        checksum,
        artifact_digest: None,
        license: root_license,
        link: Some("static".to_string()),
        dependencies: Vec::new(),
        tier: "pure".to_string(),
        capabilities: Vec::new(),
    });
    Ok(())
}

pub fn apply_locked_spawn_gate(scope_root: Option<&std::path::Path>) {
    let Some(root) = scope_root else {
        runtime::native::rnx_clear_spawn_restriction();
        return;
    };
    let mut allowed: Vec<String> = Vec::new();
    if let Ok(Some(lock)) = frontend::deplock::ProjectDepLock::load(root) {
        for pkg in &lock.packages {
            for cap in &pkg.capabilities {
                if let Some(bin) = cap.strip_prefix("sys:exec:") {
                    let bin = bin.trim();
                    if !bin.is_empty() && !allowed.iter().any(|b| b == bin) {
                        allowed.push(bin.to_string());
                    }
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
