use diagnostics::{line_col, Code, Diagnostic, Span};
use diagnostics::LineIndex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub struct Attributed {
    pub path: PathBuf,
    pub display: String,
    pub line: usize,
    pub col: usize,
}

pub fn relative_display(path: &Path) -> String {
    match std::env::current_dir() {
        Ok(cwd) => match path.strip_prefix(&cwd) {
            Ok(rel) => rel.to_string_lossy().into_owned(),
            Err(_) => path.to_string_lossy().into_owned(),
        },
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

pub fn render_fix_text(
    theme: &diagnostics::theme::AuraTheme,
    fix: &str,
) -> String {
    let mut out = String::new();
    for (i, part) in fix.split('`').enumerate() {
        if part.is_empty() {
            continue;
        }
        if i % 2 == 1 {
            out.push_str(&frontend::highlight::highlight_line(theme, part));
        } else {
            out.push_str(part);
        }
    }
    out
}

fn decl_span_iter(
    decl: &frontend::ast::Spanned<frontend::ast::Decl>,
) -> impl Iterator<Item = Span> + '_ {
    let extra = match &decl.node {
        frontend::ast::Decl::Import(d) => Some(d.source_span),
        frontend::ast::Decl::ExportFrom(d) => Some(d.source_span),
        _ => None,
    };
    std::iter::once(decl.span).chain(extra)
}

fn decl_spans(decl: &frontend::ast::Spanned<frontend::ast::Decl>) -> Vec<Span> {
    decl_span_iter(decl).collect()
}

fn exact_span(modules: &[(&PathBuf, &frontend::ast::Module)], span: Span) -> Option<usize> {
    exact_spans(modules, span).into_iter().next()
}

fn exact_spans(modules: &[(&PathBuf, &frontend::ast::Module)], span: Span) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, (_, module)) in modules.iter().enumerate() {
        for decl in module.decls.iter() {
            for cand in decl_span_iter(decl) {
                if cand.start == span.start && cand.end == span.end {
                    out.push(i);
                    break;
                }
            }
        }
    }
    out
}

fn tightest_span(
    modules: &[(&PathBuf, &frontend::ast::Module)],
    offset: u32,
    preferred: Option<usize>,
) -> Option<(usize, u32)> {
    if let Some(pref) = preferred.filter(|p| *p < modules.len())
        && let Some(module) = modules.get(pref).map(|(_, m)| *m)
    {
        let mut best_len: Option<u32> = None;
        for decl in module.decls.iter() {
            for cand in decl_span_iter(decl) {
                if cand.start <= offset && offset <= cand.end {
                    let len = cand.end.saturating_sub(cand.start);
                    if best_len.is_none_or(|held| len < held) {
                        best_len = Some(len);
                    }
                }
            }
        }
        if let Some(len) = best_len {
            return Some((pref, len));
        }
    }
    let mut best: Option<(usize, u32)> = None;
    let mut tied = false;
    for (i, (_, module)) in modules.iter().enumerate() {
        for decl in module.decls.iter() {
            for cand in decl_span_iter(decl) {
                if cand.start <= offset && offset <= cand.end {
                    let len = cand.end.saturating_sub(cand.start);
                    match best {
                        Some((_, best_len)) if best_len < len => {}
                        Some((_, best_len)) if best_len == len => {
                            tied = true;
                        }
                        _ => {
                            best = Some((i, len));
                            tied = false;
                        }
                    }
                }
            }
        }
    }
    match (best, tied) {
        (Some(_), true) => None,
        (best, _) => best,
    }
}

pub fn attribute(
    graph: &frontend::modules::ModuleGraph,
    sources: &[(PathBuf, String)],
    diag: &Diagnostic,
) -> Attributed {
    attribute_with_indexes(graph, sources, diag, &mut BTreeMap::new())
}

pub fn attribute_with_indexes(
    graph: &frontend::modules::ModuleGraph,
    sources: &[(PathBuf, String)],
    diag: &Diagnostic,
    indexes: &mut BTreeMap<usize, LineIndex>,
) -> Attributed {
    let span = diag.span;
    let offset = span.map(|s| s.start).unwrap_or(0);
    if let Some(tagged) = diag.file.as_ref() {
        if let Some(idx) = sources.iter().position(|(p, _)| p == tagged) {
            let src = &sources[idx].1;
            let index = indexes.entry(idx).or_insert_with(|| LineIndex::new(src));
            let (line, col) = index.line_col(src, offset);
            return Attributed {
                path: tagged.clone(),
                display: relative_display(tagged),
                line,
                col,
            };
        }
    }
    let modules: Vec<(&PathBuf, &frontend::ast::Module)> = graph
        .files
        .iter()
        .map(|f| (&f.path, &*f.module))
        .collect();
    let is_std = |p: &PathBuf| p.starts_with("@std/");
    let file_idx = match span.and_then(|s| exact_span(&modules, s)) {
        Some(i) => i,
        None => {
            let local: Vec<(&PathBuf, &frontend::ast::Module)> = modules
                .iter()
                .filter(|(p, _)| !is_std(p))
                .copied()
                .collect();
            let offset = span.map(|s| s.start).unwrap_or(0);
            let preferred = diag
                .file
                .as_ref()
                .and_then(|tagged| local.iter().position(|(p, _)| *p == tagged))
                .or_else(|| local.iter().position(|(p, _)| *p == &graph.root));
            match tightest_span(&local, offset, preferred) {
                Some((i, _)) => modules
                    .iter()
                    .position(|(p, _)| *p == local[i].0)
                    .unwrap_or(0),
                None => sources
                    .iter()
                    .position(|(p, _)| p == &graph.root)
                    .unwrap_or(0),
            }
        }
    };
    let Some((path, src)) = sources.get(file_idx) else {
        let root = &graph.root;
        return Attributed {
            path: root.clone(),
            display: relative_display(root),
            line: 1,
            col: 1,
        };
    };
    let index = indexes
        .entry(file_idx)
        .or_insert_with(|| LineIndex::new(src));
    let (line, col) = index.line_col(src, offset);
    Attributed {
        path: path.clone(),
        display: relative_display(path),
        line,
        col,
    }
}

pub fn load_sources(graph: &frontend::modules::ModuleGraph) -> Vec<(PathBuf, String)> {
    graph
        .files
        .iter()
        .map(|f| (f.path.clone(), std::fs::read_to_string(&f.path).unwrap_or_default()))
        .collect()
}

#[derive(Clone, Debug)]
pub struct GraphSnapshot {
    pub root: PathBuf,
    pub files: Vec<(PathBuf, Vec<Span>)>,
}

impl GraphSnapshot {
    pub fn from_graph(graph: &frontend::modules::ModuleGraph) -> GraphSnapshot {
        GraphSnapshot {
            root: graph.root.clone(),
            files: graph
                .files
                .iter()
                .map(|f| {
                    (
                        f.path.clone(),
                        f.module.decls.iter().flat_map(|d| decl_spans(d)).collect(),
                    )
                })
                .collect(),
        }
    }
}

#[derive(Debug)]
pub struct CompileFailure {
    pub diags: Vec<Diagnostic>,
    pub snapshot: Option<GraphSnapshot>,
    pub sources: Vec<(PathBuf, String)>,
}

