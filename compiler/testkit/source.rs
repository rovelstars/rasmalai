//! Resolve and prepare a Rasmalai source file for lowering.
//!
//! Test harnesses that lower a source string or file must run the same
//! frontend passes as `rnx check`: merge the module graph, expand call and
//! comptime macros, then desugar. Lowering a parsed module alone leaves
//! `println!` unexpanded and turns `print(...)` into an unresolved call.
//!
//! A test target pulls this in at its crate root:
//!
//! ```ignore
//! #[cfg(test)]
//! #[path = "../../testkit/source.rs"]
//! mod source;
//! ```

use frontend::ast::Module;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn file_stamp(path: &Path) -> Option<(u128, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let ticks = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((ticks, meta.len()))
}

#[allow(dead_code)]
pub fn resolve_file(root: &Path) -> Module {
    type Key = (PathBuf, u128, u64);
    static CACHE: Mutex<Option<BTreeMap<Key, Module>>> = Mutex::new(None);
    let key = file_stamp(root).map(|(ticks, len)| {
        (
            std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
            ticks,
            len,
        )
    });
    if let Some(key) = &key {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.as_ref().and_then(|m| m.get(key)) {
            return cached.clone();
        }
    }
    let graph = frontend::modules::ModuleGraph::build(root).unwrap_or_else(|e| panic!("{e}"));
    let base = root
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let module = finish(graph.resolve_owned().unwrap_or_else(|e| panic!("{e}")), base);
    if let Some(key) = key {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.get_or_insert_with(BTreeMap::new).insert(key, module.clone());
    }
    module
}

#[allow(dead_code)]
pub fn resolve_source(src: &str) -> Module {
    static CACHE: Mutex<Option<BTreeMap<String, Module>>> = Mutex::new(None);
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.as_ref().and_then(|m| m.get(src)) {
            return cached.clone();
        }
    }
    let module = frontend::modules::ModuleGraph::from_source(src).unwrap_or_else(|e| panic!("{e}"));
    let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let module = finish(module, base);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .get_or_insert_with(BTreeMap::new)
        .insert(src.to_string(), module.clone());
    module
}

pub fn finish(mut module: Module, base: PathBuf) -> Module {
    let diags = frontend::macros::expand_module(&mut module, base);
    assert!(diags.iter().all(|d| d.code.is_warning()), "{diags:?}");
    let diags = frontend::desugar::desugar(&mut module);
    assert!(diags.is_empty(), "{diags:?}");
    module
}
