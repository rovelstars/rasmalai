use crate::ast::{Decl, ExportClause, ImportSource, Module};
use diagnostics::{Code, Diagnostic};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

struct PreludeEntry {
    spec: String,
    source_id: usize,
    names: Arc<BTreeSet<Arc<str>>>,
    module: Option<Arc<Module>>,
}

static CATALOG: Mutex<Option<Arc<PreludeEntry>>> = Mutex::new(None);

const REQUIRED: &[&str] = &[
    "Int",
    "Float",
    "FastFloat",
    "Bool",
    "String",
    "Char",
    "Array",
    "Map",
    "Set",
    "Date",
    "Error",
    "Any",
    "Void",
    "Null",
    "GenRef",
    "Result",
    "Iterator",
];

// `Null` is a language builtin with no declaration in the stock prelude.
const BUILTIN_NAMES: &[&str] = &["Null"];

fn collect_export_from(clause: &ExportClause, names: &mut BTreeSet<Arc<str>>) {
    match clause {
        ExportClause::Named(specs) => {
            for spec in specs {
                names.insert(spec.alias.as_ref().map(|a| a.clone()).unwrap_or_else(|| spec.name.clone()));
            }
        }
        ExportClause::All { alias } => {
            if let Some(alias) = alias {
                names.insert(alias.clone());
            }
            // `export * from "..."` names need the target module's export
            // table, which is built from the module graph after catalogs
            // are validated. Such names are not collected here.
        }
        ExportClause::Native(specs) => {
            for spec in specs {
                names.insert(spec.alias.as_ref().map(|a| a.clone()).unwrap_or_else(|| spec.name.clone()));
            }
        }
    }
}

fn names_of(module: &Module) -> BTreeSet<Arc<str>> {
    let mut names = BTreeSet::new();
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Fn(f) => {
                names.insert(f.name.clone());
            }
            Decl::Class { name, .. }
            | Decl::Struct { name, .. }
            | Decl::Enum { name, .. }
            | Decl::Interface { name, .. }
            | Decl::Record { name, .. } => {
                names.insert(name.clone());
            }
            Decl::Const { name, .. } => {
                names.insert(name.clone());
            }
            Decl::ExportFrom(d) => collect_export_from(&d.clause, &mut names),
            _ => {}
        }
    }
    names
}

pub(crate) fn load_names(src: &str) -> BTreeSet<Arc<str>> {
    match crate::parser::Parser::parse_module(src) {
        Ok(module) => names_of(&module),
        Err(_) => BTreeSet::new(),
    }
}

fn build_entry(spec: &str, source_id: usize, src: &str) -> Arc<PreludeEntry> {
    let module = crate::parser::Parser::parse_module(src).ok().map(Arc::new);
    let names = match &module {
        Some(parsed) => names_of(parsed),
        None => BTreeSet::new(),
    };
    Arc::new(PreludeEntry {
        spec: spec.to_string(),
        source_id,
        names: Arc::new(names),
        module,
    })
}

fn entry() -> Arc<PreludeEntry> {
    if let Some(selected) = crate::modules::selected_prelude_entry() {
        let source_id = Arc::as_ptr(&selected) as usize;
        {
            let guard = CATALOG.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.as_ref()
                && cached.spec == selected.0
                && cached.source_id == source_id
            {
                return cached.clone();
            }
        }
        let built = build_entry(&selected.0, source_id, &selected.1);
        let mut guard = CATALOG.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(built.clone());
        return built;
    }
    let spec = crate::modules::prelude_spec(None);
    {
        let guard = CATALOG.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref()
            && cached.spec == spec
            && cached.source_id == 0
        {
            return cached.clone();
        }
    }
    let src = crate::modules::load_prelude_source(&spec).unwrap_or_default();
    let built = build_entry(&spec, 0, &src);
    let mut guard = CATALOG.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(built.clone());
    built
}