impl CompileFailure {
    pub fn new(diags: Vec<Diagnostic>, snapshot: Option<GraphSnapshot>) -> CompileFailure {
        let sources = match &snapshot {
            Some(snap) => snap
                .files
                .iter()
                .map(|(p, _)| (p.clone(), std::fs::read_to_string(p).unwrap_or_default()))
                .collect(),
            None => Vec::new(),
        };
        CompileFailure {
            diags,
            snapshot,
            sources,
        }
    }

    pub fn into_diags(self) -> Vec<Diagnostic> {
        self.diags
    }
}

fn exact_spans_in(lists: &[&[Span]], span: Span) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, spans) in lists.iter().enumerate() {
        if spans
            .iter()
            .any(|cand| cand.start == span.start && cand.end == span.end)
        {
            out.push(i);
        }
    }
    out
}

fn tightest_span_in(
    lists: &[&[Span]],
    offset: u32,
    preferred: Option<usize>,
) -> Option<(usize, u32)> {
    if let Some(pref) = preferred.filter(|p| *p < lists.len())
        && let Some(spans) = lists.get(pref)
    {
        let mut best_len: Option<u32> = None;
        for cand in *spans {
            if cand.start <= offset && offset <= cand.end {
                let len = cand.end.saturating_sub(cand.start);
                if best_len.is_none_or(|held| len < held) {
                    best_len = Some(len);
                }
            }
        }
        if let Some(len) = best_len {
            return Some((pref, len));
        }
    }
    let mut best: Option<(usize, u32)> = None;
    let mut tied = false;
    for (i, spans) in lists.iter().enumerate() {
        for cand in *spans {
            if cand.start <= offset && offset <= cand.end {
                let len = cand.end.saturating_sub(cand.start);
                match best {
                    Some((_, best_len)) if best_len < len => {}
                    Some((_, best_len)) if best_len == len => {
                        tied = true;
                    }
                    _ => {
                        best = Some((i, len));
                        tied = false;
                    }
                }
            }
        }
    }
    match (best, tied) {
        (Some(_), true) => None,
        (best, _) => best,
    }
}

pub fn attribute_snapshot(
    snapshot: &GraphSnapshot,
    sources: &[(PathBuf, String)],
    diag: &Diagnostic,
    indexes: &mut BTreeMap<usize, LineIndex>,
) -> Attributed {
    let span = diag.span;
    let offset = span.map(|s| s.start).unwrap_or(0);
    if let Some(tagged) = diag.file.as_ref() {
        if let Some(idx) = sources.iter().position(|(p, _)| p == tagged) {
            let src = &sources[idx].1;
            let index = indexes.entry(idx).or_insert_with(|| LineIndex::new(src));
            let (line, col) = index.line_col(src, offset);
            return Attributed {
                path: tagged.clone(),
                display: relative_display(tagged),
                line,
                col,
            };
        }
    }
    let lists: Vec<&[Span]> = snapshot.files.iter().map(|(_, s)| s.as_slice()).collect();
    let is_std = |p: &PathBuf| p.starts_with("@std/");
    let file_idx = match span.and_then(|s| exact_spans_in(&lists, s).into_iter().next()) {
        Some(i) => i,
        None => {
            let local_idx: Vec<usize> = snapshot
                .files
                .iter()
                .enumerate()
                .filter(|(_, (p, _))| !is_std(p))
                .map(|(i, _)| i)
                .collect();
            let local_lists: Vec<&[Span]> =
                local_idx.iter().map(|&i| lists[i]).collect();
            let preferred = diag
                .file
                .as_ref()
                .and_then(|tagged| {
                    local_idx
                        .iter()
                        .position(|&i| &snapshot.files[i].0 == tagged)
                })
                .or_else(|| {
                    local_idx
                        .iter()
                        .position(|&i| snapshot.files[i].0 == snapshot.root)
                });
            match tightest_span_in(&local_lists, offset, preferred) {
                Some((i, _)) => snapshot
                    .files
                    .iter()
                    .position(|(p, _)| p == &snapshot.files[local_idx[i]].0)
                    .unwrap_or(local_idx[i]),
                None => sources
                    .iter()
                    .position(|(p, _)| p == &snapshot.root)
                    .unwrap_or(0),
            }
        }
    };
    let Some((path, src)) = sources.get(file_idx) else {
        let root = &snapshot.root;
        return Attributed {
            path: root.clone(),
            display: relative_display(root),
            line: 1,
            col: 1,
        };
    };
    let index = indexes
        .entry(file_idx)
        .or_insert_with(|| LineIndex::new(src));
    let (line, col) = index.line_col(src, offset);
    Attributed {
        path: path.clone(),
        display: relative_display(path),
        line,
        col,
    }
}

pub fn render_compile_failure(
    theme: &diagnostics::theme::AuraTheme,
    entry: &Path,
    failure: &CompileFailure,
) -> String {
    if let Some(snapshot) = &failure.snapshot {
        let sources = &failure.sources;
        let mut out = String::new();
        let mut indexes: BTreeMap<usize, LineIndex> = BTreeMap::new();
        let mut render_indexes: BTreeMap<PathBuf, LineIndex> = BTreeMap::new();
        for diag in &failure.diags {
            let attr = attribute_snapshot(snapshot, sources, diag, &mut indexes);
            let src = source_for(sources, &attr.path);
            let index = match render_indexes.get_mut(&attr.path) {
                Some(index) => index,
                None => render_indexes
                    .entry(attr.path.clone())
                    .or_insert_with(|| LineIndex::new(src)),
            };
            out.push_str(&render_diagnostic_with_label_index(
                theme, diag, &attr, src, None, index,
            ));
        }
        return out;
    }
    // No snapshot was captured (codegen-phase errors, or a caller that only
    // has diagnostics); rebuild the graph to attribute spans.
    render_compile_errors(theme, entry, &failure.diags)
}

pub fn source_for<'a>(sources: &'a [(PathBuf, String)], path: &Path) -> &'a str {
    sources
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, s)| s.as_str())
        .unwrap_or("")
}

pub fn render_diagnostic(
    theme: &diagnostics::theme::AuraTheme,
    diag: &Diagnostic,
    attr: &Attributed,
    src: &str,
) -> String {
    render_diagnostic_with_label(theme, diag, attr, src, None)
}

pub fn render_diagnostic_with_label(
    theme: &diagnostics::theme::AuraTheme,
    diag: &Diagnostic,
    attr: &Attributed,
    src: &str,
    label_override: Option<&str>,
) -> String {
    render_diagnostic_with_label_index(theme, diag, attr, src, label_override, &LineIndex::new(src))
}

