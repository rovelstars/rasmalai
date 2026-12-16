use diagnostics::JsonDiagnostic;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct CheckOutcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}
fn package_name(entry: &Path, member: Option<&str>) -> String {
    if let Some(name) = member {
        return name.to_string();
    }
    let mut dir = entry.parent().map(|p| p.to_path_buf());
    while let Some(d) = dir {
        if let Ok(Some(cfg)) = frontend::project::ProjectConfig::load_from_dir(&d) {
            return cfg.name.clone();
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    entry
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| entry.to_string_lossy().into_owned())
}

fn is_manifest_path(path: &Path) -> bool {
    path.file_name().is_some_and(|n| {
        n == frontend::project::MANIFEST_FILE || n == frontend::deplock::LOCK_FILE
    })
}

fn lock_name_line(lock_text: &str, package: &str) -> usize {
    let needle = format!("\"{package}\"");
    for (i, line) in lock_text.lines().enumerate() {
        let t = line.trim();
        if t.starts_with("name:") && t.contains(&needle) {
            return i + 1;
        }
    }
    1
}

fn package_line_in_message(message: &str, lock_text: &str) -> usize {
    let mut rest = message;
    while let Some(start) = rest.find('`') {
        rest = &rest[start + 1..];
        if let Some(end) = rest.find('`') {
            let found = lock_name_line(lock_text, &rest[..end]);
            if found > 1 {
                return found;
            }
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    1
}

struct ManifestReport<'a> {
    items: &'a mut Vec<JsonDiagnostic>,
    stderr: &'a mut String,
    json: bool,
    theme: diagnostics::theme::AuraTheme,
}

impl ManifestReport<'_> {
    fn push(
        &mut self,
        path: &Path,
        src: &str,
        line_0: usize,
        code: &str,
        error: bool,
        message: &str,
    ) -> bool {
        let line = line_0 + 1;
        if self.json {
            self.items.push(JsonDiagnostic {
                file: crate::report::relative_display(path),
                line,
                col: 1,
                code: code.to_string(),
                severity: if error {
                    "error".to_string()
                } else {
                    "warning".to_string()
                },
                message: message.to_string(),
            });
        } else {
            let label = if error { "error" } else { "warning" };
            let text = src
                .lines()
                .nth(line_0)
                .map(|l| {
                    frontend::highlight::highlight_line(&self.theme, l)
                })
                .unwrap_or_default();
            let hook = diagnostics::tree_hook::TreeHook {
                title: format!("{label}[{code}]: {message}"),
                location: Some(format!("{}:{line}:1", crate::report::relative_display(path))),
                context: vec![(line, text)],
                pointer_line: line,
                pointer_col: 0,
                got: None,
                expected: None,
                footer: None,
                footer2: None,
                trace: Vec::new(),
                omitted_frames: 0,
            };
            self.stderr
                .push_str(&diagnostics::tree_hook::render(&self.theme, &hook));
        }
        error
    }
}

fn check_manifest_root(report: &mut ManifestReport, root: &Path) -> bool {
    let mut failed = false;
    let manifest_path = root.join(frontend::project::MANIFEST_FILE);
    if manifest_path.is_file() {
        let manifest_text = std::fs::read_to_string(&manifest_path).unwrap_or_default();
        for issue in frontend::project::validate_manifest_text(&manifest_text, Some(root)) {
            failed |= report.push(
                &manifest_path,
                &manifest_text,
                issue.line,
                issue.code.as_str(),
                issue.error,
                &issue.message,
            );
        }
    }
    let lock_path = root.join(frontend::deplock::LOCK_FILE);
    if let Ok(lock_text) = std::fs::read_to_string(&lock_path) {
        match frontend::deplock::ProjectDepLock::parse(&lock_text) {
            Ok(lock) => {

                if let Ok(Some(config)) = frontend::project::ProjectConfig::load_from_dir(root)
                    && let Err(diag) = frontend::deplock::verify_lock(root, &config, &lock)
                {
                    failed = true;
                    let line = package_line_in_message(&diag.message, &lock_text);
                    report.push(
                        &lock_path,
                        &lock_text,
                        line.saturating_sub(1),
                        diag.code.as_str(),
                        true,
                        &diag.message,
                    );
                }
            }
            Err(msg) => {
                failed = true;
                report.push(&lock_path, &lock_text, 0, "E108", true, &msg);
            }
        }
    }
    failed
}

fn manifest_roots(targets: &[(PathBuf, Option<String>)]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for (entry, _) in targets {
        let root = if is_manifest_path(entry) {
            entry.parent().map(|p| {
                std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
            })
        } else {
            frontend::project::find_project_root(entry)
        };
        if let Some(root) = root
            && !roots.contains(&root)
        {
            roots.push(root);
        }
    }
    roots
}

fn resolve_targets(paths: &[PathBuf], package: Option<&str>) -> Result<Vec<(PathBuf, Option<String>)>, String> {
    if paths.is_empty() {
        return match crate::resolve_scope_target(None, package) {
            Ok(target) => Ok(vec![(PathBuf::from(&target.entry), target.member)]),
            Err(e) => Err(format!("error: {e}")),
        };
    }
    let mut targets = Vec::new();
    for path in paths {
        if path.is_file() {
            targets.push((path.clone(), None));
        } else if path.is_dir() {
            match crate::resolve_scope_target(Some(&path.to_string_lossy()), None) {
                Ok(target) => targets.push((PathBuf::from(&target.entry), target.member)),
                Err(e) => return Err(format!("error: {e}")),
            }
        } else {
            return Err(format!("path not found: {}", path.display()));
        }
    }
    Ok(targets)
}


fn entry_parent(entry: &std::path::Path) -> std::path::PathBuf {
    if entry.is_file() {
        entry.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| std::path::PathBuf::from("."))
    } else {
        entry.to_path_buf()
    }
}