fn contains(names: &BTreeSet<Arc<str>>, name: &str) -> bool {
    if names.contains(name) {
        return true;
    }
    match name.rsplit('.').next() {
        Some(short) => names.contains(short),
        None => false,
    }
}

pub fn provides(name: &str) -> bool {
    contains(&entry().names, name)
}

pub fn canonical_path(name: &str) -> Option<String> {
    let cached = entry();
    let module = cached.module.as_ref()?;
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Fn(f) if &*f.name == name => return Some(format!("std.prelude.{name}")),
            Decl::Class { name: n, .. }
            | Decl::Struct { name: n, .. }
            | Decl::Enum { name: n, .. }
            | Decl::Interface { name: n, .. }
            | Decl::Record { name: n, .. }
            | Decl::Trait { name: n, .. } => {
                if &**n == name {
                    return Some(format!("std.prelude.{name}"));
                }
            }
            Decl::Const { name: n, .. } if &**n == name => {
                return Some(format!("std.prelude.{name}"));
            }
            Decl::ExportFrom(d) => {
                if let ImportSource::Module(source) = &d.source
                    && let ExportClause::Named(specs) = &d.clause
                {
                    for spec in specs {
                        if spec.alias.as_deref().unwrap_or(&*spec.name) == name {
                            if crate::modules::is_std_spec(source) {
                                let rest = crate::modules::std_rest(source);
                                if rest == "foundation" {
                                    // Foundation declarations are merged under
                                    // the prelude namespace for compatibility.
                                    return Some(format!("std.prelude.{name}"));
                                }
                                if !rest.is_empty() {
                                    return Some(format!(
                                        "std.{}.{}",
                                        rest.replace('/', "."),
                                        spec.name
                                    ));
                                }
                            }
                            return None;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if contains(&cached.names, name) {
        return Some(format!("std.prelude.{name}"));
    }
    None
}

pub fn short_name(name: &str) -> &str {
    let base = match name.find('<') {
        Some(ix) => &name[..ix],
        None => name,
    };
    base.rsplit('.').next().unwrap_or(base)
}

pub fn symbol_count() -> usize {
    entry().names.len()
}

pub fn validate_catalog(names: &BTreeSet<Arc<str>>) -> Result<(), Diagnostic> {
    for name in REQUIRED {
        if names.contains(*name) || BUILTIN_NAMES.contains(name) {
            continue;
        }
        let spec = crate::modules::selected_prelude()
            .map(|(spec, _)| spec)
            .unwrap_or_else(|| crate::modules::prelude_spec(None));
        return Err(Diagnostic::new(
            Code::E108,
            format!("prelude package `{spec}` is missing required name `{name}`"),
        )
        .with_hint("declare the name in the selected prelude or choose another prelude package"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_names_follows_named_reexports() {
        let names = load_names(
            "export { Marker, Other as Renamed } from \"@std/time\";\n\
             export * as ns from \"@std/fs\";\n",
        );
        assert!(names.contains("Marker"));
        assert!(names.contains("Renamed"));
        assert!(names.contains("ns"));
        assert!(!names.contains("Other"));
    }

    #[test]
    fn validate_catalog_names_the_missing_name_and_package() {
        let mut names = BTreeSet::new();
        for name in REQUIRED {
            if *name != "Iterator" {
                names.insert(Arc::from(*name));
            }
        }
        let err = validate_catalog(&names).unwrap_err();
        assert_eq!(err.code, Code::E108);
        assert!(err.message.contains("Iterator"), "{}", err.message);
        assert!(err.message.contains("prelude"), "{}", err.message);
    }

    #[test]
    fn stock_prelude_exports_the_moved_names() {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../stdlib/src/prelude/lib.rnx"
        ))
        .expect("checkout prelude");
        let names = load_names(&src);
        for name in ["Promise", "RnxHost", "Date", "IO", "Thread", "ThreadPool"] {
            assert!(contains(&names, name), "{name} missing from the stock prelude");
        }
    }
}