pub fn render_diagnostic_with_label_index(
    theme: &diagnostics::theme::AuraTheme,
    diag: &Diagnostic,
    attr: &Attributed,
    src: &str,
    label_override: Option<&str>,
    line_index: &LineIndex,
) -> String {
    let label = match label_override {
        Some(l) => l,
        None => {
            if diag.code.is_perf_note() {
                "note"
            } else if diag.code.is_warning() {
                "warning"
            } else {
                "error"
            }
        }
    };
    let idx = attr.line.saturating_sub(1);
    let mut context = Vec::new();
    if idx > 0
        && let Some(prev) = line_index.line_at(src, idx)
    {
        context.push((
            attr.line - 1,
            frontend::highlight::highlight_line(theme, prev),
        ));
    }
    if let Some(current) = line_index.line_at(src, idx + 1) {
        context.push((
            attr.line,
            frontend::highlight::highlight_line(theme, current),
        ));
    }
    if let Some(next) = line_index.line_at(src, idx + 2) {
        context.push((
            attr.line + 1,
            frontend::highlight::highlight_line(theme, next),
        ));
    }
    let pointer_col = line_index
        .line_at(src, idx + 1)
        .map(|text| {
            let chars = text.chars().count();
            attr.col.saturating_sub(1).min(chars)
        })
        .unwrap_or(0);
    let footer = diag.hint.as_deref().map(|h| format!("note: {h}"));
    let footer2 = match (diag.hint.is_none(), crate::explain(diag.code.as_str())) {
        (true, Some((_, fix))) => Some(format!("fix: {}", render_fix_text(theme, &fix))),
        _ => None,
    };
    let hook = diagnostics::tree_hook::TreeHook {
        title: format!("{label}[{}]: {}", diag.code.as_str(), diag.message),
        location: Some(format!("{}:{}:{}", attr.display, attr.line, attr.col)),
        context,
        pointer_line: attr.line,
        pointer_col,
        got: None,
        expected: None,
        footer,
        footer2,
        trace: Vec::new(),
        omitted_frames: 0,
    };
    diagnostics::tree_hook::render(theme, &hook)
}

pub fn render_compile_errors(
    theme: &diagnostics::theme::AuraTheme,
    entry: &Path,
    diags: &[Diagnostic],
) -> String {
    if let Ok(graph) = frontend::modules::ModuleGraph::build(entry) {
        let sources = load_sources(&graph);
        let mut out = String::new();
        let mut indexes: BTreeMap<usize, LineIndex> = BTreeMap::new();
        let mut render_indexes: BTreeMap<PathBuf, LineIndex> = BTreeMap::new();
        for diag in diags {
            let attr = attribute_with_indexes(&graph, &sources, diag, &mut indexes);
            let src = source_for(&sources, &attr.path);
            let index = match render_indexes.get_mut(&attr.path) {
                Some(index) => index,
                None => render_indexes
                    .entry(attr.path.clone())
                    .or_insert_with(|| LineIndex::new(src)),
            };
            out.push_str(&render_diagnostic_with_label_index(
                theme, diag, &attr, src, None, index,
            ));
        }
        return out;
    }
    render_lenient_errors(theme, entry, diags)
}

fn best_module(
    files: &[(PathBuf, String, frontend::ast::Module)],
    span: Option<Span>,
    preferred: Option<&Path>,
) -> usize {
    let modules: Vec<(&PathBuf, &frontend::ast::Module)> = files
        .iter()
        .map(|(path, _, module)| (path, module))
        .collect();
    if let Some(s) = span
        && let Some(i) = exact_span(&modules, s)
    {
        return i;
    }
    let offset = span.map(|s| s.start).unwrap_or(0);
    let preferred_idx = preferred.and_then(|path| modules.iter().position(|(p, _)| *p == path));
    match tightest_span(&modules, offset, preferred_idx) {
        Some((i, _)) => i,
        None => files
            .iter()
            .position(|(_, src, _)| (offset as usize) <= src.len())
            .unwrap_or(0),
    }
}

pub fn failed_consumed(
    failed: &[(PathBuf, String, Vec<(Code, Option<Span>)>)],
) -> Vec<Vec<bool>> {
    failed
        .iter()
        .map(|(_, _, diags)| vec![false; diags.len()])
        .collect()
}

fn failed_owner(
    failed: &[(PathBuf, String, Vec<(Code, Option<Span>)>)],
    consumed: &mut [Vec<bool>],
    diag: &Diagnostic,
    prefer: Option<&Path>,
) -> Option<usize> {
    let preferred = prefer.and_then(|entry| failed.iter().position(|(path, _, _)| path == entry));
    for idx in preferred
        .into_iter()
        .chain((0..failed.len()).filter(|i| Some(*i) != preferred))
    {
        let (_, _, remaining) = failed.get(idx)?;
        let flags = consumed.get_mut(idx)?;
        if let Some(i) = remaining.iter().enumerate().find_map(|(i, (c, s))| {
            if *c == diag.code
                && *s == diag.span
                && !flags.get(i).copied().unwrap_or(false)
            {
                Some(i)
            } else {
                None
            }
        }) {
            if let Some(flag) = flags.get_mut(i) {
                *flag = true;
            }
            return Some(idx);
        }
    }
    None
}

pub fn discover_files(root: &Path) -> (Vec<(PathBuf, String, frontend::ast::Module)>, Vec<(PathBuf, String, Vec<(Code, Option<Span>)>)>) {
    let mut files = Vec::new();
    let mut failed = Vec::new();
    for path in crate::fmt::discover(root) {
        if !path.extension().is_some_and(|ext| ext == "rnx") {
            continue;
        }
        if let Ok(src) = std::fs::read_to_string(&path) {
            let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                frontend::parser::Parser::parse_module_all(&src)
            }));
            match parsed {
                Ok(Ok(module)) => files.push((path, src, module)),
                Ok(Err(errs)) => failed.push((
                    path,
                    src,
                    errs.iter().map(|e| (e.code, e.span)).collect(),
                )),
                Err(_) => {}
            }
        }
    }
    (files, failed)
}

pub fn project_root_for(entry: &Path) -> PathBuf {
    frontend::project::find_project_root(entry).unwrap_or_else(|| {
        entry
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    })
}

pub fn attribute_lenient<'a>(
    files: &'a [(PathBuf, String, frontend::ast::Module)],
    failed: &'a [(PathBuf, String, Vec<(Code, Option<Span>)>)],
    consumed: &mut [Vec<bool>],
    diag: &Diagnostic,
    entry: &Path,
) -> (Attributed, std::borrow::Cow<'a, str>) {
    if let Some(tagged) = diag.file.as_ref() {
        let src = std::fs::read_to_string(tagged).unwrap_or_default();
        if !src.is_empty() {
            let (line, col) = line_col(&src, diag.span.map(|s| s.start).unwrap_or(0));
            let attr = Attributed {
                path: tagged.clone(),
                display: relative_display(tagged),
                line,
                col,
            };
            return (attr, std::borrow::Cow::Owned(src));
        }
    }
    if let Some(idx) = failed_owner(failed, consumed, diag, Some(entry)) {
        let (path, src, _) = &failed[idx];
        let (line, col) = line_col(src, diag.span.map(|s| s.start).unwrap_or(0));
        let display = relative_display(path);
        let attr = Attributed {
            path: path.clone(),
            display,
            line,
            col,
        };
        return (attr, std::borrow::Cow::Borrowed(src.as_str()));
    }
    let preferred = diag.file.as_deref().or(Some(entry));
    let idx = best_module(files, diag.span, preferred).min(files.len().saturating_sub(1));
    if files.is_empty() {
        if let Some((path, src, _)) = failed.first() {
            let (line, col) = line_col(src, diag.span.map(|s| s.start).unwrap_or(0));
            let display = relative_display(path);
            return (
                Attributed {
                    path: path.clone(),
                    display,
                    line,
                    col,
                },
                std::borrow::Cow::Borrowed(src.as_str()),
            );
        }
        let src = std::fs::read_to_string(entry).unwrap_or_default();
        let (line, col) = line_col(&src, diag.span.map(|s| s.start).unwrap_or(0));
        let display = relative_display(entry);
        return (
            Attributed {
                path: entry.to_path_buf(),
                display,
                line,
                col,
            },
            std::borrow::Cow::Owned(src),
        );
    }
    let (path, src, _) = &files[idx];
    let (line, col) = line_col(src, diag.span.map(|s| s.start).unwrap_or(0));
    let attr = Attributed {
        path: path.clone(),
        display: relative_display(path),
        line,
        col,
    };
    (attr, std::borrow::Cow::Borrowed(src.as_str()))
}

