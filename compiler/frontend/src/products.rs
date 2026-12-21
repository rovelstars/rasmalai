use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::depcache::{DepEdge, DepProduct};

pub const PRODUCTS_DIR: &str = "products";
pub const GLOBAL_OBJECTS_DIR: &str = "objects";
pub const GIT_SCOPE: &str = "git";
pub const PRODUCT_PREFIX: &str = "product-";
pub const PRODUCT_EXT: &str = "bin";
pub const MANIFEST_NAME: &str = "manifest";
pub const MAX_SCAN_FILES: usize = 64;

static PROD_HITS: AtomicU64 = AtomicU64::new(0);
static PROD_MISSES: AtomicU64 = AtomicU64::new(0);
static PROD_POPULATED: AtomicU64 = AtomicU64::new(0);
static OBJ_HITS: AtomicU64 = AtomicU64::new(0);
static OBJ_MISSES: AtomicU64 = AtomicU64::new(0);

pub fn stats() -> (u64, u64, u64, u64, u64) {
    (
        PROD_HITS.load(Ordering::Relaxed),
        PROD_MISSES.load(Ordering::Relaxed),
        PROD_POPULATED.load(Ordering::Relaxed),
        OBJ_HITS.load(Ordering::Relaxed),
        OBJ_MISSES.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
pub fn reset_stats() {
    PROD_HITS.store(0, Ordering::Relaxed);
    PROD_MISSES.store(0, Ordering::Relaxed);
    PROD_POPULATED.store(0, Ordering::Relaxed);
    OBJ_HITS.store(0, Ordering::Relaxed);
    OBJ_MISSES.store(0, Ordering::Relaxed);
}

pub fn products_root() -> PathBuf {
    crate::cache::global_cache_dir().join(PRODUCTS_DIR)
}

pub fn global_objects_root() -> PathBuf {
    crate::cache::global_cache_dir().join(GLOBAL_OBJECTS_DIR)
}

fn segment_ok(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains(['/', '\\'])
        && !segment.starts_with('.')
}

fn multipath_ok(value: &str) -> bool {
    !value.is_empty() && value.split('/').all(segment_ok)
}

pub fn product_dir(
    kind: &str,
    base: &str,
    pkg: &str,
    version: &str,
    toolchain: &str,
) -> Option<PathBuf> {
    let scope = if kind == crate::depcache::KIND_GIT {
        GIT_SCOPE.to_string()
    } else if kind == crate::depcache::KIND_SEMVER || kind == crate::depcache::KIND_STD {
        crate::fetch::host_of(base)
    } else {
        return None;
    };
    let pkg = crate::fetch::sanitize_full(pkg);
    let version = crate::fetch::sanitize_segment(version);
    let toolchain = crate::fetch::sanitize_segment(toolchain);
    if !segment_ok(&scope)
        || !multipath_ok(&pkg)
        || !segment_ok(&version)
        || !segment_ok(&toolchain)
    {
        return None;
    }
    let mut dir = products_root();
    dir.push(scope);
    dir.push(pkg);
    dir.push(version);
    dir.push(toolchain);
    Some(dir)
}

pub fn exact_pin(kind: &str, version_key: &str) -> bool {
    if kind == crate::depcache::KIND_GIT {
        return !version_key.is_empty();
    }
    if kind == crate::depcache::KIND_SEMVER || kind == crate::depcache::KIND_STD {
        return crate::modules::exact_version(version_key).is_some();
    }
    false
}

fn short_set(dep_set: &str) -> &str {
    let end = dep_set.len().min(16);
    &dep_set[..end]
}

pub fn product_file(dir: &Path, dep_set: &str) -> Option<PathBuf> {
    if dep_set.is_empty() {
        return None;
    }
    Some(dir.join(format!(
        "{PRODUCT_PREFIX}{}.{PRODUCT_EXT}",
        short_set(dep_set)
    )))
}

pub fn scan_product_files(dir: &Path) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if !name.starts_with(PRODUCT_PREFIX) || !name.ends_with(&format!(".{PRODUCT_EXT}")) {
            continue;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_file() {
            out.push(path);
        }
    }
    out.sort();
    out.truncate(MAX_SCAN_FILES);
    out
}

fn touch_global(path: &Path, bytes: u64) {
    let global = crate::cache::global_cache_dir();
    if let Ok(rel) = path.strip_prefix(&global) {
        crate::cache::touch_activity_now(
            &global,
            &rel.to_string_lossy().replace('\\', "/"),
            bytes,
        );
    }
}

pub fn read_product_file(path: &Path) -> Option<DepProduct> {
    read_product_file_rebased(path, None)
}

pub fn read_product_file_rebased(path: &Path, current_root: Option<&Path>) -> Option<DepProduct> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        PROD_MISSES.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    match crate::depcache::decode_product(&bytes) {
        Some(mut product) => {
            if let Some(current_root) = current_root {
                product.rebase_onto(current_root);
            }
            touch_global(path, bytes.len() as u64);
            PROD_HITS.fetch_add(1, Ordering::Relaxed);
            Some(product)
        }
        None => {
            PROD_MISSES.fetch_add(1, Ordering::Relaxed);
            None
        }
    }
}