struct CheckGraphData {
    root: PathBuf,
    files: Vec<(PathBuf, Vec<diagnostics::Span>)>,
    decl_files: diagnostics::DeclFiles,
}

struct PassOutcome {
    result: Result<Vec<diagnostics::Diagnostic>, Vec<diagnostics::Diagnostic>>,
    graph: Option<CheckGraphData>,
    raw_module: Option<frontend::ast::Module>,
    expanded_module: Option<frontend::ast::Module>,
    security_graph: Option<frontend::modules::ModuleGraph>,
}

fn same_check_file(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

fn cabi_surface_for_check(entry: &Path) -> Option<PathBuf> {
    let dir = frontend::project::find_project_root(entry)?;
    let cfg = frontend::project::ProjectConfig::load_from_dir(&dir).ok().flatten()?;
    let path = cfg.cabi_path(&dir)?;
    path.is_file().then_some(path)
}

fn split_check_diags(
    diags: Vec<diagnostics::Diagnostic>,
) -> Result<Vec<diagnostics::Diagnostic>, Vec<diagnostics::Diagnostic>> {
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    for d in diags {
        if d.code.is_warning() {
            warnings.push(d);
        } else {
            errors.push(d);
        }
    }
    let sort_diags = |items: &mut Vec<diagnostics::Diagnostic>| {
        items.sort_by(|a, b| {
            a.code
                .as_str()
                .cmp(b.code.as_str())
                .then_with(|| a.message.cmp(&b.message))
        });
    };
    sort_diags(&mut warnings);
    sort_diags(&mut errors);
    if errors.is_empty() {
        Ok(warnings)
    } else {
        Err(errors)
    }
}

fn clone_module_graph(
    graph: &frontend::modules::ModuleGraph,
) -> frontend::modules::ModuleGraph {
    frontend::modules::ModuleGraph {
        root: graph.root.clone(),
        files: graph
            .files
            .iter()
            .map(|f| frontend::modules::ModuleFile {
                path: f.path.clone(),
                key: f.key.clone(),
                kind: f.kind,
                module: std::sync::Arc::clone(&f.module),
            })
            .collect(),
    }
}

fn run_check_pass(
    entry: &Path,
    dump: Option<PathBuf>,
    want_boundary: bool,
    jobs: usize,
) -> PassOutcome {
    let cabi = cabi_surface_for_check(entry);
    let graph_result = match cabi.as_deref() {
        Some(surface) => frontend::modules::ModuleGraph::build_collecting_extra_parallel(
            entry,
            &[surface.to_path_buf()],
            jobs,
        ),
        None => frontend::modules::ModuleGraph::build_collecting_parallel(entry, jobs),
    };
    let graph = match graph_result {
        Ok(g) => g,
        Err(errs) => {
            return PassOutcome {
                result: Err(errs),
                graph: None,
                raw_module: None,
                expanded_module: None,
                security_graph: None,
            };
        }
    };
    let files = frontend::modules::merged_decl_files(&graph);
    let mut surface_diags: Vec<diagnostics::Diagnostic> = Vec::new();
    let mut surface_misuse = false;
    if let Some(surface) = cabi.as_deref() {
        for f in &graph.files {
            if !same_check_file(&f.path, surface) {
                continue;
            }
            for decl in f.module.decls.iter() {
                let message = match &decl.node {
                    frontend::ast::Decl::ExportFrom(_) => {
                        Some("an `export { ... } from` re-export writes no C symbol")
                    }
                    frontend::ast::Decl::ExportList(_) => {
                        Some("an `export { ... }` list writes no C symbol")
                    }
                    frontend::ast::Decl::ExportDefault(_) => {
                        Some("an `export default` writes no C symbol")
                    }
                    _ => None,
                };
                if let Some(message) = message {
                    surface_misuse = true;
                    surface_diags.push(
                        diagnostics::Diagnostic::new(diagnostics::Code::E108, message)
                            .with_span(decl.span)
                            .with_file(f.path.clone())
                            .with_hint(
                                "declare a wrapper with a C-representable signature in the cabi file; the surface is declarations, not re-exports",
                            ),
                    );
                }
            }
        }
    }
    let runtime_diags = frontend::security::verify_runtime_imports(&graph);
    let isolation_diags = graph.isolation_errors();
    let graph_data = CheckGraphData {
        root: graph.root.clone(),
        files: graph
            .files
            .iter()
            .map(|f| {
                let mut spans = Vec::new();
                for decl in f.module.decls.iter() {
                    spans.push(decl.span);
                    match &decl.node {
                        frontend::ast::Decl::Import(d) => spans.push(d.source_span),
                        frontend::ast::Decl::ExportFrom(d) => spans.push(d.source_span),
                        _ => {}
                    }
                }
                (f.path.clone(), spans)
            })
            .collect(),
        decl_files: files.clone(),
    };
    let security_graph = if cabi.is_some() {
        None
    } else {
        Some(clone_module_graph(&graph))
    };
    let module = match graph.resolve_owned() {
        Ok(m) => m,
        Err(e) => {
            return PassOutcome {
                result: Err(vec![e]),
                graph: Some(graph_data),
                raw_module: None,
                expanded_module: None,
                security_graph,
            };
        }
    };
    let raw_module = want_boundary.then(|| module.clone());
    let base = entry
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let mut opts = frontend::macros::MacroOptions::new(base);
    opts.dump_dir = dump;
    let mut module = module;
    let mut diags = module.warnings.to_vec();
    diags.extend(frontend::macros::expand_syntax(&mut module, &mut opts));
    if diags.iter().any(|d| !d.code.is_warning()) {
        return PassOutcome {
            result: split_check_diags(diags),
            graph: Some(graph_data),
            raw_module,
            expanded_module: None,
            security_graph,
        };
    }
    diags.extend(frontend::macros::expand_comptime(&mut module, &mut opts, None));
    diags.extend(surface_diags);
    diags.extend(frontend::desugar::desugar_with_files(&mut module, &files));
    diags.extend(frontend::semantic::check_with_files_surface_misuse(
        &module,
        &files,
        cabi.as_deref(),
        surface_misuse,
    ));
    diags.extend(runtime_diags);
    if diags.iter().all(|d| d.code.is_warning()) {
        diags.extend(isolation_diags);
    }
    PassOutcome {
        result: split_check_diags(diags),
        graph: Some(graph_data),
        raw_module,
        expanded_module: Some(module),
        security_graph,
    }
}

pub fn run_check(
    paths: &[PathBuf],
    package: Option<&str>,
    json: bool,
    expand_macros: bool,
    quiet: bool,
) -> CheckOutcome {
    let mut stdout = String::new();
    let mut stderr = String::new();
    let fail = |stderr: String| CheckOutcome {
        code: 1,
        stdout: String::new(),
        stderr,
    };
    let targets = match resolve_targets(paths, package) {
        Ok(targets) => targets,
        Err(message) => return fail(format!("{message}\n")),
    };
    let mut items: Vec<JsonDiagnostic> = Vec::new();
    let mut failed = false;
    let mut pending_ok: Vec<String> = Vec::new();
    let mut verified: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();
    let theme = diagnostics::theme::AuraTheme::active();
    let jobs = crate::resolve_jobs(None);
    for (entry, member) in &targets {
        if is_manifest_path(entry) {
            continue;
        }
        if entry.is_file()
            && !entry.extension().is_some_and(|ext| ext == "rnx")
        {
            stderr.push_str(&format!(
                "{}: not a checkable file (expected `.rnx`, `Project.config`, or `Project.deplock`)\n",
                crate::report::relative_display(entry)
            ));
            failed = true;
            continue;
        }
        let name = package_name(entry, member.as_deref());
        let want_boundary = !json && !quiet;
        let checked = run_check_pass(
            entry,
            expand_macros.then(|| entry_parent(entry).join(".rnx-cache").join("expansions")),
            want_boundary,
            jobs,
        );
        let PassOutcome {
            result,
            graph,
            raw_module,
            expanded_module,
            security_graph,
        } = checked;
        let (diags, is_err) = match result {
            Ok(warnings) => (warnings, false),
            Err(errors) => (errors, true),
        };
        let snapshot = graph.as_ref().map(|g| crate::report::GraphSnapshot {
            root: g.root.clone(),
            files: g.files.clone(),
        });
        let decl_files = graph
            .as_ref()
            .map(|g| g.decl_files.clone())
            .unwrap_or_default();
        let (lenient_files, lenient_failed) = match &graph {
            Some(_) => (Vec::new(), Vec::new()),
            None => match frontend::project::find_project_root(entry) {
                Some(root) => crate::report::discover_files(&root),
                None => crate::report::discover_files(entry),
            },
        };
        let mut lower_diags: Vec<diagnostics::Diagnostic> = Vec::new();
        let mut boundary: Vec<frontend::unsafe_taint::Boundary> = Vec::new();
        if !is_err {
            if want_boundary
                && let Some(raw) = &raw_module
            {
                boundary = frontend::unsafe_taint::boundary_map(raw);
            }
            if let Some(mut module) = expanded_module {
                frontend::harness::strip_tests(&mut module);
                frontend::harness::strip_benches(&mut module);
                match lir::lower::lower_parallel(&module, jobs) {
                    Ok(mut lowered) => {
                        // Shake before verify, matching the build pipeline:
                        // twin struct/class statics leave an unreachable stub
                        // fn with no blocks that build never verifies.
                        let entry_name = crate::resolve_entry(&lowered, "Main");
                        lir::opt::optimize_lir_parallel_with_perf_scan(
                            &mut lowered,
                            0,
                            entry_name,
                            jobs,
                            false,
                        );
                        lower_diags.extend(lir::verify::verify_parallel(&lowered, jobs))
                    }
                    Err(e) => lower_diags.push(e),
                }
            }
        }
        let sources: Vec<(PathBuf, String)> = if graph.is_some()
            && diags.is_empty()
            && lower_diags.is_empty()
            && boundary.is_empty()
        {
            Vec::new()
        } else {
            match &graph {
                Some(g) => g
                    .files
                    .iter()
                    .map(|(p, _)| (p.clone(), std::fs::read_to_string(p).unwrap_or_default()))
                    .collect(),
                None => lenient_files
                    .iter()
                    .map(|(p, s, _)| (p.clone(), s.clone()))
                    .collect(),
            }
        };
        let mut target_failed = is_err;
        let mut lenient_consumed = crate::report::failed_consumed(&lenient_failed);
        let mut line_indexes: BTreeMap<usize, diagnostics::LineIndex> = BTreeMap::new();
        for diag in diags.iter().chain(lower_diags.iter()) {
            let (attr, lenient_src) = match &snapshot {
                Some(snap) => {
                    let a = crate::report::attribute_snapshot(snap, &sources, diag, &mut line_indexes);
                    (a, None)
                }
                None => {
                    let (a, s) = crate::report::attribute_lenient(
                        &lenient_files,
                        &lenient_failed,
                        &mut lenient_consumed,
                        diag,
                        entry,
                    );
                    (a, Some(s))
                }
            };
            if json {
                items.push(JsonDiagnostic {
                    file: attr.display,
                    line: attr.line,
                    col: attr.col,
                    code: diag.code.as_str().to_string(),
                    severity: if diag.code.is_warning() {
                        "warning".to_string()
                    } else {
                        "error".to_string()
                    },
                    message: diag.message.clone(),
                });
            } else {
                let src: Cow<'_, str> = match &lenient_src {
                    Some(s) => Cow::Borrowed(&**s),
                    None => Cow::Borrowed(crate::report::source_for(&sources, &attr.path)),
                };
                stderr.push_str(&crate::report::render_diagnostic(&theme, diag, &attr, &src));
            }
            if !diag.code.is_warning() {
                target_failed = true;
            }
        }
        if !json && !quiet && !boundary.is_empty() {
            let decl_files = &decl_files;
            for b in &boundary {
                let path = decl_files
                    .get(&(b.span.start, b.span.end))
                    .cloned()
                    .unwrap_or_else(|| entry.clone());
                let src = crate::report::source_for(&sources, &path);
                let (line, col) = diagnostics::line_col(&src, b.span.start);
                let state = if b.contained { "contained" } else { "needs-unsafe" };
                stderr.push_str(&format!(
                    "boundary: {} at {}:{line}:{col}: {} direct seeds, {state}\n",
                    b.name,
                    crate::report::relative_display(&path),
                    b.direct_seeds,
                ));
            }
        }
        let canon = std::fs::canonicalize(entry).unwrap_or_else(|_| entry.clone());
        if verified.insert(canon) {
            let issues = match &security_graph {
                Some(security_graph) => {
                    frontend::security::verify_entry_with_graph(entry, security_graph)
                }
                None => frontend::security::verify_entry(entry),
            };
            if !issues.is_empty() {
                target_failed = true;
                if json {
                    for d in &issues {
                        let (file, line, col) = match d.file.as_ref() {
                            Some(path) => {
                                let src = std::fs::read_to_string(path).unwrap_or_default();
                                let (line, col) = diagnostics::line_col(
                                    &src,
                                    d.span.map(|s| s.start).unwrap_or(0),
                                );
                                (
                                    crate::report::relative_display(path),
                                    line,
                                    col,
                                )
                            }
                            None => (String::new(), 0, 0),
                        };
                        items.push(diagnostics::JsonDiagnostic {
                            file,
                            line,
                            col,
                            code: d.code.as_str().to_string(),
                            severity: "error".to_string(),
                            message: d.message.clone(),
                        });
                    }
                } else {
                    stderr.push_str(&crate::report::render_security_issues(&issues));
                }
            }
        }
        if !target_failed {
            pending_ok.push(name.clone());
        } else {
            failed = true;
        }
    }
    for root in manifest_roots(&targets) {
        let mut report = ManifestReport {
            items: &mut items,
            stderr: &mut stderr,
            json,
            theme,
        };
        failed |= check_manifest_root(&mut report, &root);
    }
    if !json && !quiet && !failed {
        for name in &pending_ok {
            stderr.push_str(&format!(
                "Checked {} ({})\n",
                theme.paint(diagnostics::theme::AuraColor::Cyan, name),
                theme.paint(diagnostics::theme::AuraColor::Green, "ok")
            ));
        }
    }
    if json {
        stdout.push_str(&diagnostics::diagnostics_to_json(&items));
        stdout.push('\n');
    }
    CheckOutcome {
        code: i32::from(failed),
        stdout,
        stderr,
    }
}