fn render_lenient_errors(
    theme: &diagnostics::theme::AuraTheme,
    entry: &Path,
    diags: &[Diagnostic],
) -> String {
    let root = project_root_for(entry);
    let (mut files, failed) = discover_files(&root);
    if files.is_empty() {
        let src = std::fs::read_to_string(entry).unwrap_or_default();
        files.push((
            entry.to_path_buf(),
            src,
            frontend::ast::Module {
                inner_attrs: std::sync::Arc::from(Vec::new()),
                decls: std::sync::Arc::from(Vec::new()),
                docs: std::sync::Arc::from(""),
                warnings: std::sync::Arc::from(Vec::new()),
                explicit_std_collections: false,
            },
        ));
    }
    let mut consumed = failed_consumed(&failed);
    let mut out = String::new();
    for diag in diags {
        let (attr, src) = attribute_lenient(&files, &failed, &mut consumed, diag, entry);
        out.push_str(&render_diagnostic(theme, diag, &attr, &src));
    }
    out
}

fn func_path_matches(path: &Path, root: &Path, func: &str) -> bool {
    let prefix = match func.rfind('.') {
        Some(i) => &func[..i],
        None => return false,
    };
    let suffix = format!("/{}", prefix.replace("::", "/"));
    let rel = path.strip_prefix(root).unwrap_or(path);
    let rel = rel.to_string_lossy().replace('\\', "/");
    let stem = rel.strip_suffix(".rnx").unwrap_or(&rel);
    stem == prefix.replace("::", "/") || stem.ends_with(&suffix)
}

fn func_file(
    files: &[(PathBuf, String, frontend::ast::Module)],
    root: &Path,
    func: &str,
) -> Option<usize> {
    files
        .iter()
        .position(|(path, _, _)| func_path_matches(path, root, func))
}

pub fn file_for_func(paths: &[PathBuf], root: &Path, func: &str) -> Option<PathBuf> {
    paths
        .iter()
        .find(|path| func_path_matches(path, root, func))
        .cloned()
}

fn find_decl_span(module: &frontend::ast::Module, short: &str) -> Option<u32> {
    for decl in module.decls.iter() {
        let name = match &decl.node {
            frontend::ast::Decl::Fn(f) => Some(&*f.name),
            frontend::ast::Decl::Class { name, .. } => Some(&**name),
            frontend::ast::Decl::Struct { name, .. } => Some(&**name),
            frontend::ast::Decl::Trait { name, .. } => Some(&**name),
            frontend::ast::Decl::Enum { name, .. } => Some(&**name),
            frontend::ast::Decl::Record { name, .. } => Some(&**name),
            frontend::ast::Decl::Const { name, .. } => Some(&**name),
            _ => None,
        };
        if name.is_some_and(|n| n == short) {
            return Some(decl.span.start);
        }
    }
    None
}

fn render_box_at(
    theme: &diagnostics::theme::AuraTheme,
    title: &str,
    path: &Path,
    src: &str,
    line: usize,
    col: usize,
    pointer_col: usize,
    trace: &[diagnostics::backtrace::StackFrame],
    omitted_frames: usize,
) -> String {
    let line_index = LineIndex::new(src);
    let line_idx = line.saturating_sub(1);
    let mut context = Vec::new();
    if line_idx > 0
        && let Some(prev) = line_index.line_at(src, line_idx)
    {
        context.push((
            line - 1,
            frontend::highlight::highlight_line(theme, prev),
        ));
    }
    if let Some(current) = line_index.line_at(src, line_idx + 1) {
        context.push((
            line,
            frontend::highlight::highlight_line(theme, current),
        ));
    }
    if let Some(next) = line_index.line_at(src, line_idx + 2) {
        context.push((
            line + 1,
            frontend::highlight::highlight_line(theme, next),
        ));
    }
    let hook = diagnostics::tree_hook::TreeHook {
        title: title.to_string(),
        location: Some(format!("{}:{line}:{col}", relative_display(path))),
        context,
        pointer_line: line,
        pointer_col,
        got: None,
        expected: None,
        footer: None,
        footer2: None,
        trace: trace.to_vec(),
        omitted_frames,
    };
    diagnostics::tree_hook::render(theme, &hook)
}

fn entry_file_fallback<'a>(
    files: &'a [(PathBuf, String, frontend::ast::Module)],
    entry: &Path,
) -> Option<(std::borrow::Cow<'a, PathBuf>, std::borrow::Cow<'a, str>)> {
    if let Some((path, src, _)) = files.iter().find(|(p, _, _)| p == entry) {
        return Some((
            std::borrow::Cow::Borrowed(path),
            std::borrow::Cow::Borrowed(src.as_str()),
        ));
    }
    std::fs::read_to_string(entry).ok().map(|src| {
        (
            std::borrow::Cow::Owned(entry.to_path_buf()),
            std::borrow::Cow::Owned(src),
        )
    })
}

