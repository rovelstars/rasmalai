use crate::desugar::desugar;
use crate::modules::ModuleGraph;
use crate::parser::Parser;
use crate::semantic;
use diagnostics::{Code, Diagnostic};
use std::path::Path;

fn sort_diags(diags: &mut [Diagnostic]) {
    diags.sort_by(|a, b| {
        a.code
            .as_str()
            .cmp(b.code.as_str())
            .then(a.message.cmp(&b.message))
    });
}

fn split(diags: Vec<Diagnostic>) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    let (warnings, errors) = partition(diags);
    if errors.is_empty() {
        Ok(warnings)
    } else {
        Err(errors)
    }
}

fn check_parsed_module(
    module: &mut crate::ast::Module,
    path: Option<&Path>,
) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let mut diags = module.warnings.to_vec();
    let facts = crate::macros::TargetFacts::current();
    diags.extend(crate::macros::strip_target(module, &facts));
    diags.extend(desugar(module));
    diags.extend(semantic::check(module));
    let allowed = path.is_some_and(crate::security::runtime_import_allowed);
    if !allowed {
        for r in crate::security::collect_runtime_imports(module) {
            diags.push(crate::security::runtime_frame_rejection(
                &r.module, &r.symbol, r.span,
            ));
        }
    }
    partition(diags)
}

pub fn check_source_all(src: &str) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    check_source_all_at(src, None)
}

pub fn check_source_all_at(src: &str, path: Option<&Path>) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let mut module = match Parser::parse_module_all(src) {
        Ok(m) => m,
        Err(errs) => return (Vec::new(), errs),
    };
    check_parsed_module(&mut module, path)
}

pub fn check_and_lint_source(
    src: &str,
) -> ((Vec<Diagnostic>, Vec<Diagnostic>), Vec<crate::lint::LintDiagnostic>) {
    check_and_lint_source_at(src, None)
}

pub fn check_and_lint_source_at(
    src: &str,
    path: Option<&Path>,
) -> ((Vec<Diagnostic>, Vec<Diagnostic>), Vec<crate::lint::LintDiagnostic>) {
    let mut module = match Parser::parse_module_all(src) {
        Ok(m) => m,
        Err(errs) => {
            let lint = crate::lint::lint_source(src);
            return ((Vec::new(), errs), lint);
        }
    };
    let lint = crate::lint::lint_parsed_module(&module, None);
    let checked = check_parsed_module(&mut module, path);
    (checked, lint)
}

pub fn check_and_lint_arc(
    module: std::sync::Arc<crate::ast::Module>,
    path: Option<&Path>,
) -> ((Vec<Diagnostic>, Vec<Diagnostic>), Vec<crate::lint::LintDiagnostic>) {
    let lint = crate::lint::lint_parsed_module(&module, None);
    let mut owned = match std::sync::Arc::try_unwrap(module) {
        Ok(m) => m,
        Err(shared) => (*shared).clone(),
    };
    let checked = check_parsed_module(&mut owned, path);
    (checked, lint)
}

fn partition(diags: Vec<Diagnostic>) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    for d in diags {
        if d.code.is_warning() {
            warnings.push(d);
        } else {
            errors.push(d);
        }
    }
    sort_diags(&mut warnings);
    sort_diags(&mut errors);
    (warnings, errors)
}

pub fn check_source(src: &str) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    check_source_at(src, None)
}

pub fn check_source_at(
    src: &str,
    path: Option<&Path>,
) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    let mut module = match Parser::parse_module(src) {
        Ok(m) => m,
        Err(e) => return Err(vec![e]),
    };
    let mut diags = module.warnings.to_vec();
    let facts = crate::macros::TargetFacts::current();
    diags.extend(crate::macros::strip_target(&mut module, &facts));
    diags.extend(desugar(&mut module));
    diags.extend(semantic::check(&module));
    let allowed = path.is_some_and(crate::security::runtime_import_allowed);
    if !allowed {
        for r in crate::security::collect_runtime_imports(&module) {
            diags.push(crate::security::runtime_frame_rejection(
                &r.module, &r.symbol, r.span,
            ));
        }
    }
    split(diags)
}

pub fn check_package(root: &Path) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    check_package_with_dump(root, None)
}

fn same_file(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

fn cabi_surface(root: &Path) -> Option<std::path::PathBuf> {
    let dir = crate::project::find_project_root(root)?;
    let cfg = crate::project::ProjectConfig::load_from_dir(&dir).ok().flatten()?;
    let path = cfg.cabi_path(&dir)?;
    path.is_file().then_some(path)
}

pub struct PackageCheckResult {
    pub result: Result<Vec<Diagnostic>, Vec<Diagnostic>>,
    pub graph: Option<PackageCheckGraph>,
    pub module: Option<crate::ast::Module>,
}

pub struct PackageCheckGraph {
    pub root: std::path::PathBuf,
    pub files: Vec<(std::path::PathBuf, Vec<diagnostics::Span>)>,
    pub decl_files: diagnostics::DeclFiles,
}

fn package_check_graph(graph: &ModuleGraph, decl_files: diagnostics::DeclFiles) -> PackageCheckGraph {
    PackageCheckGraph {
        root: graph.root.clone(),
        files: graph
            .files
            .iter()
            .map(|f| {
                let mut spans = Vec::new();
                for decl in f.module.decls.iter() {
                    spans.push(decl.span);
                    match &decl.node {
                        crate::ast::Decl::Import(d) => spans.push(d.source_span),
                        crate::ast::Decl::ExportFrom(d) => spans.push(d.source_span),
                        _ => {}
                    }
                }
                (f.path.clone(), spans)
            })
            .collect(),
        decl_files,
    }
}

pub fn check_package_with_dump(
    root: &Path,
    dump: Option<std::path::PathBuf>,
) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    check_package_inner(root, dump, false).result
}