fn tmp_path(dest: &Path) -> PathBuf {
    dest.with_extension(format!("tmp-{}", std::process::id()))
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> bool {
    if let Some(parent) = dest.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    let tmp = tmp_path(dest);
    if std::fs::write(&tmp, bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

pub fn mirror_product(product: &DepProduct) -> bool {
    if product.toolchain.is_empty()
        || product.content.is_empty()
        || product.dep_set.is_empty()
        || !exact_pin(&product.kind, &product.version_key)
    {
        return false;
    }
    let dir = match product_dir(
        &product.kind,
        &product.base,
        &product.pkg,
        &product.version_key,
        &product.toolchain,
    ) {
        Some(dir) => dir,
        None => return false,
    };
    let path = match product_file(&dir, &product.dep_set) {
        Some(path) => path,
        None => return false,
    };
    if path.is_file() {
        if std::fs::read(&path)
            .ok()
            .and_then(|bytes| crate::depcache::decode_product(&bytes))
            .is_some()
        {
            return true;
        }
    }
    let encoded =
        crate::depcache::encode_product(&scrub_scratch_edges(product, &std_scaffold_dir()));
    if !write_atomic(&path, &encoded) {
        return false;
    }
    touch_global(&path, encoded.len() as u64);
    write_manifest(&dir, product);
    PROD_POPULATED.fetch_add(1, Ordering::Relaxed);
    true
}

pub fn render_manifest(product: &DepProduct) -> String {
    [
        product.pkg.as_str(),
        product.kind.as_str(),
        product.spec.as_str(),
        product.version_key.as_str(),
        product.toolchain.as_str(),
        product.dep_set.as_str(),
        product.content.as_str(),
        product.base.as_str(),
        product.commit.as_str(),
    ]
    .join("\n")
        + "\n"
}

pub fn write_manifest(dir: &Path, product: &DepProduct) -> bool {
    write_atomic(
        &dir.join(MANIFEST_NAME),
        render_manifest(product).as_bytes(),
    )
}

pub fn manifest_lines(dir: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(dir.join(MANIFEST_NAME)).ok()?;
    let lines: Vec<String> = text.lines().map(|line| line.to_string()).collect();
    if lines.len() != 9 {
        return None;
    }
    Some(lines)
}

pub fn global_object_path(key: &str) -> Option<PathBuf> {
    if !crate::objects::key_ok(key) {
        return None;
    }
    Some(global_objects_root().join(format!("{key}.o")))
}

pub fn read_global_object(key: &str) -> Option<Vec<u8>> {
    let path = global_object_path(key)?;
    let bytes = std::fs::read(&path).ok()?;
    if bytes.len() < 64
        || bytes[0] != 0x7f
        || bytes[1] != b'E'
        || bytes[2] != b'L'
        || bytes[3] != b'F'
    {
        OBJ_MISSES.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    touch_global(&path, bytes.len() as u64);
    OBJ_HITS.fetch_add(1, Ordering::Relaxed);
    Some(bytes)
}

pub fn write_global_object(key: &str, bytes: &[u8]) -> bool {
    match global_object_path(key) {
        Some(path) => {
            let ok = write_atomic(&path, bytes);
            if ok {
                touch_global(&path, bytes.len() as u64);
            }
            ok
        }
        None => false,
    }
}

fn visit_object_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            visit_object_files(&path, out);
        } else if meta.file_type().is_file() && path.extension().is_some_and(|ext| ext == "o") {
            out.push(path);
        }
    }
}

pub fn global_object_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    visit_object_files(&global_objects_root(), &mut out);
    out
}

pub fn global_objects_usage_bytes() -> u64 {
    let mut total = 0u64;
    let mut stack = vec![global_objects_root()];
    while let Some(cur) = stack.pop() {
        let entries = match std::fs::read_dir(&cur) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file()
                && entry.path().extension().is_some_and(|ext| ext == "o")
            {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

pub fn prune_global_objects_lru(keep_bytes: u64) -> u64 {
    let global = crate::cache::global_cache_dir();
    let index = crate::cache::read_activity_index(&global);
    let now_secs = crate::cache::unix_now_secs();
    let mut files: Vec<(u64, u64, PathBuf)> = Vec::new();
    for path in global_object_files() {
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        let age = now_secs.saturating_sub(crate::cache::last_used_secs(&path, &global, &index));
        files.push((age, meta.len(), path));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    let mut freed = 0;
    for (_, len, path) in files {
        if total <= keep_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
            freed += len;
        }
    }
    freed
}

fn visit_product_bins(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            visit_product_bins(&path, out);
        } else if meta.file_type().is_file()
            && path.extension().is_some_and(|ext| ext == PRODUCT_EXT)
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(PRODUCT_PREFIX))
        {
            out.push(path);
        }
    }
}