pub fn render_runtime_error(
    theme: &diagnostics::theme::AuraTheme,
    title: &str,
    entry: &Path,
    span: Option<diagnostics::Span>,
    func: Option<&str>,
    trace: &[diagnostics::backtrace::StackFrame],
    omitted_frames: usize,
) -> String {
    let root = frontend::project::find_project_root(entry).unwrap_or_else(|| {
        entry
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| {
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
            })
    });
    let mut files: Vec<(PathBuf, String, frontend::ast::Module)> = Vec::new();
    for path in crate::fmt::discover(&root) {
        if !path.extension().is_some_and(|ext| ext == "rnx") {
            continue;
        }
        if let Ok(src) = std::fs::read_to_string(&path)
            && let Ok(module) = frontend::parser::Parser::parse_module(&src)
        {
            files.push((path, src, module));
        }
    }
    if let Some(func) = func
        && let Some(idx) = func_file(&files, &root, func)
    {
        let short = func.rsplit('.').next().unwrap_or(func);
        let short = short.split('.').next_back().unwrap_or(short);
        if let Some((path, src, module)) = files.get(idx) {
            let decl_start = find_decl_span(module, short);
            let (line, col, pointer_col) = match span {
                Some(span) if span != lir::instr::UNKNOWN_SPAN => {
                    let (line, col) = line_col(src, span.start);
                    let pointer_col = src
                        .lines()
                        .nth(line.saturating_sub(1))
                        .map(|text| text.chars().count().min(col.saturating_sub(1)))
                        .unwrap_or(0);
                    (line, col, pointer_col)
                }
                _ => match decl_start {
                    Some(offset) => {
                        let (line, _) = line_col(src, offset);
                        (line, 1, 0)
                    }
                    None => (1, 1, 0),
                },
            };
            return render_box_at(theme, title, path, src, line, col, pointer_col, trace, omitted_frames);
        }
    }
    if let Some(span) = span
        && span != lir::instr::UNKNOWN_SPAN
    {
        let entry_src = std::fs::read_to_string(entry).ok().or_else(|| {
            if entry.is_absolute() {
                None
            } else {
                std::env::current_dir()
                    .ok()
                    .and_then(|cwd| std::fs::read_to_string(cwd.join(entry)).ok())
            }
        });
        if let Some(src) = entry_src
            && (span.start as usize) <= src.len()
        {
            let (line, col) =
                diagnostics::line_col(&src, (span.start as usize).min(src.len()) as u32);
            let pointer_col = src
                .lines()
                .nth(line.saturating_sub(1))
                .map(|text| text.chars().count().min(col.saturating_sub(1)))
                .unwrap_or(0);
            return render_box_at(theme, title, entry, &src, line, col, pointer_col, trace, omitted_frames);
        }
    }
    if let Some(span) = span
        && span != lir::instr::UNKNOWN_SPAN
        && !files.is_empty()
    {
        let modules: Vec<(&PathBuf, &frontend::ast::Module)> = files
            .iter()
            .map(|(path, _, module)| (path, module))
            .collect();
        let offset = span.start;
        let idx = match exact_spans(&modules, span) {
            hits if hits.iter().any(|&i| files.get(i).is_some_and(|(p, _, _)| p == entry)) => {
                files.iter().position(|(p, _, _)| p == entry)
            }
            mut hits if hits.len() == 1 => hits.pop(),
            _ => {
                let preferred = files.iter().position(|(p, _, _)| p == entry);
                tightest_span(&modules, offset, preferred).map(|(i, _)| i)
            }
        };
        let resolved: Option<(
            std::borrow::Cow<'_, PathBuf>,
            std::borrow::Cow<'_, str>,
        )> = match idx.and_then(|i| files.get(i)) {
            Some((p, s, _)) => Some((
                std::borrow::Cow::Borrowed(p),
                std::borrow::Cow::Borrowed(s.as_str()),
            )),
            None => entry_file_fallback(&files, entry),
        };
        if let Some((path, src)) = resolved {
            let (line, col) = line_col(&src, offset.min(src.len() as u32));
            let pointer_col = src
                .lines()
                .nth(line.saturating_sub(1))
                .map(|text| text.chars().count().min(col.saturating_sub(1)))
                .unwrap_or(0);
            return render_box_at(theme, title, path.as_path(), &src, line, col, pointer_col, trace, omitted_frames);
        }
    }
    let hook = diagnostics::tree_hook::TreeHook {
        title: title.to_string(),
        location: None,
        context: Vec::new(),
        pointer_line: 0,
        pointer_col: 0,
        got: None,
        expected: None,
        footer: None,
        footer2: None,
        trace: trace.to_vec(),
        omitted_frames,
    };
    diagnostics::tree_hook::render(theme, &hook)
}

pub fn render_uncaught(message: &str, trace: &[diagnostics::backtrace::StackFrame]) -> String {
    let mut out = format!("Uncaught exception: {message}\n");
    if !trace.is_empty() {
        out.push_str("Stack trace:\n");
        for f in trace {
            let name = if f.origin == diagnostics::backtrace::FrameOrigin::Native {
                std::borrow::Cow::Owned(format!("[native] {}", f.name))
            } else {
                std::borrow::Cow::Borrowed(f.name.as_str())
            };
            let file = f.file.as_deref().unwrap_or("<unknown source>");
            match (f.line, f.col) {
                (Some(line), Some(col)) => {
                    out.push_str(&format!("  at {name} ({file}:{line}:{col})\n"));
                }
                _ => out.push_str(&format!("  at {name} ({file})\n")),
            }
        }
    }
    out
}

pub fn error_native_frames(
    location: &str,
    backtrace: &str,
) -> Vec<diagnostics::backtrace::StackFrame> {
    let mut out = Vec::new();
    if !location.is_empty() {
        let mut parts = location.rsplitn(3, ':');
        let col = parts.next().and_then(|text| text.parse::<usize>().ok());
        let line = parts.next().and_then(|text| text.parse::<usize>().ok());
        let file = parts.next().unwrap_or(location).to_string();
        let frame = match (line, col) {
            (Some(line), Some(col)) => {
                diagnostics::backtrace::StackFrame::native(file.clone()).at(file, line, col)
            }
            _ => diagnostics::backtrace::StackFrame::native(file),
        };
        out.push(frame);
    }
    out.extend(diagnostics::backtrace::native_frames(backtrace));
    out
}

pub fn uncaught_trace(
    entry: &Path,
    span: Option<diagnostics::Span>,
    func: Option<&str>,
) -> Vec<diagnostics::backtrace::StackFrame> {
    let (span, func) = match (span, func) {
        (Some(s), Some(f)) if s != lir::instr::UNKNOWN_SPAN => (s, f),
        _ => return Vec::new(),
    };
    let src = std::fs::read_to_string(entry).unwrap_or_default();
    if src.is_empty() {
        return Vec::new();
    }
    let (line, col) = diagnostics::line_col(&src, span.start.min(src.len() as u32));
    vec![diagnostics::backtrace::StackFrame::rnx(func)
        .at(relative_display(entry), line, col)]
}

fn lir_term_span(term: &lir::instr::Terminator) -> Option<Span> {
    match term {
        lir::instr::Terminator::BrIf { span, .. }
        | lir::instr::Terminator::BrErr { span, .. }
        | lir::instr::Terminator::Switch { span, .. }
        | lir::instr::Terminator::Throw { span, .. }
        | lir::instr::Terminator::Rethrow { span, .. }
        | lir::instr::Terminator::Unreachable { span } => Some(*span),
        lir::instr::Terminator::Ret(_) | lir::instr::Terminator::Br(_) => None,
    }
}

pub fn name_for_span(module: &lir::instr::Module, span: Span) -> Option<String> {
    for whole in [true, false] {
        let mut best: Option<(usize, Span)> = None;
        for (idx, func) in module.functions.iter().enumerate() {
            for bb in &func.blocks {
                let candidates = bb.instrs.iter().map(|ins| ins.span()).chain(lir_term_span(&bb.term));
                for candidate in candidates {
                    let contains = if whole {
                        candidate.start <= span.start && span.end <= candidate.end
                    } else {
                        candidate.start <= span.start && span.start <= candidate.end
                    };
                    if !contains {
                        continue;
                    }
                    let len = candidate.end.saturating_sub(candidate.start);
                    let tighter = match best {
                        Some((_, held)) => len < held.end.saturating_sub(held.start),
                        None => true,
                    };
                    if tighter {
                        best = Some((idx, candidate));
                    }
                }
            }
        }
        if let Some((idx, _)) = best {
            return module.functions.get(idx).map(|f| f.name.to_string());
        }
    }
    None
}