pub fn check_package_with_dump_and_graph(
    root: &Path,
    dump: Option<std::path::PathBuf>,
) -> PackageCheckResult {
    check_package_inner(root, dump, true)
}

fn check_package_inner(
    root: &Path,
    dump: Option<std::path::PathBuf>,
    keep_graph: bool,
) -> PackageCheckResult {
    use crate::modules::merged_decl_files;
    let cabi = cabi_surface(root);
    let graph = match cabi.as_deref() {
        Some(surface) => ModuleGraph::build_collecting_extra(root, &[surface.to_path_buf()]),
        None => ModuleGraph::build_collecting(root),
    };
    let graph = match graph {
        Ok(g) => g,
        Err(errs) => {
            return PackageCheckResult {
                result: Err(errs),
                graph: None,
                module: None,
            }
        }
    };
    let files = merged_decl_files(&graph);
    let mut surface_diags: Vec<Diagnostic> = Vec::new();
    let mut surface_misuse = false;
    if let Some(surface) = cabi.as_deref() {
        for f in &graph.files {
            if !same_file(&f.path, surface) {
                continue;
            }
            for decl in f.module.decls.iter() {
                let message = match &decl.node {
                    crate::ast::Decl::ExportFrom(_) => {
                        Some("an `export { ... } from` re-export writes no C symbol")
                    }
                    crate::ast::Decl::ExportList(_) => {
                        Some("an `export { ... }` list writes no C symbol")
                    }
                    crate::ast::Decl::ExportDefault(_) => {
                        Some("an `export default` writes no C symbol")
                    }
                    _ => None,
                };
                if let Some(message) = message {
                    surface_misuse = true;
                    surface_diags.push(
                        Diagnostic::new(Code::E108, message)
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
    let runtime_diags = crate::security::verify_runtime_imports(&graph);
    let isolation_diags = graph.isolation_errors();
    let graph_snapshot = keep_graph.then(|| package_check_graph(&graph, files.clone()));
    let (mut module, graph) = match graph.resolve_owned() {
        Ok(m) => (m, graph_snapshot),
        Err(e) => {
            return PackageCheckResult {
                result: Err(vec![e]),
                graph: graph_snapshot,
                module: None,
            }
        }
    };
    let lower_module = keep_graph.then(|| module.clone());
    let base = root
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let mut opts = crate::macros::MacroOptions::new(base);
    opts.dump_dir = dump;
    let mut diags = module.warnings.to_vec();
    diags.extend(crate::macros::expand_syntax(&mut module, &mut opts));
    if diags.iter().any(|d| !d.code.is_warning()) {
        return PackageCheckResult {
            result: split(diags),
            graph,
            module: lower_module,
        };
    }
    diags.extend(crate::macros::expand_comptime(&mut module, &mut opts, None));
    if diags.iter().all(|d| d.code.is_warning()) {
        let facts = crate::macros::TargetFacts::current();
        diags.extend(crate::macros::strip_target(&mut module, &facts));
    }
    diags.extend(surface_diags);
    diags.extend(crate::desugar::desugar_with_files(&mut module, &files));
    diags.extend(semantic::check_with_files_surface_misuse(
        &module,
        &files,
        cabi.as_deref(),
        surface_misuse,
    ));
    diags.extend(runtime_diags);
    if diags.iter().all(|d| d.code.is_warning()) {
        diags.extend(isolation_diags);
    }
    PackageCheckResult {
        result: split(diags),
        graph,
        module: lower_module,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn diag_key(d: &Diagnostic) -> (String, String, Option<(u32, u32)>) {
        (d.code.as_str().to_string(), d.message.clone(), d.span.map(|s| (s.start, s.end)))
    }

    fn lint_key(d: &crate::lint::LintDiagnostic) -> (String, String, (u32, u32)) {
        (d.code.to_string(), d.message.clone(), (d.span.start, d.span.end))
    }

    fn result_key(
        r: &((Vec<Diagnostic>, Vec<Diagnostic>), Vec<crate::lint::LintDiagnostic>),
    ) -> (Vec<(String, String, Option<(u32, u32)>)>, Vec<(String, String, Option<(u32, u32)>)>, Vec<(String, String, (u32, u32))>) {
        (
            r.0.0.iter().map(diag_key).collect(),
            r.0.1.iter().map(diag_key).collect(),
            r.1.iter().map(lint_key).collect(),
        )
    }

    const ARC_FIXTURE: &str = "fn F(): Int throws { try { return missing_name; } catch (e) { return 0; } finally { println!(\"cleanup\"); } }\nasync fn G(): Int { return 1; }\nfn Main(): Int { return 0; }\n";

    #[test]
    fn arc_shared_path_matches_source_path_and_leaves_snapshot_untouched() {
        let parsed = Parser::parse_module_all(ARC_FIXTURE).expect("fixture parses");
        let snapshot = Arc::new(parsed);
        let before = format!("{:?}", snapshot);
        let shared = snapshot.clone();
        let via_arc = check_and_lint_arc(shared, None);
        let via_source = check_and_lint_source(ARC_FIXTURE);
        assert_eq!(result_key(&via_arc), result_key(&via_source));
        assert_eq!(format!("{:?}", snapshot), before);
    }

    #[test]
    fn arc_sole_owner_path_matches_source_path() {
        let parsed = Parser::parse_module_all(ARC_FIXTURE).expect("fixture parses");
        let via_arc = check_and_lint_arc(Arc::new(parsed), None);
        let via_source = check_and_lint_source(ARC_FIXTURE);
        assert_eq!(result_key(&via_arc), result_key(&via_source));
    }
}