pub fn product_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    visit_product_bins(&products_root(), &mut out);
    out
}

pub fn products_usage() -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![products_root()];
    while let Some(cur) = stack.pop() {
        let entries = match std::fs::read_dir(&cur) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == PRODUCT_EXT)
                && entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(PRODUCT_PREFIX)
            {
                count += 1;
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (count, bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductStatus {
    pub pkg: String,
    pub kind: String,
    pub version: Option<String>,
    pub present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecompileReport {
    pub projects: usize,
    pub entries: usize,
    pub populated: u64,
    pub failures: Vec<String>,
}

pub fn empty_precompile_report() -> PrecompileReport {
    PrecompileReport { projects: 0, entries: 0, populated: 0, failures: Vec::new() }
}

pub const STD_PRECOMPILE_PROJECT: &str = "std-precompile";
pub const STD_PRECOMPILE_VERSION: &str = "0.0.0";
pub const STD_PRECOMPILE_ENTRY: &str = "<std-precompile>/src/main.rnx";

pub fn std_scaffold_dir() -> PathBuf {
    std::env::temp_dir().join(format!("rnx-std-precompile-{}", std::process::id()))
}

fn stable_edge_path(value: &str, scratch: &Path) -> String {
    if Path::new(value).starts_with(scratch) {
        STD_PRECOMPILE_ENTRY.to_string()
    } else {
        value.to_string()
    }
}

// The scaffold is per-process scratch, and `DepProduct` records edge importer
// paths verbatim, so mirroring a scaffold-built std product embedded the pid in
// `edges[].from` and identical stdlib inputs minted byte-different products on
// every run. Records now carry STD_PRECOMPILE_ENTRY in its place; the scratch
// stays pid-scoped so concurrent precompiles never share it.
fn scrub_scratch_edges<'a>(product: &'a DepProduct, scratch: &Path) -> Cow<'a, DepProduct> {
    let mut changed = false;
    let mut edges: Vec<DepEdge> = Vec::with_capacity(product.edges.len());
    for e in &product.edges {
        let from = stable_edge_path(&e.from, &scratch);
        let target = stable_edge_path(&e.target, &scratch);
        let dep_root = e.dep_root.as_deref().map(|r| stable_edge_path(r, &scratch));
        changed |= from != e.from
            || target != e.target
            || dep_root.as_deref() != e.dep_root.as_deref();
        edges.push(DepEdge {
            from,
            source: e.source.clone(),
            target,
            dep_root,
            meta: e.meta.clone(),
        });
    }
    if !changed {
        return Cow::Borrowed(product);
    }
    Cow::Owned(DepProduct { edges, ..product.clone() })
}

fn pin_tops() -> Vec<String> {
    crate::stdlib_seed::read_std_pin()
        .map(|pin| {
            pin.packages
                .keys()
                .filter_map(|p| p.strip_prefix("@std/").map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn std_scaffold_entry_for(top: &str) -> String {
    format!("import \"@std/{top}\";\nfn Main(): Int {{ return 0; }}\n")
}

fn std_scaffold_entry() -> String {
    let mut out = String::new();
    for top in pin_tops() {
        out.push_str(&format!("import \"@std/{top}\";\n"));
    }
    out.push_str("fn Main(): Int { return 0; }\n");
    out
}

fn label_std_failure(failure: &str, root: &Path, top: &str) -> String {
    let entry = root.join("src").join("main.rnx");
    let labeled = failure.replace(
        &format!("entry `{}`", entry.display()),
        &format!("`@std/{top}`"),
    );
    let root_text = root.to_string_lossy().into_owned();
    labeled.replace(root_text.as_str(), "<std-precompile>")
}

pub fn write_std_scaffold(root: &Path) -> Result<(), String> {
    let mut manifest = format!(
        "export default {{\n    project: {{\n        name: \"{STD_PRECOMPILE_PROJECT}\",\n        version: \"{STD_PRECOMPILE_VERSION}\"\n    }}"
    );
    // Declared deps route @std resolution through the registry path, which
    // records the source overlay dep-product building needs. Ambient imports
    // take the embedded shortcut, record no overlay, and mirror nothing.
    if let Some(pin) = crate::stdlib_seed::read_std_pin()
        && !pin.packages.is_empty()
    {
        manifest.push_str(",\n    dependencies: {\n");
        let mut items = pin.packages.iter().peekable();
        while let Some((pkg, version)) = items.next() {
            manifest.push_str(&format!(
                "        \"{}\": {{ version: \"{}\" }}",
                crate::fetch::json_escape(pkg),
                crate::fetch::json_escape(version)
            ));
            if items.peek().is_some() {
                manifest.push_str(",\n");
            }
        }
        manifest.push_str("\n    }");
    }
    manifest.push_str("\n}\n");
    let entry = root.join("src").join("main.rnx");
    if let Some(parent) = entry.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return Err(format!("cannot create `{}`", parent.display()));
    }
    if std::fs::write(root.join(crate::project::MANIFEST_FILE), &manifest).is_err() {
        return Err(format!(
            "cannot write `{}`",
            root.join(crate::project::MANIFEST_FILE).display()
        ));
    }
    if std::fs::write(&entry, std_scaffold_entry()).is_err() {
        return Err(format!("cannot write `{}`", entry.display()));
    }
    Ok(())
}

pub fn precompile_std() -> Result<PrecompileReport, String> {
    if !crate::depcache::dep_cache_enabled() {
        return Ok(empty_precompile_report());
    }
    if cfg!(target_arch = "wasm32") {
        return Ok(empty_precompile_report());
    }
    match crate::stdlib_seed::read_std_pin() {
        Some(pin) if !pin.packages.is_empty() => {}
        _ => return Err("stdlib cache has no pin file".to_string()),
    }
    let root = std_scaffold_dir();
    let _ = std::fs::remove_dir_all(&root);
    if let Err(e) = write_std_scaffold(&root) {
        let _ = std::fs::remove_dir_all(&root);
        return Err(e);
    }
    let report = precompile_scope(&root);
    let result = if report.entries > 0 {
        Ok(report)
    } else {
        precompile_std_per_top(&root, report)
    };
    let _ = std::fs::remove_dir_all(&root);
    result
}

fn precompile_std_per_top(
    root: &Path,
    combined: PrecompileReport,
) -> Result<PrecompileReport, String> {
    let mut report = PrecompileReport {
        projects: combined.projects,
        entries: 0,
        populated: 0,
        failures: Vec::new(),
    };
    let entry = root.join("src").join("main.rnx");
    for top in pin_tops() {
        if std::fs::write(&entry, std_scaffold_entry_for(&top)).is_err() {
            report
                .failures
                .push(format!("`@std/{top}`: cannot write scaffold entry"));
            continue;
        }
        let one = precompile_scope(root);
        report.entries += one.entries;
        report.populated += one.populated;
        for failure in &one.failures {
            report.failures.push(label_std_failure(failure, root, &top));
        }
    }
    if report.entries == 0 {
        let detail = report
            .failures
            .first()
            .cloned()
            .unwrap_or_else(|| "scaffold entry produced no products".to_string());
        let extra = report.failures.len().saturating_sub(1);
        return Err(if extra > 0 {
            format!(
                "stdlib scaffold entry failed to build against the seeded cache: {detail} (+{extra} more)"
            )
        } else {
            format!("stdlib scaffold entry failed to build against the seeded cache: {detail}")
        });
    }
    Ok(report)
}

pub fn std_products_summary() -> Option<(usize, usize)> {
    let pin = crate::stdlib_seed::read_std_pin()?;
    if pin.packages.is_empty() {
        return None;
    }
    let mut files = 0;
    let mut pkgs = std::collections::BTreeSet::new();
    for path in product_files() {
        let text = path.to_string_lossy().replace('\\', "/");
        if !text.contains("@std/") {
            continue;
        }
        files += 1;
        if let Some(dir) = path.parent()
            && let Some(lines) = manifest_lines(dir)
            && let Some(pkg) = lines.first()
        {
            pkgs.insert(pkg.clone());
        }
    }
    Some((files, pkgs.len()))
}

pub fn precompile_scope(scope_root: &Path) -> PrecompileReport {
    let mut report = PrecompileReport {
        projects: 0,
        entries: 0,
        populated: 0,
        failures: Vec::new(),
    };
    if !crate::depcache::dep_cache_enabled() {
        return report;
    }
    let manifest = match crate::project::load_manifest(scope_root) {
        Ok(Some(manifest)) => manifest,
        _ => return report,
    };
    let mut projects: Vec<(PathBuf, Arc<crate::project::ProjectConfig>)> = Vec::new();
    match manifest.workspace {
        Some(workspace) => {
            let members = match crate::project::resolve_workspace_members(scope_root, &workspace) {
                Ok(members) => members,
                Err(_) => return report,
            };
            let mut names: Vec<&String> = members.keys().collect();
            names.sort();
            for name in names {
                if let Some((root, cfg)) = members.get(name) {
                    projects.push((root.clone(), cfg.clone()));
                }
            }
        }
        None => {
            if let Some(cfg) = manifest.project {
                projects.push((scope_root.to_path_buf(), cfg));
            }
        }
    }
    let populated_before = PROD_POPULATED.load(Ordering::Relaxed);
    for (root, cfg) in &projects {
        report.projects += 1;
        let entry = cfg.main_path(root);
        if !entry.is_file() {
            report
                .failures
                .push(format!("entry `{}` not found", entry.display()));
            continue;
        }
        match crate::modules::ModuleGraph::build(&entry) {
            Ok(_) => report.entries += 1,
            Err(diag) => report
                .failures
                .push(format!("entry `{}`: {diag}", entry.display())),
        }
    }
    report.populated = PROD_POPULATED
        .load(Ordering::Relaxed)
        .saturating_sub(populated_before);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depcache::{KIND_GIT, KIND_SEMVER, KIND_STD};

    fn sample(kind: &str, version: &str) -> DepProduct {
        DepProduct {
            pkg: "@acme/widget".to_string(),
            kind: kind.to_string(),
            spec: "semver:^1.0.0".to_string(),
            version_key: version.to_string(),
            toolchain: "abc123".to_string(),
            dep_set: "d".repeat(64),
            content: "e".repeat(64),
            root: "/tmp/x".to_string(),
            base: "https://example.com".to_string(),
            commit: String::new(),
            files: Vec::new(),
            edges: Vec::new(),
        }
    }

    fn elf(payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x7f, b'E', b'L', b'F'];
        out.resize(64, 0);
        out.extend_from_slice(payload);
        out
    }

    fn mentions(haystack: &[u8], needle: &str) -> bool {
        let needle = needle.as_bytes();
        !needle.is_empty()
            && haystack.len() >= needle.len()
            && haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn layout_matches_registry_conventions() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("playout");
        let dir = product_dir(
            KIND_SEMVER,
            "https://reg.example.com",
            "@acme/widget",
            "1.2.0",
            "tool",
        )
        .expect("layout");
        assert_eq!(
            dir,
            products_root()
                .join(crate::fetch::host_of("https://reg.example.com"))
                .join("@acme/widget")
                .join("1.2.0")
                .join("tool")
        );
        let under = crate::fetch::package_dir_under(
            &products_root(),
            "https://reg.example.com",
            "@acme/widget",
            "1.2.0",
        );
        assert_eq!(under.file_name(), Some(dir.iter().nth_back(1).unwrap()));
        let git = product_dir(KIND_GIT, "", "mydep", "deadbeef", "tool").expect("git layout");
        assert_eq!(git.iter().nth_back(3).unwrap(), GIT_SCOPE);
    }

    #[test]
    fn layout_never_escapes() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pescape");
        assert_eq!(
            product_dir(KIND_SEMVER, "https://x.example", "../../etc", "1.0.0", "t"),
            None
        );
        assert_eq!(
            product_dir(KIND_SEMVER, "https://x.example", "pkg", "../t", "t"),
            None
        );
        assert_eq!(
            product_dir(KIND_SEMVER, "https://x.example", "pkg", "1.0.0", ".."),
            None
        );
        let empty_pkg =
            product_dir(KIND_SEMVER, "https://x.example", "", "1.0.0", "t").expect("fallback");
        assert_eq!(empty_pkg.file_name().unwrap(), "t");
        assert_eq!(empty_pkg.iter().nth_back(2).unwrap(), "pkg");
        assert_eq!(product_dir("path", "", "pkg", "1.0.0", "t"), None);
        assert_eq!(product_dir("workspace", "", "pkg", "1.0.0", "t"), None);
        assert_eq!(product_dir("bogus", "", "pkg", "1.0.0", "t"), None);
    }

    #[test]
    fn exact_pin_gates_floating_ranges() {
        assert!(exact_pin(KIND_SEMVER, "1.2.0"));
        assert!(!exact_pin(KIND_SEMVER, "^1.0.0"));
        assert!(!exact_pin(KIND_SEMVER, "~1.2.0"));
        assert!(!exact_pin(KIND_SEMVER, "*"));
        assert!(!exact_pin(KIND_SEMVER, "latest"));
        assert!(!exact_pin(KIND_SEMVER, ">=1.0.0"));
        assert!(!exact_pin(KIND_SEMVER, ""));
        assert!(exact_pin(KIND_STD, "0.5.1"));
        assert!(!exact_pin(KIND_STD, "^0.5.1"));
        assert!(exact_pin(KIND_GIT, "deadbeef"));
        assert!(!exact_pin(KIND_GIT, ""));
        assert!(!exact_pin("path", "1.0.0"));
    }

    #[test]
    fn mirror_roundtrip_with_manifest() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pmirror");
        reset_stats();
        let product = sample(KIND_SEMVER, "1.2.0");
        assert!(mirror_product(&product));
        let dir = product_dir(KIND_SEMVER, &product.base, &product.pkg, "1.2.0", "abc123").unwrap();
        let files = scan_product_files(&dir);
        assert_eq!(files.len(), 1);
        assert_eq!(read_product_file(&files[0]), Some(product.clone()));
        let lines = manifest_lines(&dir).expect("manifest");
        assert_eq!(lines.len(), 9);
        assert_eq!(lines[0], "@acme/widget");
        assert_eq!(lines[3], "1.2.0");
        assert_eq!(lines[5], "d".repeat(64));
        assert_eq!(stats().2, 1);
        assert!(mirror_product(&product));
        assert_eq!(stats().2, 1);
        let floating = sample(KIND_SEMVER, "^1.0.0");
        assert!(!mirror_product(&floating));
        assert_eq!(stats().2, 1);
    }

    #[test]
    fn read_rebased_onto_current_root_keeps_outside_paths() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("prebase");
        reset_stats();
        let mut product = sample(KIND_SEMVER, "1.2.0");
        product.files = vec![
            crate::depcache::DepFile {
                path: "/tmp/x/src/a.rnx".to_string(),
                bytes: b"a".to_vec(),
            },
            crate::depcache::DepFile {
                path: "/usr/include/stdio.h".to_string(),
                bytes: b"h".to_vec(),
            },
        ];
        product.edges = vec![DepEdge {
            from: "/home/dev/app/src/main.rnx".to_string(),
            source: "./a".to_string(),
            target: "/tmp/x/src/a.rnx".to_string(),
            dep_root: Some("/tmp/x".to_string()),
            meta: Some(("@acme/widget".to_string(), KIND_SEMVER.to_string())),
        }];
        assert!(mirror_product(&product));
        let dir = product_dir(KIND_SEMVER, &product.base, &product.pkg, "1.2.0", "abc123").unwrap();
        let path = scan_product_files(&dir).pop().unwrap();
        assert_eq!(read_product_file_rebased(&path, None), Some(product.clone()));
        let back = read_product_file_rebased(&path, Some(Path::new("/tmp/y"))).expect("decode");
        assert_eq!(back.root, "/tmp/y");
        assert_eq!(back.files[0].path, "/tmp/y/src/a.rnx");
        assert_eq!(back.files[1].path, "/usr/include/stdio.h");
        assert_eq!(back.edges[0].from, "/home/dev/app/src/main.rnx");
        assert_eq!(back.edges[0].target, "/tmp/y/src/a.rnx");
        assert_eq!(back.edges[0].dep_root.as_deref(), Some("/tmp/y"));
        assert_eq!(back.content, product.content);
        assert_eq!(read_product_file(&path), Some(product));
    }

    #[test]
    fn corrupt_entry_falls_back_and_heals() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pheal");
        reset_stats();
        let product = sample(KIND_SEMVER, "1.2.0");
        assert!(mirror_product(&product));
        let dir = product_dir(KIND_SEMVER, &product.base, &product.pkg, "1.2.0", "abc123").unwrap();
        let path = scan_product_files(&dir).pop().unwrap();
        std::fs::write(&path, b"not a product").unwrap();
        assert_eq!(read_product_file(&path), None);
        assert_eq!(stats().1, 1);
        assert!(mirror_product(&product));
        assert_eq!(read_product_file(&path), Some(product));
    }

    #[test]
    fn key_changes_invalidate_by_construction() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pkey");
        reset_stats();
        assert!(mirror_product(&sample(KIND_SEMVER, "1.2.0")));
        let other_toolchain = product_dir(
            KIND_SEMVER,
            "https://example.com",
            "@acme/widget",
            "1.2.0",
            "zzz999",
        )
        .unwrap();
        assert!(scan_product_files(&other_toolchain).is_empty());
        let other_version = product_dir(
            KIND_SEMVER,
            "https://example.com",
            "@acme/widget",
            "2.0.0",
            "abc123",
        )
        .unwrap();
        assert!(scan_product_files(&other_version).is_empty());
        let other_host = product_dir(
            KIND_SEMVER,
            "https://other.example",
            "@acme/widget",
            "1.2.0",
            "abc123",
        )
        .unwrap();
        assert!(scan_product_files(&other_host).is_empty());
    }

    #[test]
    fn global_objects_roundtrip_byte_identical() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pobj");
        reset_stats();
        let bytes = elf(b"object-bytes");
        assert!(write_global_object("release/m/t", &bytes));
        assert_eq!(read_global_object("release/m/t"), Some(bytes.clone()));
        assert_eq!(stats().3, 1);
        assert_eq!(global_object_path("../evil"), None);
        assert!(!write_global_object("../evil", &bytes));
        assert_eq!(read_global_object("../evil"), None);
        let dest = global_object_path("release/m/bad").unwrap();
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"not an object").unwrap();
        assert_eq!(read_global_object("release/m/bad"), None);
        assert_eq!(read_global_object("release/m/missing"), None);
    }

    #[test]
    fn object_lru_accounting() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pobjlru");
        assert!(write_global_object("release/m/one", &elf(b"12345678")));
        assert!(write_global_object(
            "release/m/two",
            &elf(b"1234567890123456")
        ));
        let usage = global_objects_usage_bytes();
        assert_eq!(usage, (64 + 8) + (64 + 16));
        assert_eq!(prune_global_objects_lru(u64::MAX), 0);
        assert_eq!(global_objects_usage_bytes(), usage);
        assert!(prune_global_objects_lru(usage - 1) > 0);
        assert!(global_objects_usage_bytes() <= usage - 1);
    }

    #[test]
    fn miss_path_never_fails() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pmiss");
        reset_stats();
        assert_eq!(
            read_product_file(Path::new("/nonexistent/product-abc.bin")),
            None
        );
        assert!(scan_product_files(Path::new("/nonexistent")).is_empty());
        assert!(product_files().is_empty());
        assert_eq!(products_usage(), (0, 0));
        assert_eq!(global_objects_usage_bytes(), 0);
        assert_eq!(prune_global_objects_lru(0), 0);
        assert_eq!(manifest_lines(Path::new("/nonexistent")), None);
        let odd = sample("path", "1.0.0");
        assert!(!mirror_product(&odd));
        assert_eq!(product_file(Path::new("/x"), ""), None);
    }

    #[test]
    fn scratch_identity_does_not_depend_on_the_process_id() {
        let one = Path::new("/tmp/rnx-std-precompile-1");
        let two = Path::new("/tmp/rnx-std-precompile-2");
        assert_eq!(
            stable_edge_path("/tmp/rnx-std-precompile-1/src/main.rnx", one),
            STD_PRECOMPILE_ENTRY
        );
        assert_eq!(
            stable_edge_path("/tmp/rnx-std-precompile-2/src/main.rnx", two),
            STD_PRECOMPILE_ENTRY,
            "the recorded identity must not carry the scratch pid"
        );
        assert_eq!(
            stable_edge_path("/tmp/rnx-std-precompile-11/src/main.rnx", one),
            "/tmp/rnx-std-precompile-11/src/main.rnx",
            "a pid-shaped neighbour directory is not the scratch root"
        );
        for kept in [
            "/home/dev/app/src/main.rnx",
            "@std/time",
            "",
            "relative/src/main.rnx",
        ] {
            assert_eq!(stable_edge_path(kept, one), kept);
        }
    }

    #[test]
    fn mirrored_products_never_record_the_scratch_path() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pscrub");
        reset_stats();
        let scratch = std_scaffold_dir();
        let mut product = sample(KIND_STD, "1.0.0");
        product.pkg = "@std/time".to_string();
        product.spec = "std".to_string();
        product.base = "https://reg.example.com".to_string();
        product.root = products_root()
            .join("seeded")
            .to_string_lossy()
            .into_owned();
        product.edges = vec![
            DepEdge {
                from: scratch.join("src").join("main.rnx").to_string_lossy().into_owned(),
                source: "@std/time".to_string(),
                target: "@std/time".to_string(),
                dep_root: Some(scratch.join("deps").to_string_lossy().into_owned()),
                meta: Some(("@std/time".to_string(), KIND_STD.to_string())),
            },
            DepEdge {
                from: "/home/dev/app/src/main.rnx".to_string(),
                source: "@std/fs".to_string(),
                target: "@std/fs".to_string(),
                dep_root: None,
                meta: Some(("@std/fs".to_string(), KIND_STD.to_string())),
            },
        ];
        assert!(mirror_product(&product));
        let dir = product_dir(KIND_STD, &product.base, &product.pkg, "1.0.0", "abc123").unwrap();
        let path = scan_product_files(&dir).pop().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let scratch_text = scratch.to_string_lossy().into_owned();
        assert!(
            !mentions(&bytes, &scratch_text),
            "mirrored product still records `{scratch_text}`"
        );
        let back = read_product_file(&path).expect("decode");
        let scrubbed = back
            .edges
            .iter()
            .find(|e| e.source == "@std/time")
            .expect("scaffold edge");
        assert_eq!(scrubbed.from, STD_PRECOMPILE_ENTRY);
        assert_eq!(scrubbed.dep_root.as_deref(), Some(STD_PRECOMPILE_ENTRY));
        assert_eq!(scrubbed.target, "@std/time");
        let kept = back
            .edges
            .iter()
            .find(|e| e.source == "@std/fs")
            .expect("project edge");
        assert_eq!(kept.from, "/home/dev/app/src/main.rnx");
        assert_eq!(kept.dep_root, None);
        assert_eq!(back.root, product.root, "root stays a live path for restore");
    }

    // A scaffold-built std product, shaped exactly as precompile_scope sees it:
    // every std import in the scaffold entry becomes an edge whose `from` is
    // the scratch entry path.
    fn scaffold_product(scratch: &Path) -> DepProduct {
        let mut product = sample(KIND_STD, "1.0.0");
        product.pkg = "@std/time".to_string();
        product.spec = "std".to_string();
        product.base = "https://reg.example.com".to_string();
        product.root = products_root()
            .join("registry")
            .join("@std/time/1.0.0")
            .to_string_lossy()
            .into_owned();
        product.edges = vec![DepEdge {
            from: scratch.join("src").join("main.rnx").to_string_lossy().into_owned(),
            source: "@std/time".to_string(),
            target: "@std/time".to_string(),
            dep_root: None,
            meta: Some(("@std/time".to_string(), KIND_STD.to_string())),
        }];
        product
    }

    #[test]
    fn mirrored_bytes_do_not_depend_on_the_scratch_pid() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pscrubpid");
        let one = Path::new("/tmp/rnx-std-precompile-1");
        let two = Path::new("/tmp/rnx-std-precompile-2");
        let left = crate::depcache::encode_product(&scrub_scratch_edges(&scaffold_product(one), one));
        let right =
            crate::depcache::encode_product(&scrub_scratch_edges(&scaffold_product(two), two));
        assert_eq!(
            left, right,
            "two processes precompiling the same stdlib must mint identical bytes"
        );
        let decoded = crate::depcache::decode_product(&left).expect("decode");
        assert_eq!(decoded.edges[0].from, STD_PRECOMPILE_ENTRY);
        assert!(!mentions(&left, "rnx-std-precompile"));
    }

    #[test]
    fn scrubbed_products_still_change_with_their_inputs() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pscrubkey");
        let scratch = Path::new("/tmp/rnx-std-precompile-7");
        let base = scaffold_product(scratch);
        let mut changed = base.clone();
        changed.content = "f".repeat(64);
        assert_ne!(
            crate::depcache::encode_product(&scrub_scratch_edges(&base, scratch)),
            crate::depcache::encode_product(&scrub_scratch_edges(&changed, scratch)),
            "scrubbing must not freeze a product against real input changes"
        );
        let mut sources = base.clone();
        sources.edges[0].source = "@std/fs".to_string();
        sources.edges[0].target = "@std/fs".to_string();
        assert_ne!(
            crate::depcache::encode_product(&scrub_scratch_edges(&base, scratch)),
            crate::depcache::encode_product(&scrub_scratch_edges(&sources, scratch))
        );
        let cached = crate::depcache::decode_product(
            &crate::depcache::encode_product(&scrub_scratch_edges(&base, scratch)),
        )
        .expect("decode");
        assert_eq!(cached.dep_set, base.dep_set);
        assert_eq!(cached.toolchain, base.toolchain);
        assert_eq!(cached.content, base.content);
    }

    #[test]
    fn global_object_prune_prefers_explicit_activity() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pobjactivity");
        assert!(write_global_object("release/m/one", &elf(b"12345678")));
        assert!(write_global_object("release/m/two", &elf(b"1234567890123456")));
        let global = crate::cache::global_cache_dir();
        std::fs::remove_file(crate::cache::activity_index_path(&global)).unwrap();
        let future = crate::cache::unix_now_secs() + 10_000;
        assert!(crate::cache::touch_activity(
            &global,
            "objects/release/m/one.o",
            72,
            future
        ));
        for key in ["release/m/one", "release/m/two"] {
            let path = global_object_path(key).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000);
            file.set_times(std::fs::FileTimes::new().set_accessed(time).set_modified(time))
                .unwrap();
        }
        assert_eq!(prune_global_objects_lru(72), 80);
        assert_eq!(read_global_object("release/m/one"), Some(elf(b"12345678")));
        assert_eq!(read_global_object("release/m/two"), None);
    }

    #[test]
    fn read_hit_records_activity() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("preadactivity");
        assert!(write_global_object("release/m/one", &elf(b"12345678")));
        let global = crate::cache::global_cache_dir();
        std::fs::remove_file(crate::cache::activity_index_path(&global)).unwrap();
        assert_eq!(
            read_global_object("release/m/one"),
            Some(elf(b"12345678"))
        );
        let index = crate::cache::read_activity_index(&global);
        assert!(index.contains_key("objects/release/m/one.o"));
    }

    #[test]
    fn std_precompile_is_reentrant_and_leaves_no_scratch_behind() {
        let (_guard, _dir) = crate::fetch::testkit::isolate_cache("pscratchgone");
        match precompile_std() {
            Err(reason) => assert!(
                reason.contains("pin"),
                "precompile without a seeded pin fails open with `{reason}`"
            ),
            Ok(report) => assert_eq!(report, empty_precompile_report()),
        }
        assert!(
            !std_scaffold_dir().exists(),
            "the scratch workspace must be removed on both paths"
        );
    }

    #[test]
    fn per_top_failure_names_the_package_not_the_scratch_path() {
        let root = Path::new("/tmp/rnx-std-precompile-42");
        let entry = root.join("src").join("main.rnx");
        let failure = format!(
            "entry `{}`: error[E108]: cannot resolve module `./src/host/clipboard`",
            entry.display()
        );
        let labeled = label_std_failure(&failure, root, "app");
        assert_eq!(
            labeled,
            "`@std/app`: error[E108]: cannot resolve module `./src/host/clipboard`"
        );
        assert!(!labeled.contains("rnx-std-precompile-42"));
    }

    #[test]
    fn single_top_scaffold_imports_only_that_top() {
        assert_eq!(
            std_scaffold_entry_for("time"),
            "import \"@std/time\";\nfn Main(): Int { return 0; }\n"
        );
        let combined = std_scaffold_entry();
        let mut expected = String::new();
        for top in pin_tops() {
            assert!(
                crate::stdlib_seed::std_top_modules().contains(&top),
                "pin top @std/{top} must be a known stdlib top"
            );
            expected.push_str(&format!("import \"@std/{top}\";\n"));
        }
        expected.push_str("fn Main(): Int { return 0; }\n");
        assert_eq!(combined, expected, "combined scaffold must import exactly the pinned tops");
    }
}