pub struct FrameSite {
    pub func: Option<usize>,
    pub span: Option<Span>,
}

pub fn build_trace(
    module: &lir::instr::Module,
    decl_files: &diagnostics::DeclFiles,
    source_paths: &[PathBuf],
    fn_lines: &std::collections::BTreeMap<std::sync::Arc<str>, frontend::modules::FnLine>,
    root: &Path,
    sites: &[FrameSite],
) -> Vec<diagnostics::backtrace::StackFrame> {
    let mut out = Vec::new();
    for site in sites {
        let span = site.span.unwrap_or(lir::instr::UNKNOWN_SPAN);
        let name = site
            .func
            .and_then(|idx| module.functions.get(idx))
            .map(|f| f.name.to_string())
            .or_else(|| name_for_span(module, span))
            .unwrap_or_else(|| "<unknown>".to_string());
        let path = diagnostics::decl_file(decl_files, span)
            .or_else(|| file_for_func(source_paths, root, &name))
            .or_else(|| Some(root.to_path_buf()));
        let mut location = None;
        if let Some(path) = path.as_ref()
            && let Ok(src) = std::fs::read_to_string(path)
        {
            if span != lir::instr::UNKNOWN_SPAN && (span.start as usize) <= src.len() {
                let (line, col) = line_col(&src, span.start);
                location = Some((relative_display(path), line, col));
            } else if let Some(entry) = fn_lines.get(&*name) {
                location = Some((relative_display(path), entry.line as usize, 1));
            }
        }
        let mut frame = diagnostics::backtrace::StackFrame::rnx(name);
        if let Some((file, line, col)) = location {
            frame = frame.at(file, line, col);
        }
        out.push(frame);
    }
    out
}

pub fn render_security_issues(diags: &[diagnostics::Diagnostic]) -> String {
    let mut out = String::new();
    for d in diags {
        out.push_str(&format!("error[{}]: {}", d.code.as_str(), d.message));
        if let Some(path) = d.file.as_ref() {
            let src = std::fs::read_to_string(path).unwrap_or_default();
            let (line, col) = diagnostics::line_col(
                &src,
                d.span.map(|s| s.start).unwrap_or(0),
            );
            out.push_str(&format!(" ({}:{}:{})", relative_display(path), line, col));
        }
        out.push('\n');
    }
    out
}

#[derive(Debug)]
pub struct DenyPerf {
    pub all: bool,
    pub codes: BTreeSet<String>,
}

impl DenyPerf {
    pub fn empty() -> DenyPerf {
        DenyPerf {
            all: false,
            codes: BTreeSet::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.all && self.codes.is_empty()
    }

    pub fn denies(&self, code: &str) -> bool {
        self.all || self.codes.contains(code)
    }
}

pub fn parse_deny_perf(values: &[String]) -> Result<DenyPerf, String> {
    let mut deny = DenyPerf::empty();
    for value in values {
        for part in value.split(',') {
            let code = part.trim().to_ascii_uppercase();
            if code.is_empty() {
                continue;
            }
            if code == "ALL" {
                deny.all = true;
            } else if code == "P201" || code == "P202" || code == "P203" {
                deny.codes.insert(code);
            } else {
                return Err(format!(
                    "unknown --deny-perf-lints code `{part}`; expected P201, P202, P203 (or bare --deny-perf-lints for all)"
                ));
            }
        }
    }
    Ok(deny)
}

fn perf_tag(code: Code) -> Option<&'static str> {
    match code {
        Code::P101 => Some("PerfP101"),
        Code::P102 => Some("PerfP102"),
        Code::P201 => Some("PerfP201"),
        Code::P202 => Some("PerfP202"),
        Code::P203 => Some("PerfP203"),
        _ => None,
    }
}

fn allow_hits(attrs: &[frontend::ast::Attr], code: Code) -> bool {
    let tag = perf_tag(code);
    attrs.iter().any(|a| {
        &*a.name == "Allow"
            && a.args.iter().any(|arg| match &arg.node {
                frontend::ast::Expr::Ident(s) => &**s == "PerfAll" || Some(&**s) == tag,
                _ => false,
            })
    })
}

fn unknown_perf_allows(module: &frontend::ast::Module) -> Vec<(Span, String)> {
    let mut out = Vec::new();
    let mut scan = |attrs: &[frontend::ast::Attr]| {
        for a in attrs {
            if &*a.name != "Allow" {
                continue;
            }
            for arg in &a.args {
                if let frontend::ast::Expr::Ident(s) = &arg.node {
                    if &**s == "PerfAll" || &**s == "PerfP101" || &**s == "PerfP102" || &**s == "PerfP201" || &**s == "PerfP202" || &**s == "PerfP203" {
                        continue;
                    }
                    if s.starts_with("Perf") {
                        out.push((a.span, s.to_string()));
                    }
                }
            }
        }
    };
    scan(&module.inner_attrs);
    for decl in module.decls.iter() {
        if let frontend::ast::Decl::Fn(f) = &decl.node {
            scan(&f.attrs);
        }
    }
    out
}

fn span_contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn perf_suppressed(
    files: &[(PathBuf, String, frontend::ast::Module)],
    idx: usize,
    diag: &Diagnostic,
) -> bool {
    let (_, _, module) = match files.get(idx) {
        Some(entry) => entry,
        None => return false,
    };
    if !diag.code.is_perf_lint() {
        return false;
    }
    if allow_hits(&module.inner_attrs, diag.code) {
        return true;
    }
    let span = match diag.span {
        Some(s) => s,
        None => return false,
    };
    for decl in module.decls.iter() {
        if let frontend::ast::Decl::Fn(f) = &decl.node {
            if allow_hits(&f.attrs, diag.code) && span_contains(decl.span, span) {
                return true;
            }
        }
    }
    false
}

pub struct PerfRender {
    pub text: String,
    pub denied: Vec<Diagnostic>,
}

