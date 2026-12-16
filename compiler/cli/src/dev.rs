use crate::delta::{self, Delta};
use crate::watcher::Watcher;
use cranelift::jit::Jit;
use diagnostics::Diagnostic;
use frontend::ast as A;
use frontend::semantic::ScopeCache;
use frontend::unsafe_taint::TaintCache;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub enum DevEvent {
    Swapped { names: Vec<String>, elapsed_ms: u128 },
    Restarted { reason: String },
    Broken { count: usize },
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HotReport {
    pub status: String,
    pub swapped_functions: Vec<String>,
    pub compile_time_ms: u128,
    pub diagnostics: Vec<String>,
}

pub enum DevCommand {
    Rebuild { file: Option<PathBuf>, reply: mpsc::Sender<HotReport> },
}

fn render_plain(entry_file: &Path, errs: &[Diagnostic]) -> Vec<String> {
    let theme = diagnostics::theme::AuraTheme::plain();
    let failure = crate::report::CompileFailure::new(errs.to_vec(), None);
    crate::report::render_compile_failure(&theme, entry_file, &failure)
        .to_string()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect()
}

pub fn hot_report(event: &DevEvent, diags: &[Diagnostic], entry_file: &Path, elapsed_ms: u128) -> HotReport {
    match event {
        DevEvent::Swapped { names, .. } => HotReport {
            status: if names.is_empty() { "no_change".to_string() } else { "swapped".to_string() },
            swapped_functions: names.clone(),
            compile_time_ms: elapsed_ms,
            diagnostics: Vec::new(),
        },
        DevEvent::Restarted { reason } => HotReport {
            status: "restarted".to_string(),
            swapped_functions: Vec::new(),
            compile_time_ms: elapsed_ms,
            diagnostics: vec![format!("structural change in {reason}; session restarted")],
        },
        DevEvent::Broken { .. } => HotReport {
            status: "error".to_string(),
            swapped_functions: Vec::new(),
            compile_time_ms: elapsed_ms,
            diagnostics: render_plain(entry_file, diags),
        },
    }
}

const DEV_SPARE_SLOTS: usize = 4096;

enum DevUpdate {
    Swap {
        module: std::sync::Arc<A::Module>,
        lowered: std::sync::Arc<lir::instr::Module>,
        names: Vec<String>,
        elapsed_ms: u128,
        detected: Instant,
    },
    Restart {
        reason: String,
        module: std::sync::Arc<A::Module>,
        lowered: std::sync::Arc<lir::instr::Module>,
    },
    Broken {
        count: usize,
    },
}

struct DevRestart {
    reason: String,
    module: std::sync::Arc<A::Module>,
    lowered: std::sync::Arc<lir::instr::Module>,
}

struct DevState {
    jit: Jit,
    module: std::sync::Arc<A::Module>,
    entry_file: PathBuf,
    entry: String,
    entry_done: bool,
    updates: mpsc::Receiver<DevUpdate>,
    pending_restart: Option<DevRestart>,
    pending_events: VecDeque<DevEvent>,
}

thread_local! {
    static ACTIVE: std::cell::RefCell<Option<std::sync::Arc<std::sync::Mutex<DevState>>>> =
        const { std::cell::RefCell::new(None) };
}

unsafe extern "C" fn dev_install_callback() -> i64 {
    ACTIVE.with(|slot| {
        let state = slot.borrow().clone();
        let Some(state) = state else {
            return 0;
        };
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        state.drain()
    })
}

impl DevState {
    fn apply_swap(
        &mut self,
        module: &std::sync::Arc<A::Module>,
        lowered: &lir::instr::Module,
        names: &[String],
    ) -> Result<(Vec<String>, u128), Diagnostic> {
        let started = Instant::now();
        self.jit
            .intern_statics_for_reload(lowered)
            .map_err(|e| Diagnostic::new(diagnostics::Code::E108, format!("swap statics: {e:?}")))?;
        let mut done = Vec::new();
        for name in names {
            let Some(slot) = self.jit.slot_of(name) else {
                continue;
            };
            self.jit
                .hot_swap_function_preinterned(slot, lowered)
                .map_err(|e| Diagnostic::new(diagnostics::Code::E108, format!("swap `{name}`: {e:?}")))?;
            done.push(name.clone());
        }
        self.module = module.clone();
        if std::env::var_os("RNX_DEV_TRACE").is_some() {
            eprintln!(
                "dev: install {} in {} ms",
                done.join(", "),
                started.elapsed().as_millis()
            );
        }
        Ok((done, started.elapsed().as_millis()))
    }

    /// Drain queued updates while the app thread is at a safe point.
    fn drain(&mut self) -> i64 {
        let mut applied = false;
        loop {
            let update = match self.updates.try_recv() {
                Ok(update) => update,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => break,
            };
            match update {
                DevUpdate::Swap { module, lowered, names, elapsed_ms, detected } => {
                    match self.apply_swap(&module, &lowered, &names) {
                        Ok((done, install_ms)) => {
                            if !done.is_empty() {
                                eprintln!(
                                    "dev: hot swapped {} (build {elapsed_ms} ms, install {install_ms} ms, detect to apply {} ms)",
                                    done.join(", "),
                                    detected.elapsed().as_millis()
                                );
                                self.pending_events.push_back(DevEvent::Swapped {
                                    names: done,
                                    elapsed_ms: elapsed_ms + install_ms,
                                });
                                applied = true;
                            }
                        }
                        Err(e) => {
                            let reason = format!("swap failed: {e:?}");
                            let theme = diagnostics::theme::AuraTheme::active();
                            eprint!(
                                "{}",
                                crate::report::render_compile_failure(&theme, &self.entry_file, &crate::report::CompileFailure::new(vec![e], None))
                            );
                            self.pending_restart = Some(DevRestart {
                                reason,
                                module,
                                lowered,
                            });
                            runtime::native::dev::request_restart();
                            return 2;
                        }
                    }
                }
                DevUpdate::Restart { reason, module, lowered } => {
                    self.pending_restart = Some(DevRestart { reason, module, lowered });
                    runtime::native::dev::request_restart();
                    return 2;
                }
                DevUpdate::Broken { count } => {
                    let theme = diagnostics::theme::AuraTheme::active();
                    eprintln!(
                        "{} with {} error(s); keeping the last good build.",
                        theme.paint(diagnostics::theme::AuraColor::Red, "Build failed"),
                        theme.paint(
                            diagnostics::theme::AuraColor::Orange,
                            &count.to_string()
                        )
                    );
                    self.pending_events.push_back(DevEvent::Broken { count });
                }
            }
        }
        if applied { 1 } else { 0 }
    }
}

pub struct DevRunner {
    entry_file: PathBuf,
    entry: String,
    no_rerun: bool,
    state: std::sync::Arc<std::sync::Mutex<DevState>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    entry_running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    compiler: Option<std::thread::JoinHandle<()>>,
    applier: Option<std::thread::JoinHandle<()>>,
}

fn dev_applier_loop(
    state: std::sync::Arc<std::sync::Mutex<DevState>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    entry_running: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        if entry_running.load(std::sync::atomic::Ordering::Acquire) {
            let applied = {
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                state.drain()
            };
            std::thread::sleep(if applied == 0 {
                Duration::from_millis(2)
            } else {
                Duration::from_millis(1)
            });
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn dev_timing(label: &str, step: &mut Instant) {
    if std::env::var_os("RNX_DEV_TRACE").is_some() {
        eprintln!("dev: build {label} in {} ms", step.elapsed().as_millis());
        *step = Instant::now();
    }
}

struct BuiltModule {
    snapshot: crate::report::GraphSnapshot,
    decl_files: diagnostics::DeclFiles,
    runtime_diags: Vec<Diagnostic>,
    isolation_diags: Vec<Diagnostic>,
    module: A::Module,
    files: Vec<PathBuf>,
}

fn build_module(path: &Path, reuse_deps: bool) -> Result<BuiltModule, crate::report::CompileFailure> {
    let mut step = Instant::now();
    let graph = if reuse_deps {
        frontend::modules::ModuleGraph::build_collecting_reuse_deps(path)
    } else {
        frontend::modules::ModuleGraph::build_collecting(path)
    }
    .map_err(|errs| crate::report::CompileFailure::new(errs, None))?;
    dev_timing("graph", &mut step);
    if std::env::var_os("RNX_DEV_TRACE").is_some() {
        eprintln!("dev: graph files {}", graph.files.len());
    }
    let snapshot = crate::report::GraphSnapshot::from_graph(&graph);
    let decl_files = frontend::modules::merged_decl_files(&graph);
    let runtime_diags = frontend::security::verify_runtime_imports(&graph);
    let isolation_diags = graph.isolation_errors();
    let files: Vec<PathBuf> = graph.files.iter().map(|f| f.path.clone()).collect();
    let mut module = graph
        .resolve_owned()
        .map_err(|e| crate::report::CompileFailure::new(vec![e], Some(snapshot.clone())))?;
    dev_timing("resolve", &mut step);
    frontend::harness::strip_tests(&mut module);
    frontend::harness::strip_benches(&mut module);
    dev_timing("strip", &mut step);
    let errors = frontend::desugar::desugar(&mut module);
    dev_timing("desugar", &mut step);
    if !errors.is_empty() {
        return Err(crate::report::CompileFailure::new(errors, Some(snapshot)));
    }
    Ok(BuiltModule { snapshot, decl_files, runtime_diags, isolation_diags, module, files })
}

fn check_built(
    built: &BuiltModule,
    path: &Path,
    mut taint: Option<(&mut TaintCache, Option<&std::collections::BTreeSet<String>>)>,
    mut scope: Option<(&mut ScopeCache, Option<&std::collections::BTreeSet<String>>)>,
) -> Vec<Diagnostic> {
    let mut step = Instant::now();
    let decl_files = &built.decl_files;
    let surface = crate::cabi_surface_for(path);
    let diags = match taint.take() {
        Some((cache, changed)) => frontend::semantic::check_with_files_and_surface_cached(
            &built.module,
            &decl_files,
            surface.as_deref(),
            cache,
            scope
                .take()
                .map(|(scope, _)| scope)
                .expect("scope cache passed with taint cache"),
            changed,
        ),
        None => frontend::semantic::check_with_files_and_surface(
            &built.module,
            &decl_files,
            surface.as_deref(),
        ),
    };
    dev_timing("check", &mut step);
    let mut errors: Vec<Diagnostic> = diags
        .into_iter()
        .filter(|d| !d.code.is_warning())
        .collect();
    errors.extend(built.runtime_diags.iter().cloned());
    dev_timing("security", &mut step);
    errors
}

fn finish_lowered(
    mut lowered: lir::instr::Module,
    built: &BuiltModule,
    entry: &str,
    mut step: Instant,
) -> Result<lir::instr::Module, Vec<Diagnostic>> {
    // Dev builds must not inline: inlined callees bypass the dispatch table, so swaps would stay invisible.
    let _ = lir::opt::optimize_lir_timed_with_perf_scan(&mut lowered, 0, entry, false);
    dev_timing("opt", &mut step);
    let jobs = std::env::var("RNX_JOBS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .or_else(|| std::thread::available_parallelism().ok().map(|n| n.get()))
        .unwrap_or(1)
        .clamp(1, 8);
    let verrs = lir::verify::verify_parallel(&lowered, jobs);
    if !verrs.is_empty() {
        return Err(verrs);
    }
    dev_timing("verify", &mut step);
    if !built.isolation_diags.is_empty() {
        return Err(built.isolation_diags.clone());
    }
    dev_timing("isolation", &mut step);
    Ok(lowered)
}

fn lower_built(built: &BuiltModule, entry: &str) -> Result<lir::instr::Module, Vec<Diagnostic>> {
    let mut step = Instant::now();
    let lowered = lir::lower::lower(&built.module).map_err(|e| vec![e])?;
    dev_timing("lower", &mut step);
    if std::env::var_os("RNX_DEV_TRACE").is_some() {
        eprintln!("dev: lowered functions {}", lowered.functions.len());
    }
    finish_lowered(lowered, built, entry, step)
}

enum BodyRef<'a> {
    Fn(&'a A::FnBody),
    Block(&'a A::Block),
}

fn patch_expanded(
    expanded: &mut A::Module,
    new: &A::Module,
    changed: &std::collections::BTreeSet<String>,
) -> bool {
    let mut classes: std::collections::BTreeMap<&str, &A::Decl> = std::collections::BTreeMap::new();
    let mut fns: std::collections::BTreeMap<&str, &A::FnDecl> = std::collections::BTreeMap::new();
    for decl in new.decls.iter() {
        match &decl.node {
            A::Decl::Fn(f) => {
                fns.insert(&*f.name, f);
            }
            A::Decl::Class { name, .. } | A::Decl::Struct { name, .. } => {
                classes.insert(&**name, &decl.node);
            }
            _ => {}
        }
    }
    let mut bodies: std::collections::BTreeMap<String, BodyRef<'_>> =
        std::collections::BTreeMap::new();
    for name in changed {
        if let Some((class, member)) = name.rsplit_once('.') {
            let Some(decl) = classes.get(class) else {
                return false;
            };
            let members = match decl {
                A::Decl::Class { extends, with, members, .. } => {
                    if extends.is_some() || !with.is_empty() {
                        return false;
                    }
                    members
                }
                A::Decl::Struct { members, .. } => members,
                _ => return false,
            };
            let found = members.iter().find_map(|m| match (&m.node, member) {
                (A::ClassMember::Method(f), _) if &*f.name == member => Some(BodyRef::Fn(&f.body)),
                (A::ClassMember::Init { body, .. }, "init") => Some(BodyRef::Block(body)),
                (A::ClassMember::Deinit(body), "deinit") => Some(BodyRef::Block(body)),
                (A::ClassMember::OnReload { body, .. }, "onReload") => Some(BodyRef::Block(body)),
                _ => None,
            });
            let Some(body) = found else {
                return false;
            };
            bodies.insert(name.clone(), body);
        } else {
            let Some(f) = fns.get(&**name) else {
                return false;
            };
            bodies.insert(name.clone(), BodyRef::Fn(&f.body));
        }
    }
    let mut patched = 0usize;
    for decl in std::sync::Arc::make_mut(&mut expanded.decls).iter_mut() {
        let eligible = match &decl.node {
            A::Decl::Fn(f) => bodies.contains_key(&*f.name),
            A::Decl::Class { name, .. } | A::Decl::Struct { name, .. } => {
                let prefix = format!("{name}.");
                changed.iter().any(|key| key.starts_with(&prefix))
            }
            _ => false,
        };
        if !eligible {
            continue;
        }
        let decl = std::sync::Arc::make_mut(decl);
        match &mut decl.node {
            A::Decl::Fn(f) => {
                if let Some(BodyRef::Fn(body)) = bodies.remove(&*f.name) {
                    f.body = body.clone();
                    patched += 1;
                }
            }
            A::Decl::Class { name, members, .. } | A::Decl::Struct { name, members, .. } => {
                let prefix = format!("{name}.");
                if !changed.iter().any(|key| key.starts_with(&prefix)) {
                    continue;
                }
                for member in members {
                    match &mut member.node {
                        A::ClassMember::Method(f) => {
                            let key = format!("{name}.{}", f.name);
                            if let Some(BodyRef::Fn(body)) = bodies.remove(&key) {
                                f.body = body.clone();
                                patched += 1;
                            }
                        }
                        A::ClassMember::Init { body, .. } => {
                            let key = format!("{name}.init");
                            if let Some(BodyRef::Block(next)) = bodies.remove(&key) {
                                *body = next.clone();
                                patched += 1;
                            }
                        }
                        A::ClassMember::Deinit(body) => {
                            let key = format!("{name}.deinit");
                            if let Some(BodyRef::Block(next)) = bodies.remove(&key) {
                                *body = next.clone();
                                patched += 1;
                            }
                        }
                        A::ClassMember::OnReload { body, .. } => {
                            let key = format!("{name}.onReload");
                            if let Some(BodyRef::Block(next)) = bodies.remove(&key) {
                                *body = next.clone();
                                patched += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    patched == changed.len()
}


fn lower_expanded_plain(
    expanded: &A::Module,
    built: &BuiltModule,
    entry: &str,
) -> Result<lir::instr::Module, Vec<Diagnostic>> {
    let mut step = Instant::now();
    let lowered = lir::lower::lower_expanded(expanded).map_err(|e| vec![e])?;
    dev_timing("lower", &mut step);
    finish_lowered(lowered, built, entry, step)
}

fn lower_expanded_owned(
    expanded: &A::Module,
    built: &BuiltModule,
    entry: &str,
    prev: lir::instr::Module,
    changed: &std::collections::BTreeSet<String>,
) -> Result<lir::instr::Module, Vec<Diagnostic>> {
    let mut step = Instant::now();
    let lowered = lir::lower::lower_expanded_incremental(expanded, prev, changed)
        .map_err(|e| vec![e])?;
    dev_timing("lower", &mut step);
    finish_lowered(lowered, built, entry, step)
}

pub fn build_program(
    path: &Path,
    entry: &str,
) -> Result<(A::Module, lir::instr::Module, Vec<PathBuf>), crate::report::CompileFailure> {
    let built = build_module(path, false)?;
    let errors = check_built(&built, path, None, None);
    if !errors.is_empty() {
        return Err(crate::report::CompileFailure::new(errors, Some(built.snapshot.clone())));
    }
    let lowered = lower_built(&built, entry).map_err(|errs| {
        crate::report::CompileFailure::new(errs, Some(built.snapshot.clone()))
    })?;
    Ok((built.module, lowered, built.files))
}

fn build_program_cached(
    path: &Path,
    entry: &str,
    taint: &mut TaintCache,
    scope: &mut ScopeCache,
) -> Result<(A::Module, lir::instr::Module, Vec<PathBuf>, A::Module), crate::report::CompileFailure> {
    let built = build_module(path, false)?;
    let errors = check_built(&built, path, Some((taint, None)), Some((scope, None)));
    if !errors.is_empty() {
        return Err(crate::report::CompileFailure::new(errors, Some(built.snapshot.clone())));
    }
    let expanded = lir::lower::expand(&built.module).map_err(|e| {
        crate::report::CompileFailure::new(vec![e], Some(built.snapshot.clone()))
    })?;
    let lowered = lower_expanded_plain(&expanded, &built, entry).map_err(|errs| {
        crate::report::CompileFailure::new(errs, Some(built.snapshot.clone()))
    })?;
    Ok((built.module, lowered, built.files, expanded))
}

type FileStamp = (PathBuf, Option<(u128, u64, u64)>);

fn is_virtual_std_path(path: &Path) -> bool {
    path.components()
        .next()
        .is_some_and(|c| c.as_os_str() == "@std")
}

fn content_hash(path: &Path) -> Option<u64> {
    let bytes = std::fs::read(path).ok()?;
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3u64);
    }
    Some(hash)
}

fn snapshot_stat(files: &[PathBuf]) -> Vec<(PathBuf, Option<(u128, u64)>)> {
    let mut out: Vec<(PathBuf, Option<(u128, u64)>)> = files
        .iter()
        .filter(|path| !is_virtual_std_path(path))
        .map(|path| {
            let stamp = std::fs::metadata(path).ok().and_then(|meta| {
                let ticks = meta
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos();
                Some((ticks, meta.len()))
            });
            (path.clone(), stamp)
        })
        .collect();
    out.sort();
    out
}

fn snapshot(files: &[PathBuf]) -> Vec<FileStamp> {
    let mut out: Vec<FileStamp> = files
        .iter()
        .filter(|path| !is_virtual_std_path(path))
        .map(|path| {
            let stamp = std::fs::metadata(path).ok().and_then(|meta| {
                let ticks = meta
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos();
                Some((ticks, meta.len(), content_hash(path)?))
            });
            (path.clone(), stamp)
        })
        .collect();
    out.sort();
    out
}

fn settle_watcher(
    watcher: &mut Watcher,
    stamps: &[FileStamp],
    changed_paths: &mut std::collections::BTreeSet<PathBuf>,
) {
    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        let more = watcher.poll_set(Duration::from_millis(15));
        if more.is_empty() {
            break;
        }
        let mut added = false;
        for path in &more {
            let base_hash = stamps
                .iter()
                .find(|(p, _)| p == path)
                .and_then(|(_, s)| *s)
                .map(|(_, _, h)| h);
            if base_hash != content_hash(path) && changed_paths.insert(path.clone()) {
                added = true;
            }
        }
        if !added || Instant::now() >= deadline {
            break;
        }
    }
}

fn compile_loop(
    entry_file: PathBuf,
    entry: String,
    mut files: Vec<PathBuf>,
    mut last: std::sync::Arc<A::Module>,
    mut expanded: A::Module,
    mut last_lir: Option<std::sync::Arc<lir::instr::Module>>,
    mut taint: TaintCache,
    mut scope: ScopeCache,
    mut stamps: Vec<FileStamp>,
    updates: mpsc::Sender<DevUpdate>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let mut watcher = match Watcher::new(&files) {
        Ok(watcher) => watcher,
        Err(err) => {
            eprintln!("dev: {err}");
            return;
        }
    };
    let mut last_stat = Instant::now() - Duration::from_millis(250);
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        // Notify is the fast path. The stat check catches saves that arrive
        // while a build is running, or that an editor performs as an atomic
        // rename the watcher does not report as a relevant path.
        let events = watcher.poll_set(Duration::from_millis(50));
        let do_stat = !events.is_empty() || last_stat.elapsed() >= Duration::from_millis(250);
        let stat_stamps = if do_stat {
            last_stat = Instant::now();
            snapshot_stat(&files)
        } else {
            Vec::new()
        };
        let mut candidate_paths: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
        {
            let baseline: std::collections::BTreeMap<&Path, &Option<(u128, u64, u64)>> =
                stamps.iter().map(|(p, s)| (p.as_path(), s)).collect();
            let stat_map: std::collections::BTreeMap<&Path, &Option<(u128, u64)>> =
                stat_stamps.iter().map(|(p, s)| (p.as_path(), s)).collect();
            for path in &events {
                let unchanged = match (baseline.get(path.as_path()), stat_map.get(path.as_path())) {
                    (Some(Some((t, l, _))), Some(Some((ct, cl)))) => t == ct && l == cl,
                    (Some(None), Some(None)) => true,
                    _ => false,
                };
                if !unchanged {
                    candidate_paths.insert(path.clone());
                }
            }
            for (path, stamp) in &stat_stamps {
                let unchanged = match (baseline.get(path.as_path()), stamp) {
                    (Some(Some((t, l, _))), Some((ct, cl))) => t == ct && l == cl,
                    (Some(None), None) => true,
                    _ => false,
                };
                if !unchanged {
                    candidate_paths.insert(path.clone());
                }
            }
            if do_stat {
                let current: std::collections::BTreeSet<&Path> =
                    stat_stamps.iter().map(|(p, _)| p.as_path()).collect();
                for path in baseline.keys() {
                    if !current.contains(path) {
                        candidate_paths.insert((*path).to_path_buf());
                    }
                }
            }
        }
        if candidate_paths.is_empty() {
            continue;
        }
        let mut changed_paths: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
        for path in &candidate_paths {
            let base_hash = stamps
                .iter()
                .find(|(p, _)| p == path)
                .and_then(|(_, s)| *s)
                .map(|(_, _, h)| h);
            if base_hash != content_hash(path) {
                changed_paths.insert(path.clone());
            }
        }
        if changed_paths.is_empty() {
            let stat_map: std::collections::BTreeMap<&Path, &Option<(u128, u64)>> =
                stat_stamps.iter().map(|(p, s)| (p.as_path(), s)).collect();
            for (path, stamp) in stamps.iter_mut() {
                if candidate_paths.contains(path) {
                    let cur_stat: Option<(u128, u64)> = match stat_map.get(path.as_path()) {
                        Some(Some(v)) => Some(*v),
                        _ => None,
                    };
                    if let (Some((ticks, len)), Some(old)) = (cur_stat, *stamp) {
                        *stamp = Some((ticks, len, old.2));
                    }
                }
            }
            continue;
        }
        let detected = Instant::now();
        if std::env::var_os("RNX_DEV_TRACE").is_some() {
            eprintln!("dev: change detected");
        }
        settle_watcher(&mut watcher, &stamps, &mut changed_paths);
        let started = Instant::now();
        if std::env::var_os("RNX_DEV_TRACE").is_some() {
            eprintln!("dev: build start");
        }
        let module = match build_module(&entry_file, true) {
            Ok(module) => module,
            Err(errs) => {
                let theme = diagnostics::theme::AuraTheme::active();
                eprint!(
                    "{}",
                    crate::report::render_compile_failure(&theme, &entry_file, &errs)
                );
                let _ = updates.send(DevUpdate::Broken { count: errs.diags.len() });
                stamps = snapshot(&files);
                continue;
            }
        };
        let decl_files = &module.decl_files;
        let changed_paths = (!changed_paths.is_empty()).then_some(&changed_paths);
        let delta_started = Instant::now();
        let delta = delta::classify(&last, &module.module, Some(&decl_files), changed_paths);
        if std::env::var_os("RNX_DEV_TRACE").is_some() {
            eprintln!("dev: delta {} ms", delta_started.elapsed().as_millis());
        }
        let changed: Option<std::collections::BTreeSet<String>> = match &delta {
            Delta::Pure { swapped } => Some(swapped.iter().cloned().collect()),
            Delta::Structural { .. } => {
                // Scope and taint diags depend on cross-declaration resolution,
                // so a structural edit must drop both caches. Broken builds keep
                // them: entries are fingerprint-keyed, so recovery reuses the
                // unchanged declarations instead of re-walking the module.
                taint.clear();
                scope.clear();
                None
            }
        };
        let errors = check_built(
            &module,
            &entry_file,
            Some((&mut taint, changed.as_ref())),
            Some((&mut scope, changed.as_ref())),
        );
        if !errors.is_empty() {
            let theme = diagnostics::theme::AuraTheme::active();
            eprint!(
                "{}",
                crate::report::render_compile_failure(
                    &theme,
                    &entry_file,
                    &crate::report::CompileFailure::new(errors.clone(), Some(module.snapshot.clone())),
                )
            );
            let _ = updates.send(DevUpdate::Broken { count: errors.len() });
            stamps = snapshot(&files);
            continue;
        }
        let patch_started = Instant::now();
        let mut owned = None;
        let mut patched = false;
        if let (Delta::Pure { .. }, Some(changed)) = (&delta, &changed)
            && patch_expanded(&mut expanded, &module.module, changed)
        {
            patched = true;
            if let Some(prev) = last_lir.take() {
                if let Ok(prev) = std::sync::Arc::try_unwrap(prev) {
                    owned = Some(prev);
                }
            }
        }
        if std::env::var_os("RNX_DEV_TRACE").is_some() {
            eprintln!("dev: patch {} ms", patch_started.elapsed().as_millis());
        }
        let lowered = if patched {
            match (owned, &changed) {
                (Some(prev), Some(changed)) => {
                    lower_expanded_owned(&expanded, &module, &entry, prev, changed)
                }
                _ => lower_expanded_plain(&expanded, &module, &entry),
            }
        } else {
            match lir::lower::expand(&module.module) {
                Ok(next) => {
                    let result = lower_expanded_plain(&next, &module, &entry);
                    expanded = next;
                    result
                }
                Err(e) => Err(vec![e]),
            }
        };
        let lowered = match lowered {
            Ok(lowered) => lowered,
            Err(errs) => {
                let theme = diagnostics::theme::AuraTheme::active();
                eprint!(
                    "{}",
                    crate::report::render_compile_failure(
                        &theme,
                        &entry_file,
                        &crate::report::CompileFailure::new(errs.clone(), Some(module.snapshot.clone())),
                    )
                );
                let _ = updates.send(DevUpdate::Broken { count: errs.len() });
                last_lir = None;
                if let Ok(valid) = lir::lower::expand(&last) {
                    expanded = valid;
                }
                stamps = snapshot(&files);
                continue;
            }
        };
        let elapsed_ms = started.elapsed().as_millis();
        let lowered = std::sync::Arc::new(lowered);
        let shared = std::sync::Arc::new(module.module);
        match delta {
            Delta::Pure { swapped } => {
                let _ = updates.send(DevUpdate::Swap {
                    module: shared.clone(),
                    lowered: lowered.clone(),
                    names: swapped,
                    elapsed_ms,
                    detected,
                });
            }
            Delta::Structural { name: reason } => {
                let _ = updates.send(DevUpdate::Restart {
                    reason,
                    module: shared.clone(),
                    lowered: lowered.clone(),
                });
                runtime::native::dev::request_restart();
            }
        }
        last_lir = Some(lowered);
        last = shared;
        files = module.files;
        stamps = snapshot(&files);
        let _ = watcher.set_files(&files);
        crate::trim_process_heap();
    }
}

struct DevBridgeBuild {
    root: PathBuf,
    key: String,
    inputs: frontend::rustdep::bridge::BridgeInputs,
    toolchain: frontend::rustdep::toolchain::ToolchainInfo,
}

fn dev_bridge_build(entry_file: &Path) -> Result<Option<DevBridgeBuild>, Diagnostic> {
    use frontend::config::resolve::SettingSource;
    use frontend::rustdep::bridge::{bridge_cache_key, BridgeInputs, BridgeProfile, LtoMode};
    use frontend::rustdep::graph::{requests_from_config, requests_from_configs};
    let anchor = entry_file.parent().unwrap_or_else(|| Path::new("."));
    let Some(root) = frontend::project::find_workspace_root(anchor) else {
        return Ok(None);
    };
    let manifest = frontend::project::load_manifest(&root).ok().flatten();
    let mut configs: Vec<(PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> = match &manifest {
        Some(m) => match &m.workspace {
            Some(ws) => frontend::project::resolve_workspace_members(&root, ws)
                .ok()
                .map(|members| members.values().map(|(dir, cfg)| (dir.clone(), cfg.clone())).collect())
                .unwrap_or_default(),
            None => m.project.clone().into_iter().map(|cfg| (root.clone(), cfg)).collect(),
        },
        None => Vec::new(),
    };
    configs.extend(crate::imported_rust_configs(&[entry_file.to_path_buf()], 1).iter().map(|(dir, cfg)| (dir.clone(), std::sync::Arc::new(cfg.clone()))));
    if !configs.iter().any(|(dir, cfg)| !requests_from_config(cfg, dir).is_empty()) {
        return Ok(None);
    }
    let toolchain = crate::detect_toolchain_cached()
        .map_err(|e| Diagnostic::new(diagnostics::Code::E108, e))?;
    let entries: Vec<(&Path, &frontend::project::ProjectConfig)> =
        configs.iter().map(|(dir, cfg)| (dir.as_path(), &**cfg)).collect();
    let inputs = BridgeInputs {
        requests: requests_from_configs(&entries),
        rustc_version: toolchain.rustc.clone(),
        llvm_version: toolchain.llvm.clone(),
        host: toolchain.host.clone(),
        profile: BridgeProfile::Dev,
        lto: if frontend::config::resolve::current().source("lto") == SettingSource::BuiltIn {
            LtoMode::Off
        } else {
            frontend::config::resolve::current().lto()
        },
        // JIT compiles every wrapper body in the module graph, so the dev
        // bridge exports the full wrapper surface, like `rnx build --debug`.
        used_symbols: Vec::new(),
        native_trace: false,
        jobs: crate::resolve_jobs(None),
    };
    let key = bridge_cache_key(&inputs);
    Ok(Some(DevBridgeBuild { root, key, inputs, toolchain }))
}

fn ensure_dev_bridge(entry_file: &Path) -> Result<(), Diagnostic> {
    let Some(build) = dev_bridge_build(entry_file)? else {
        return Ok(());
    };
    let staged = frontend::rustdep::bridge::bridge_dir(&build.root, &build.key)
        .join(format!("lib{}.so", frontend::rustdep::artifact::NATIVE_LIB_NAME));
    if staged.is_file() {
        return Ok(());
    }
    frontend::rustdep::artifact::build_bridge(&build.root, &build.key, &build.inputs, &build.toolchain)?;
    Ok(())
}

impl DevRunner {
    pub fn new(
        entry_file: &Path,
        entry: &str,
        no_rerun: bool,
        prefer: frontend::native::NativePrefer,
    ) -> Result<Self, crate::report::CompileFailure> {
        // The app loop blocks on host events when idle. A dev session needs
        // a bounded wait so the frame-boundary safepoint runs.
        unsafe {
            std::env::set_var("RNX_DEV", "1");
        }
        let mut taint = TaintCache::new();
        let mut scope = ScopeCache::new();
        let (module, lowered, files, expanded) =
            build_program_cached(entry_file, entry, &mut taint, &mut scope)?;
        ensure_dev_bridge(entry_file).map_err(|e| crate::report::CompileFailure::new(vec![e], None))?;
        let native_libs = lir::instr::native_libs(&lowered);
        crate::set_native_search_paths(
            &entry_file.to_string_lossy(),
            prefer,
            &native_libs,
        )
        .map_err(|e| crate::report::CompileFailure::new(vec![e], None))?;
        let jit = Jit::compile_hot_reserve(&lowered, DEV_SPARE_SLOTS).map_err(|e| crate::report::CompileFailure::new(vec![e], None))?;
        let (tx, rx) = mpsc::channel();
        let module = std::sync::Arc::new(module);
        let state = std::sync::Arc::new(std::sync::Mutex::new(DevState {
            jit,
            module: module.clone(),
            entry_file: entry_file.to_path_buf(),
            entry: entry.to_string(),
            entry_done: false,
            updates: rx,
            pending_restart: None,
            pending_events: VecDeque::new(),
        }));
        runtime::native::dev::clear_restart();
        runtime::native::dev::install(dev_install_callback);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entry_running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let applier = {
            let state = state.clone();
            let stop = stop.clone();
            let entry_running = entry_running.clone();
            std::thread::spawn(move || dev_applier_loop(state, stop, entry_running))
        };
        let compiler = {
            let entry_file = entry_file.to_path_buf();
            let entry = entry.to_string();
            let stop = stop.clone();
            let last_lir = Some(std::sync::Arc::new(lowered));
            let stamps = snapshot(&files);
            std::thread::spawn(move || {
                compile_loop(entry_file, entry, files, module, expanded, last_lir, taint, scope, stamps, tx, stop)
            })
        };
        Ok(DevRunner {
            entry_file: entry_file.to_path_buf(),
            entry: entry.to_string(),
            no_rerun,
            state,
            stop,
            entry_running,
            compiler: Some(compiler),
            applier: Some(applier),
        })
    }

    pub fn call(&mut self, name: &str, args: &[i64]) -> Result<i64, Diagnostic> {
        ACTIVE.with(|slot| *slot.borrow_mut() = Some(self.state.clone()));
        runtime::native::dev::install(dev_install_callback);
        let (addr, epoch) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.jit.entry_addr(name, args.len())?
        };
        let result = unsafe { Jit::invoke(addr, epoch, args) };
        Ok(result)
    }

    pub fn run_entry(&mut self) -> Result<i64, Diagnostic> {
        ACTIVE.with(|slot| *slot.borrow_mut() = Some(self.state.clone()));
        runtime::native::dev::install(dev_install_callback);
        let (addr, epoch) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.jit.entry_addr(&state.entry, 0)?
        };
        // The Jit borrow is dropped before the call so the app loop can
        // install updates through the dev callback while this is running.
        self.entry_running.store(true, std::sync::atomic::Ordering::Release);
        let result = unsafe { Jit::invoke(addr, epoch, &[]) };
        self.entry_running.store(false, std::sync::atomic::Ordering::Release);
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry_done = true;
        Ok(result)
    }

    pub fn poll(&mut self, timeout: Duration) -> Option<DevEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !self.entry_running.load(std::sync::atomic::Ordering::Acquire)
                && let Some(restart) = state.pending_restart.take()
            {
                drop(state);
                return Some(self.restart(restart.reason, restart.module, restart.lowered));
            }
            if let Some(event) = state.pending_events.pop_front() {
                drop(state);
                return Some(event);
            }
            match state.updates.try_recv() {
                Ok(DevUpdate::Swap { module, lowered, names, elapsed_ms, detected }) => {
                    let result = state.apply_swap(&module, &lowered, &names);
                    drop(state);
                    return Some(match result {
                        Ok((names, install_ms)) => {
                            if std::env::var_os("RNX_DEV_TRACE").is_some() {
                                eprintln!(
                                    "dev: detect to apply {} ms",
                                    detected.elapsed().as_millis()
                                );
                            }
                            DevEvent::Swapped {
                                names,
                                elapsed_ms: elapsed_ms + install_ms,
                            }
                        }
                        Err(e) => {
                            let reason = format!("swap failed: {e:?}");
                            let theme = diagnostics::theme::AuraTheme::active();
                            eprint!(
                                "{}",
                                crate::report::render_compile_failure(&theme, &self.entry_file, &crate::report::CompileFailure::new(vec![e], None))
                            );
                            self.restart(reason, module, lowered)
                        }
                    });
                }
                Ok(DevUpdate::Restart { reason, module, lowered }) => {
                    drop(state);
                    return Some(self.restart(reason, module, lowered));
                }
                Ok(DevUpdate::Broken { count }) => {
                    drop(state);
                    return Some(DevEvent::Broken { count });
                }
                Err(mpsc::TryRecvError::Empty) => {
                    drop(state);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    drop(state);
                    return None;
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn restart(&mut self, reason: String, module: std::sync::Arc<A::Module>, lowered: std::sync::Arc<lir::instr::Module>) -> DevEvent {
        match Jit::compile_hot_reserve(&lowered, DEV_SPARE_SLOTS) {
            Ok(jit) => {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.jit = jit;
                state.module = module;
                state.entry_done = false;
                state.pending_restart = None;
                drop(state);
                crate::trim_process_heap();
                runtime::native::dev::clear_restart();
                DevEvent::Restarted { reason }
            }
            Err(e) => {
                let theme = diagnostics::theme::AuraTheme::active();
                eprint!(
                    "{}",
                    crate::report::render_compile_failure(&theme, &self.entry_file, &crate::report::CompileFailure::new(vec![e], None))
                );
                DevEvent::Broken { count: 1 }
            }
        }
    }

    pub fn rebuild(&mut self) -> (DevEvent, crate::report::CompileFailure) {
        match build_program(&self.entry_file, &self.entry) {
            Err(errs) => {
                let count = errs.diags.len();
                (DevEvent::Broken { count }, errs)
            }
            Ok((module, lowered, _files)) => {
                let delta = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    delta::classify(&state.module, &module, None, None)
                };
                match delta {
                    Delta::Pure { swapped } => {
                        let started = Instant::now();
                        let mut done = Vec::new();
                        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = state.jit.intern_statics_for_reload(&lowered) {
                            drop(state);
                            eprintln!("dev: swap statics failed ({e:?}); restarting");
                            return (
                                self.restart(
                                    "swap statics failed".to_string(),
                                    std::sync::Arc::new(module),
                                    std::sync::Arc::new(lowered),
                                ),
                                crate::report::CompileFailure::new(Vec::new(), None),
                            );
                        }
                        for name in &swapped {
                            let Some(slot) = state.jit.slot_of(name) else {
                                continue;
                            };
                            match state.jit.hot_swap_function_preinterned(slot, &lowered) {
                                Ok(()) => done.push(name.clone()),
                                Err(e) => {
                                    drop(state);
                                    eprintln!("dev: swap of `{name}` failed ({e:?}); restarting");
                                    return (
                                        self.restart(
                                            format!("swap of `{name}` failed"),
                                            std::sync::Arc::new(module),
                                            std::sync::Arc::new(lowered),
                                        ),
                                        crate::report::CompileFailure::new(Vec::new(), None),
                                    );
                                }
                            }
                        }
                        state.module = std::sync::Arc::new(module);
                        let elapsed_ms = started.elapsed().as_millis();
                        (DevEvent::Swapped { names: done, elapsed_ms }, crate::report::CompileFailure::new(Vec::new(), None))
                    }
                    Delta::Structural { name: reason } => (
                        self.restart(reason, std::sync::Arc::new(module), std::sync::Arc::new(lowered)),
                        crate::report::CompileFailure::new(Vec::new(), None),
                    ),
                }
            }
        }
    }

    pub fn should_rerun(&self) -> bool {
        let done = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry_done;
        done && !self.no_rerun
    }

    pub fn entry_name(&self) -> &str {
        &self.entry
    }

    pub fn entry_file(&self) -> &Path {
        &self.entry_file
    }
}

impl Drop for DevRunner {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        runtime::native::dev::uninstall();
        ACTIVE.with(|slot| *slot.borrow_mut() = None);
        if let Some(applier) = self.applier.take() {
            let _ = applier.join();
        }
        if let Some(compiler) = self.compiler.take() {
            let _ = compiler.join();
        }
    }
}

fn rerun(runner: &mut DevRunner) {
    let entry = runner.entry_name().to_string();
    let theme = diagnostics::theme::AuraTheme::active();
    match runner.run_entry() {
        Ok(v) => eprintln!(
            "{}() returned {}.",
            theme.paint(diagnostics::theme::AuraColor::Cyan, &entry),
            theme.paint(
                diagnostics::theme::AuraColor::Orange,
                &v.to_string()
            )
        ),
        Err(e) => eprintln!(
            "{} {e:?}",
            theme.paint(diagnostics::theme::AuraColor::Red, "Entry failed:")
        ),
    }
}

pub fn run_watch_loop(mut runner: DevRunner, commands: Option<mpsc::Receiver<DevCommand>>) {
    let theme = diagnostics::theme::AuraTheme::active();
    eprintln!(
        "{} {} for changes. {}",
        theme.paint(diagnostics::theme::AuraColor::Purple, "Watching"),
        theme.paint(
            diagnostics::theme::AuraColor::Cyan,
            &runner.entry_file().display().to_string()
        ),
        theme.paint(
            diagnostics::theme::AuraColor::Muted,
            "Press Ctrl-C to stop."
        )
    );
    rerun(&mut runner);
    loop {
        if let Some(rx) = commands.as_ref() {
            match rx.try_recv() {
                Ok(DevCommand::Rebuild { file, reply }) => {
                    if let Some(path) = file.as_ref() {
                        if !path.exists() {
                            let _ = reply.send(HotReport {
                                status: "error".to_string(),
                                swapped_functions: Vec::new(),
                                compile_time_ms: 0,
                                diagnostics: vec![format!("file `{}` does not exist", path.display())],
                            });
                            continue;
                        }
                    }
                    let started = Instant::now();
                    let entry_file = runner.entry_file().to_path_buf();
                    let (event, diags) = runner.rebuild();
                    let elapsed_ms = started.elapsed().as_millis();
                    if let DevEvent::Broken { .. } = event {
                        let theme = diagnostics::theme::AuraTheme::active();
                        eprint!(
                            "{}",
                            crate::report::render_compile_failure(&theme, &entry_file, &diags)
                        );
                    } else if runner.should_rerun() {
                        rerun(&mut runner);
                    }
                    let _ = reply.send(hot_report(&event, &diags.diags, &entry_file, elapsed_ms));
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        match runner.poll(Duration::from_millis(20)) {
            None => {}
            Some(DevEvent::Swapped { names, elapsed_ms }) => {
                eprintln!(
                    "{} {} in {} ms.",
                    theme.paint(diagnostics::theme::AuraColor::Purple, "Hot swapped"),
                    theme.paint(
                        diagnostics::theme::AuraColor::Cyan,
                        &names.join(", ")
                    ),
                    theme.paint(
                        diagnostics::theme::AuraColor::Orange,
                        &elapsed_ms.to_string()
                    )
                );
                if runner.should_rerun() {
                    rerun(&mut runner);
                }
            }
            Some(DevEvent::Restarted { reason }) => {
                eprintln!(
                    "{} after a structural change in {}.",
                    theme.paint(diagnostics::theme::AuraColor::Purple, "Rebuilt"),
                    theme.paint(diagnostics::theme::AuraColor::Cyan, &reason)
                );
                rerun(&mut runner);
            }
            Some(DevEvent::Broken { .. }) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn virtual_std_paths_are_excluded_from_stat_snapshots() {
        assert!(is_virtual_std_path(Path::new("@std/webserver")));
        assert!(is_virtual_std_path(Path::new("@std/app/host/a11y")));
        assert!(!is_virtual_std_path(Path::new("src/main.rnx")));
        assert!(!is_virtual_std_path(Path::new("/home/user/proj/src/main.rnx")));
        let files = vec![
            PathBuf::from("@std/web"),
            PathBuf::from("src/main.rnx"),
        ];
        let stats = snapshot_stat(&files);
        assert_eq!(stats.len(), 1, "{stats:?}");
        assert_eq!(stats[0].0, PathBuf::from("src/main.rnx"));
        let stamps = snapshot(&files);
        assert_eq!(stamps.len(), 1, "{stamps:?}");
    }

    #[test]
    fn hot_report_maps_all_events() {
        let file = Path::new("main.rnx");
        let swapped = hot_report(
            &DevEvent::Swapped { names: vec!["f".to_string()], elapsed_ms: 3 },
            &[],
            file,
            3,
        );
        assert_eq!(swapped.status, "swapped");
        assert_eq!(swapped.swapped_functions, vec!["f".to_string()]);
        let idle = hot_report(&DevEvent::Swapped { names: vec![], elapsed_ms: 1 }, &[], file, 1);
        assert_eq!(idle.status, "no_change");
        let restarted = hot_report(&DevEvent::Restarted { reason: "g".to_string() }, &[], file, 5);
        assert_eq!(restarted.status, "restarted");
        assert!(restarted.diagnostics.join(" ").contains('g'));
        let broken = hot_report(&DevEvent::Broken { count: 2 }, &[], file, 7);
        assert_eq!(broken.status, "error");
    }
}