pub fn render_perf_stream(
    theme: &diagnostics::theme::AuraTheme,
    entry: &Path,
    diags: &[Diagnostic],
    deny: &DenyPerf,
    show_notes: bool,
) -> PerfRender {
    let entry_abs: PathBuf = if entry.is_absolute() {
        entry.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(entry)
    };
    let entry = entry_abs.as_path();
    let root = project_root_for(entry);
    let (files, failed) = discover_files(&root);
    let mut consumed = failed_consumed(&failed);
    let mut text = String::new();
    let mut denied = Vec::new();
    let mut unknowns: BTreeSet<(String, u32, u32, String)> = BTreeSet::new();
    for (path, _, module) in &files {
        for (span, arg) in unknown_perf_allows(module) {
            unknowns.insert((
                path.to_string_lossy().into_owned(),
                span.start,
                span.end,
                arg,
            ));
        }
    }
    for diag in diags {
        if !diag.code.is_perf_lint() {
            continue;
        }
        if diag.code.is_perf_note() && !show_notes {
            continue;
        }
        if files.is_empty() {
            continue;
        }
        let preferred = diag.file.as_deref().or(Some(entry));
        let idx = best_module(&files, diag.span, preferred).min(files.len().saturating_sub(1));
        if perf_suppressed(&files, idx, diag) {
            continue;
        }
        let (attr, src) = attribute_lenient(&files, &failed, &mut consumed, diag, entry);
        let is_denied = diag.code.is_warning() && deny.denies(diag.code.as_str());
        if is_denied {
            text.push_str(&render_diagnostic_with_label(
                theme,
                diag,
                &attr,
                &src,
                Some("error"),
            ));
            denied.push(diag.clone());
        } else {
            text.push_str(&render_diagnostic(theme, diag, &attr, &src));
        }
    }
    for (path, start, end, arg) in unknowns {
        let path = PathBuf::from(path);
        let src = std::fs::read_to_string(&path).unwrap_or_default();
        let span = Span { start, end };
        let (line, col) = line_col(&src, start);
        let warn = Diagnostic::new(
            Code::W201,
            format!(
                "unknown lint code `{arg}` in `Allow`; expected PerfP101, PerfP102, PerfP201, PerfP202, PerfP203, or PerfAll"
            ),
        )
        .with_span(span)
        .with_file(path.clone());
        let attr = Attributed {
            path: path.clone(),
            display: relative_display(&path),
            line,
            col,
        };
        text.push_str(&render_diagnostic(theme, &warn, &attr, &src));
    }
    denied.sort_by(|a, b| {
        a.code
            .as_str()
            .cmp(b.code.as_str())
            .then(a.span.cmp(&b.span))
    });
    PerfRender { text, denied }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> frontend::ast::Module {
        frontend::parser::Parser::parse_module(src).expect("fixture parses")
    }

    #[test]
    fn error_native_frames_appends_location_then_backtrace() {
        let location = "crate/src/lib.rs:3:34";
        let backtrace = "stack backtrace:\n  0: frame one\n  1: frame two\n";
        let frames = error_native_frames(location, backtrace);
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.origin == diagnostics::backtrace::FrameOrigin::Native));
        assert!(frames[0].to_string().contains("[native]"));
        assert!(frames[0].to_string().contains("crate/src/lib.rs:3:34"));
        let plain = render_uncaught("boom", &frames);
        assert_eq!(plain.matches("[native]").count(), 3);
        assert!(error_native_frames("", "").is_empty());
    }

    #[test]
    fn name_for_span_breaks_ties_by_lowest_function_index() {
        use lir::instr::{Block, Function, Instr, Module, Terminator};
        let span = Span { start: 10, end: 20 };
        let function = |name: &str| Function {
            name: std::sync::Arc::from(name),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: lir::instr::LirType::Void,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: false,
            section: std::sync::Arc::from(""),
            align: 0,
            asm_export: None,
            locals: vec![lir::instr::LirType::I64],
            blocks: vec![Block {
                instrs: vec![Instr::Copy { span, dst: 0, src: 0 }],
                term: Terminator::Ret(vec![]),
            }],
        };
        let module = Module {
            functions: vec![function("first"), function("second")],
            ..Module::default()
        };
        assert_eq!(name_for_span(&module, span).as_deref(), Some("first"));
    }

    #[test]
    fn ambiguous_span_falls_back_to_entry() {
        let dir = crate::scratch::dir("attr");
        let src = "fn Main(): Int {\n    return 0;\n}\n";
        let a_path = dir.join("a.rnx");
        let b_path = dir.join("b.rnx");
        std::fs::write(&a_path, src).unwrap();
        std::fs::write(&b_path, src).unwrap();
        let module = parse(src);
        let span = module.decls[0].span;
        let theme = diagnostics::theme::AuraTheme::plain();
        let out = render_runtime_error(&theme, "fatal: boom", &b_path, Some(span), None, &[], 0);
        assert!(out.contains("b.rnx"), "{out}");
        assert!(!out.contains("a.rnx"), "{out}");
    }

    #[test]
    fn best_module_prefers_exact_span_owner() {
        let main_src = "//! Mod docs here.\nimport {\n    Vec2\n} from \"./entities\";\n\nfn Main(): Int {\n    return 0;\n}\n";
        let ent_src = "//! Ents.\nimport {\n    Vec2\n} from \"@std/math \";\n\nclass Rock {\n    let id: Int;\n}\n";
        let files = vec![
            (PathBuf::from("src/main.rnx"), main_src.to_string(), parse(main_src)),
            (
                PathBuf::from("src/entities.rnx"),
                ent_src.to_string(),
                parse(ent_src),
            ),
        ];
        let ent_import = files[1]
            .2
            .decls
            .iter()
            .find(|d| matches!(&d.node, frontend::ast::Decl::Import(..)))
            .expect("entities has an import");
        let idx = best_module(&files, Some(ent_import.span), None);
        assert_eq!(idx, 1, "error must attribute to entities.rnx");
    }

    #[test]
    fn tightest_span_falls_back_sensibly() {
        let main_src = "fn Main(): Int {\n    return 0;\n}\n";
        let files = vec![(PathBuf::from("src/main.rnx"), main_src.to_string(), parse(main_src))];
        assert_eq!(best_module(&files, None, None), 0);
    }

    #[test]
    fn preferred_file_wins_over_tighter_decl_in_other_file() {
        let a_src = "// padding padding padding\nfn tight(): Int {\n    return 111;\n}\n";
        let b_src = "fn Main(): Int {\n    let x = 1;\n    let y = 2;\n    let z = 3;\n    return 222;\n}\n";
        let a_path = PathBuf::from("src/a.rnx");
        let b_path = PathBuf::from("src/b.rnx");
        let files = vec![
            (a_path.clone(), a_src.to_string(), parse(a_src)),
            (b_path.clone(), b_src.to_string(), parse(b_src)),
        ];
        let tight_start = a_src.find("fn tight").expect("tight decl") as u32;
        let offset = tight_start + 11;
        let tight_len = files[0].2.decls[0].span.end - files[0].2.decls[0].span.start;
        let main_len = files[1].2.decls[0].span.end - files[1].2.decls[0].span.start;
        assert!(tight_len < main_len, "fixture needs a tighter decl in a.rnx: {tight_len} !< {main_len}");
        assert!(
            files[0].2.decls[0].span.start <= offset && offset <= files[0].2.decls[0].span.end,
            "fixture offset must sit inside the tight decl"
        );
        assert!(
            files[1].2.decls[0].span.start <= offset && offset <= files[1].2.decls[0].span.end,
            "fixture offset must sit inside the main decl"
        );
        let diag = Diagnostic::new(Code::E108, "probe").with_span(Span {
            start: offset,
            end: offset + 8,
        });
        let failed = Vec::new();
        let mut consumed = failed_consumed(&failed);
        let (attr, src) = attribute_lenient(&files, &failed, &mut consumed, &diag, &b_path);
        assert_eq!(attr.path, b_path);
        assert!(src.contains("return 222;"), "{src}");
        let theme = diagnostics::theme::AuraTheme::plain();
        let out = render_diagnostic(&theme, &diag, &attr, &src);
        assert!(out.contains("b.rnx"), "{out}");
        assert!(!out.contains("a.rnx"), "{out}");
        assert!(!out.contains("111"), "{out}");
    }

    #[test]
    fn failed_owner_consumes_first_unconsumed_exact_match() {
        let span = Span { start: 2, end: 5 };
        let diag = Diagnostic::new(Code::E108, "probe").with_span(span);
        let failed = vec![
            (
                PathBuf::from("a.rnx"),
                "aaa".to_string(),
                vec![(Code::E108, Some(span))],
            ),
            (
                PathBuf::from("b.rnx"),
                "bbb".to_string(),
                vec![(Code::E108, Some(span)), (Code::E108, Some(span))],
            ),
        ];
        let mut consumed = failed_consumed(&failed);
        let first = failed_owner(&failed, &mut consumed, &diag, Some(Path::new("b.rnx")));
        assert_eq!(first, Some(1));
        assert_eq!(failed[first.unwrap()].0, PathBuf::from("b.rnx"));
        assert_eq!(consumed, vec![vec![false], vec![true, false]]);
        let second = failed_owner(&failed, &mut consumed, &diag, Some(Path::new("b.rnx")));
        assert_eq!(second, Some(1));
        let third = failed_owner(&failed, &mut consumed, &diag, Some(Path::new("b.rnx")));
        assert_eq!(third, Some(0));
        assert_eq!(failed[third.unwrap()].0, PathBuf::from("a.rnx"));
        assert_eq!(
            failed_owner(&failed, &mut consumed, &diag, Some(Path::new("b.rnx"))),
            None
        );
        assert_eq!(failed[1].2.len(), 2);
    }

    #[test]
    fn deny_perf_parses_shapes() {
        let d = parse_deny_perf(&[]).unwrap();
        assert!(d.is_empty());
        assert!(!d.denies("P201"));
        let d = parse_deny_perf(&["ALL".to_string()]).unwrap();
        assert!(!d.is_empty() && d.denies("P201") && d.denies("P202") && d.denies("P203"));
        let d = parse_deny_perf(&["P201".to_string(), "P203".to_string()]).unwrap();
        assert!(d.denies("P201") && d.denies("P203") && !d.denies("P202"));
        let d = parse_deny_perf(&["P201,P203".to_string()]).unwrap();
        assert!(d.denies("P201") && d.denies("P203") && !d.denies("P202"));
        let d = parse_deny_perf(&["p201".to_string()]).unwrap();
        assert!(d.denies("P201"));
        let err = parse_deny_perf(&["P999".to_string()]).unwrap_err();
        assert!(err.contains("P201, P202, P203"), "{err}");
        let err = parse_deny_perf(&["".to_string()]).unwrap();
        assert!(err.is_empty());
    }

    fn write_perf_case(tag: &str, src: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
        let dir = crate::scratch::dir(&format!("perf-{tag}"));
        let main = dir.join("main.rnx");
        std::fs::write(&main, src).unwrap();
        (dir, main)
    }

    fn perf_diag(code: Code, src: &str, needle: &str) -> Diagnostic {
        let start = src.find(needle).expect("needle") as u32;
        Diagnostic::new(code, format!("{code} probe")).with_span(Span {
            start,
            end: start + needle.len() as u32,
        })
    }

    const ALLOW_SRC: &str = "#[Allow(PerfP201)]\nfn Main(): Int {\n    let x = 1;\n    return x;\n}\nfn Other(): Int {\n    return 2;\n}\n";

    #[test]
    fn allow_on_item_suppresses_span_inside() {
        let (_g, main) = write_perf_case("allow", ALLOW_SRC);
        let theme = diagnostics::theme::AuraTheme::plain();
        let in_main = perf_diag(Code::P201, ALLOW_SRC, "return x;");
        let in_other = perf_diag(Code::P201, ALLOW_SRC, "return 2;");
        let deny = DenyPerf::empty();
        let out_main = render_perf_stream(&theme, &main, &[in_main], &deny, false);
        assert!(out_main.text.is_empty(), "{}", out_main.text);
        let out_other = render_perf_stream(&theme, &main, &[in_other], &deny, false);
        assert!(
            out_other.text.contains("warning[P201]"),
            "{}",
            out_other.text
        );
        let _ = std::fs::remove_dir_all(main.parent().unwrap());
    }

    #[test]
    fn file_allow_suppresses_and_denies_only_unsuppressed() {
        let src = "#![Allow(PerfAll)]\nfn Main(): Int {\n    return 0;\n}\n";
        let (_g, main) = write_perf_case("fileallow", src);
        let theme = diagnostics::theme::AuraTheme::plain();
        let diag = perf_diag(Code::P201, src, "return 0;");
        let deny = parse_deny_perf(&["ALL".to_string()]).unwrap();
        let out = render_perf_stream(&theme, &main, &[diag], &deny, false);
        assert!(out.text.is_empty(), "{}", out.text);
        assert!(out.denied.is_empty());
        let _ = std::fs::remove_dir_all(main.parent().unwrap());
    }

    #[test]
    fn denied_renders_as_error() {
        let src = "fn Main(): Int {\n    return 0;\n}\n";
        let (_g, main) = write_perf_case("deny", src);
        let theme = diagnostics::theme::AuraTheme::plain();
        let diag = perf_diag(Code::P201, src, "return 0;");
        let deny = parse_deny_perf(&["P201".to_string()]).unwrap();
        let out = render_perf_stream(&theme, &main, &[diag], &deny, false);
        assert_eq!(out.denied.len(), 1);
        assert!(out.text.contains("error[P201]"), "{}", out.text);
        let note = perf_diag(Code::P101, src, "return 0;");
        let out = render_perf_stream(&theme, &main, &[note], &deny, true);
        assert!(out.denied.is_empty());
        assert!(out.text.contains("note[P101]"), "{}", out.text);
        let _ = std::fs::remove_dir_all(main.parent().unwrap());
    }

    #[test]
    fn notes_hidden_unless_shown() {
        let src = "fn Main(): Int {\n    return 0;\n}\n";
        let (_g, main) = write_perf_case("notegate", src);
        let theme = diagnostics::theme::AuraTheme::plain();
        let note = perf_diag(Code::P101, src, "return 0;");
        let warn = perf_diag(Code::P201, src, "return 0;");
        let hidden = render_perf_stream(&theme, &main, &[note.clone(), warn.clone()], &DenyPerf::empty(), false);
        assert!(!hidden.text.contains("note[P101]"), "{}", hidden.text);
        assert!(hidden.text.contains("warning[P201]"), "{}", hidden.text);
        let shown = render_perf_stream(&theme, &main, &[note, warn], &DenyPerf::empty(), true);
        assert!(shown.text.contains("note[P101]"), "{}", shown.text);
        assert!(shown.text.contains("warning[P201]"), "{}", shown.text);
        let _ = std::fs::remove_dir_all(main.parent().unwrap());
    }

    #[test]
    fn unknown_perf_allow_warns() {
        let src = "#[Allow(PerfP999)]\nfn Main(): Int {\n    return 0;\n}\n";
        let (_g, main) = write_perf_case("unknown", src);
        let theme = diagnostics::theme::AuraTheme::plain();
        let diag = perf_diag(Code::P201, src, "return 0;");
        let out = render_perf_stream(&theme, &main, &[diag], &DenyPerf::empty(), false);
        assert!(out.text.contains("warning[P201]"), "{}", out.text);
        assert!(out.text.contains("PerfP999"), "{}", out.text);
        let _ = std::fs::remove_dir_all(main.parent().unwrap());
    }
}
