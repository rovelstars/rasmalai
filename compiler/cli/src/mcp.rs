use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, GetPromptRequestParams, GetPromptResponse, GetPromptResult,
    ImageContent, Implementation, ListPromptsResult, ListResourcesResult, PaginatedRequestParams,
    Prompt, PromptArgument, PromptMessage, ProtocolVersion, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, Role, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, RoleServer};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::dev::{DevCommand, HotReport};
use crate::repl::{ReplOut, ReplSession};
use crate::RunOutcome;

const RUN_TIMEOUT: Duration = Duration::from_secs(30);
const JOB_TIMEOUT: Duration = Duration::from_secs(180);
const EVAL_CODE_CAP: usize = 32 * 1024;
const OUTPUT_CAP: u64 = 32 * 1024;
const OUTPUT_MAX: u64 = 256 * 1024;
const DIAG_CAP: usize = 100;
const TEXT_CAP: usize = 8 * 1024;

fn run_timeout() -> Duration {
    std::env::var("RNX_MCP_RUN_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
        .unwrap_or(RUN_TIMEOUT)
}

fn job_timeout() -> Duration {
    std::env::var("RNX_MCP_JOB_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
        .unwrap_or(JOB_TIMEOUT)
}

const INSTRUCTIONS: &str = "You are working with Rasmalai code through the rnx MCP tools.\n\n\
Read `rasmalai://spec/grammar` before writing Rasmalai code, `rasmalai://spec/architecture` for the memory model, `rasmalai://spec/manifest` before touching Project.config, and `rasmalai://spec/packages` before touching locks, downloads, or the cache. `Float` is `f64`; `Float32` and `Float64` are distinct types. The entry point is `fn Main(): Int`.\n\n\
Tool Protocol:\n\
1. Default to `rasmalai_lookup_symbol` for `@std/*` APIs; call it before guessing any signature. Never read the full `rasmalai://stdlib/api.json` catalog first (300 KB+); per-module `rasmalai://stdlib/<module>.json` resources exist for browsing one module.\n\
2. For a downloaded package's guides, use `rasmalai_read_package_docs`: call it without `path` to list the package's markdown docs, then with a relative `path` to read one. The same files are served at `rasmalai://pkg/<name>/docs/<path>`.\n\
3. Validate with `get_diagnostics` (structured JSON, machine-first) or `check` (same verdicts, `pretty: true` for readable output), and always run one of them on generated code before answering. `path` inputs are project-aware: relative imports resolve against the file, so prefer `path` for multi-file projects. `source` snippets are self-contained.\n\
4. `eval_code` persists JIT session state; the first eval pays JIT warmup. Use `:type <expr>` for static types, `:reset` (or `reset: true`) to clear state.\n\
5. `run` caps output (`max_output_bytes`) and enforces a 30 s limit; a timed-out worker blocks further `run`/`build` calls until it exits. `build` and `test` cap output the same way; `build` with `release: true` runs LLVM and is slow.\n\
6. Publishing, dependency mutation, cache writes, and dev-watcher spawning are intentionally unavailable over MCP; use the `rnx` CLI for those.";

const MANUAL_GRAMMAR_FILE: &str = "01-lexicon-and-structure.md";
const MANUAL_ARCHITECTURE_FILE: &str = "11-memory-and-arc.md";
const MANUAL_MANIFEST_FILE: &str = "16-project-and-toolchain.md";
const MANUAL_PACKAGES_FILE: &str = "18-packages-and-registries.md";
const MANUAL_ENV: &str = "RNX_MANUAL_DIR";

fn is_manual_dir(dir: &Path) -> bool {
    dir.join(MANUAL_GRAMMAR_FILE).is_file()
}

fn manual_dir_from_ancestors(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        let candidate = ancestor
            .join("website")
            .join("src")
            .join("content")
            .join("manual");
        if is_manual_dir(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn resolve_manual_dir_with(
    env_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
    vendor_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(dir) = env_dir.filter(|dir| is_manual_dir(dir)) {
        return Some(dir.to_path_buf());
    }
    if let Some(dir) = exe_dir.and_then(manual_dir_from_ancestors) {
        return Some(dir);
    }
    if let Some(dir) = cwd.and_then(manual_dir_from_ancestors) {
        return Some(dir);
    }
    for vendor in vendor_dirs {
        for candidate in [vendor.join("..").join("manual"), vendor.join("manual")] {
            if is_manual_dir(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn seeded_vendor_dirs() -> Vec<PathBuf> {
    let mut vendors: Vec<PathBuf> = Vec::new();
    if let Ok(raw) = std::env::var("RNX_VENDOR_DIR")
        && !raw.trim().is_empty()
    {
        vendors.push(PathBuf::from(raw));
    }
    if let Ok(cwd) = std::env::current_dir() {
        let anchor = frontend::fetch::cache_anchor(&cwd);
        let mut derived: Vec<PathBuf> = Vec::new();
        if let Some(dir) = frontend::fetch::local_override_dir("@std/foundation", &anchor) {
            derived.push(dir);
        }
        if let Some(dir) = frontend::stdvfs::seeded_std_package_dir("@std/foundation") {
            derived.push(dir);
        }
        for dir in derived {
            let mut bases: Vec<PathBuf> = Vec::new();
            if let Some(parent) = dir.parent() {
                if let Some(grandparent) = parent.parent() {
                    bases.push(grandparent.to_path_buf());
                }
                bases.push(parent.to_path_buf());
            }
            bases.push(dir.clone());
            for base in bases {
                if !vendors.contains(&base) {
                    vendors.push(base);
                }
            }
        }
    }
    vendors
}

static MANUAL_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

fn manual_dir() -> Option<&'static Path> {
    MANUAL_DIR
        .get_or_init(|| {
            let env_dir = std::env::var(MANUAL_ENV)
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(PathBuf::from);
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf));
            let cwd = std::env::current_dir().ok();
            resolve_manual_dir_with(
                env_dir.as_deref(),
                exe_dir.as_deref(),
                cwd.as_deref(),
                &seeded_vendor_dirs(),
            )
        })
        .as_deref()
}

fn spec_stub(title: &str) -> String {
    format!(
        "# {title}\n\nNot available locally. Run `rnx download` to seed toolchain docs, set RNX_MANUAL_DIR to a manual directory, or read the online manual. For API signatures use `rasmalai_lookup_symbol`; for package guides use `rasmalai_read_package_docs`.\n"
    )
}

fn spec_text_with_dir(dir: Option<&Path>, title: &str, filename: &str) -> String {
    if let Some(dir) = dir
        && let Ok(text) = std::fs::read_to_string(dir.join(filename))
    {
        return text;
    }
    spec_stub(title)
}

fn spec_text(title: &str, filename: &str) -> String {
    spec_text_with_dir(manual_dir(), title, filename)
}

const RESOURCE_GRAMMAR: &str = "rasmalai://spec/grammar";
const RESOURCE_ARCHITECTURE: &str = "rasmalai://spec/architecture";
const RESOURCE_MANIFEST: &str = "rasmalai://spec/manifest";
const RESOURCE_PACKAGES: &str = "rasmalai://spec/packages";
const RESOURCE_STDLIB_API: &str = "rasmalai://stdlib/api.json";
const RESOURCE_STDLIB_PREFIX: &str = "rasmalai://stdlib/";
const RESOURCE_STDLIB_SUFFIX: &str = ".json";
const RESOURCE_PKG_PREFIX: &str = "rasmalai://pkg/";

static STDLIB_API: OnceLock<Result<serde_json::Value, String>> = OnceLock::new();

const STDLIB_CATALOG_SUBDIR: &str = "mcp";
const STDLIB_CATALOG_FILE: &str = "stdlib-api.json";

fn stdlib_catalog_path() -> PathBuf {
    frontend::cache::global_cache_dir()
        .join(STDLIB_CATALOG_SUBDIR)
        .join(STDLIB_CATALOG_FILE)
}

fn stdlib_module_names(api: &serde_json::Value) -> Vec<String> {
    let empty = Vec::new();
    let modules = api.get("modules").and_then(|m| m.as_array()).unwrap_or(&empty);
    let mut names: Vec<String> = modules
        .iter()
        .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
        .map(|n| n.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn expected_module_names() -> Vec<String> {
    let mut names: Vec<String> = stdlib::MODULES.iter().map(|m| m.to_string()).collect();
    names.sort();
    names
}

fn newest_source_mtime(dir: &Path, newest: &mut Option<std::time::SystemTime>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(ft) if ft.is_dir() => newest_source_mtime(&path, newest),
            Ok(ft) if ft.is_file() => {
                if !path.extension().is_some_and(|e| e == "rnx") {
                    continue;
                }
                if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
                    if newest.is_none_or(|current| modified > current) {
                        *newest = Some(modified);
                    }
                }
            }
            _ => {}
        }
    }
}

fn stdlib_sources_mtime() -> Option<std::time::SystemTime> {
    let cwd = std::env::current_dir().ok()?;
    let anchor = frontend::fetch::cache_anchor(&cwd);
    let mut newest = None;
    let mut tops: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for name in stdlib::MODULES {
        tops.insert(name.split('/').next().unwrap_or(name));
    }
    for top in tops {
        let pkg = format!("@std/{top}");
        let Some(dir) = frontend::fetch::local_override_dir(&pkg, &anchor) else {
            continue;
        };
        newest_source_mtime(&dir, &mut newest);
    }
    newest
}

fn read_stdlib_catalog(path: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(path).ok()?;
    let api: serde_json::Value = serde_json::from_str(&text).ok()?;
    let generated = stdlib_module_names(&api);
    if generated != expected_module_names() {
        return None;
    }
    let modified = path.metadata().and_then(|m| m.modified()).ok();
    if let (Some(sources), Some(modified)) = (stdlib_sources_mtime(), modified)
        && modified < sources
    {
        return None;
    }
    Some(api)
}

fn generate_stdlib_catalog(path: &Path) -> Result<serde_json::Value, String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("stdlib catalog path `{}` has no parent", path.display()))?;
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("cannot create `{}`: {e}", dir.display()))?;
    let mut docs = docgen::collect_stdlib_docs().map_err(|e| {
        format!(
            "cannot generate the stdlib catalog from local sources: {e}; \
             set RNX_STDLIB_API to an explicit api.json path to override"
        )
    })?;
    docs.sort_by(|a, b| a.name.cmp(&b.name));
    let text = docgen::modules_to_json(&docs);
    let api: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("cannot parse generated stdlib catalog: {e}"))?;
    let documented = stdlib_module_names(&api);
    let expected = expected_module_names();
    if documented != expected {
        let missing: Vec<String> = expected
            .iter()
            .filter(|m| !documented.contains(m))
            .cloned()
            .collect();
        return Err(format!(
            "generated stdlib catalog is missing modules [{}]; \
             the stdlib sources are incomplete or stale",
            missing.join(", ")
        ));
    }
    std::fs::write(path, &text)
        .map_err(|e| format!("cannot publish `{}`: {e}", path.display()))?;
    Ok(api)
}

fn load_stdlib_api() -> Result<serde_json::Value, String> {
    if let Some(p) = std::env::var("RNX_STDLIB_API")
        .ok()
        .filter(|p| !p.trim().is_empty())
    {
        let text = std::fs::read_to_string(&p).map_err(|e| format!("cannot read `{p}`: {e}"))?;
        return serde_json::from_str(&text).map_err(|e| format!("cannot parse `{p}`: {e}"));
    }
    let path = stdlib_catalog_path();
    if let Some(api) = read_stdlib_catalog(&path) {
        return Ok(api);
    }
    generate_stdlib_catalog(&path)
}

fn stdlib_api() -> &'static Result<serde_json::Value, String> {
    STDLIB_API.get_or_init(load_stdlib_api)
}

struct SymbolHit<'a> {
    score: u8,
    key: String,
    fqn: String,
    kind: &'static str,
    module: String,
    sig: String,
    docs: &'a serde_json::Value,
}

fn ascii_ci_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn ci_contains(hay: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.len() > hay.len() {
        return false;
    }
    hay.windows(needle_lower.len()).any(|w| ascii_ci_eq(w, needle_lower))
}

fn name_score(name: &str, q: &str) -> u8 {
    if name.is_ascii() {
        let n = name.as_bytes();
        let qb = q.as_bytes();
        if ascii_ci_eq(n, qb) {
            3
        } else if qb.len() <= n.len() && ascii_ci_eq(&n[..qb.len()], qb) {
            2
        } else if ci_contains(n, qb) {
            1
        } else {
            0
        }
    } else {
        let n = name.to_lowercase();
        if n == q {
            3
        } else if n.starts_with(q) {
            2
        } else if n.contains(q) {
            1
        } else {
            0
        }
    }
}

fn concat_prefix(ab: &[u8], bb: &[u8], qb: &[u8]) -> bool {
    if qb.len() <= ab.len() {
        return ascii_ci_eq(&ab[..qb.len()], qb);
    }
    if !ascii_ci_eq(ab, &qb[..ab.len()]) {
        return false;
    }
    if qb.len() == ab.len() + 1 {
        return qb[ab.len()] == b'.';
    }
    let rem = qb.len() - ab.len() - 1;
    qb[ab.len()] == b'.' && rem <= bb.len() && ascii_ci_eq(&bb[..rem], &qb[ab.len() + 1..])
}

fn crosses_dot(ab: &[u8], bb: &[u8], qb: &[u8]) -> bool {
    for i in 0..qb.len() {
        if qb[i] != b'.' {
            continue;
        }
        let head = &qb[..i];
        let tail = &qb[i + 1..];
        let head_ok = head.is_empty()
            || (ab.len() >= head.len() && ascii_ci_eq(&ab[ab.len() - head.len()..], head));
        let tail_ok = tail.is_empty()
            || (bb.len() >= tail.len() && ascii_ci_eq(&bb[..tail.len()], tail));
        if head_ok && tail_ok {
            return true;
        }
    }
    false
}

fn dotted_score(a: &str, b: &str, q: &str) -> u8 {
    if !(a.is_ascii() && b.is_ascii() && q.is_ascii()) {
        return name_score(&format!("{a}.{b}"), q);
    }
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let qb = q.as_bytes();
    let total = ab.len() + 1 + bb.len();
    if total == qb.len() && concat_prefix(ab, bb, qb) {
        3
    } else if qb.len() <= total && concat_prefix(ab, bb, qb) {
        2
    } else if ci_contains(ab, qb) || ci_contains(bb, qb) || crosses_dot(ab, bb, qb) {
        1
    } else {
        0
    }
}

fn doc_text_of(docs: &serde_json::Value) -> &str {
    docs.get("description").and_then(|d| d.as_str()).unwrap_or("")
}

fn doc_matches(docs: &serde_json::Value, q: &str) -> bool {
    let text = docs.get("description").and_then(|d| d.as_str()).unwrap_or("");
    if text.is_ascii() && q.is_ascii() {
        ci_contains(text.as_bytes(), q.as_bytes())
    } else {
        text.to_lowercase().contains(q)
    }
}

fn lookup_symbol(api: &serde_json::Value, query: &str, module: Option<&str>, limit: usize) -> String {
    let q = query.to_lowercase();
    let want_module = module.map(|m| {
        let m = m.strip_prefix("@std/").unwrap_or(m);
        m.strip_prefix("@std").unwrap_or(m).to_string()
    });
    let mut hits: Vec<SymbolHit<'_>> = Vec::new();
    fn push<'a>(
        hits: &mut Vec<SymbolHit<'a>>,
        score: u8,
        fqn: String,
        kind: &'static str,
        module: &str,
        sig: &str,
        docs: &'a serde_json::Value,
    ) {
        if score > 0 {
            let key = format!("## `{fqn}` ({kind}, @{module})\n{sig}\n");
            hits.push(SymbolHit {
                score,
                key,
                fqn,
                kind,
                module: module.to_string(),
                sig: sig.to_string(),
                docs,
            });
        }
    }
    let example_block = |docs: &serde_json::Value| -> String {
        docs.get("tags")
            .and_then(|t| t.as_array())
            .map(|tags| {
                tags.iter()
                    .filter(|t| t.get("kind").and_then(|k| k.as_str()) == Some("example"))
                    .filter_map(|t| t.get("text").and_then(|x| x.as_str()))
                    .map(|x| format!("```rasmalai\n{x}\n```"))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    let render = |fqn: &str, kind: &str, module: &str, sig: &str, docs: &serde_json::Value| -> String {
        let mut out = format!("## `{fqn}` ({kind}, @{module})\n");
        if !sig.is_empty() {
            out.push_str(&format!("`{sig}`\n"));
        }
        let desc = doc_text_of(docs);
        if !desc.is_empty() {
            out.push_str(&format!("{desc}\n"));
        }
        let ex = example_block(docs);
        if !ex.is_empty() {
            out.push_str(&format!("{ex}\n"));
        }
        out
    };
    let empty = Vec::new();
    let modules = api.get("modules").and_then(|m| m.as_array()).unwrap_or(&empty);
    for m in modules {
        let mod_name = m.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if want_module.as_deref().is_some_and(|want| mod_name != want) {
            continue;
        }
        let module_path = format!("std/{mod_name}");
        for c in m.get("classes").and_then(|c| c.as_array()).unwrap_or(&empty) {
            let cls = c.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let docs = c.get("docs").unwrap_or(&serde_json::Value::Null);
            let fqn = cls.to_string();
            let mut score = name_score(cls, &q).max(dotted_score(mod_name, cls, &q));
            if doc_matches(docs, &q) {
                score = score.max(1);
            }
            if score > 0 {
                let init = c.get("init").and_then(|i| i.as_str()).unwrap_or("");
                push(&mut hits, score, fqn, "class", &module_path, init, docs);
            }
            for f in c.get("fields").and_then(|f| f.as_array()).unwrap_or(&empty) {
                let fname = f.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let score = name_score(fname, &q).max(dotted_score(cls, fname, &q));
                if score > 0 {
                    let ty = f.get("ty").and_then(|t| t.as_str()).unwrap_or("");
                    let fdocs = f.get("docs").unwrap_or(&serde_json::Value::Null);
                    push(&mut hits, score, format!("{cls}.{fname}"), "field", &module_path, &format!("{fname}: {ty}"), fdocs);
                }
            }
            for meth in c.get("methods").and_then(|x| x.as_array()).unwrap_or(&empty) {
                let mname = meth.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let mdocs = meth.get("docs").unwrap_or(&serde_json::Value::Null);
                let mut score = name_score(mname, &q).max(dotted_score(cls, mname, &q));
                if doc_matches(mdocs, &q) {
                    score = score.max(1);
                }
                if score > 0 {
                    let sig = meth.get("sig").and_then(|s| s.as_str()).unwrap_or("");
                    push(&mut hits, score, format!("{cls}.{mname}"), "method", &module_path, sig, mdocs);
                }
            }
        }
        for f in m.get("functions").and_then(|f| f.as_array()).unwrap_or(&empty) {
            let fname = f.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let fdocs = f.get("docs").unwrap_or(&serde_json::Value::Null);
            let mut score = name_score(fname, &q);
            if doc_matches(fdocs, &q) {
                score = score.max(1);
            }
            if score > 0 {
                let sig = f.get("sig").and_then(|s| s.as_str()).unwrap_or("");
                push(&mut hits, score, fname.to_string(), "function", &module_path, sig, fdocs);
            }
        }
        for e in m.get("enums").and_then(|e| e.as_array()).unwrap_or(&empty) {
            let ename = e.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let edocs = e.get("docs").unwrap_or(&serde_json::Value::Null);
            let escore = name_score(ename, &q);
            if escore > 0 {
                push(&mut hits, escore, ename.to_string(), "enum", &module_path, "", edocs);
            }
            for v in e.get("variants").and_then(|v| v.as_array()).unwrap_or(&empty) {
                let vname = v.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let score = name_score(vname, &q).max(dotted_score(ename, vname, &q));
                if score > 0 {
                    let vdocs = v.get("docs").unwrap_or(&serde_json::Value::Null);
                    push(&mut hits, score, format!("{ename}.{vname}"), "enum variant", &module_path, "", vdocs);
                }
            }
        }
        for k in m.get("constants").and_then(|c| c.as_array()).unwrap_or(&empty) {
            let kname = k.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let kscore = name_score(kname, &q);
            if kscore > 0 {
                let kdocs = k.get("docs").unwrap_or(&serde_json::Value::Null);
                let sig = k.get("sig").and_then(|s| s.as_str()).unwrap_or("");
                push(&mut hits, kscore, kname.to_string(), "constant", &module_path, sig, kdocs);
            }
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.key.cmp(&b.key)));
    hits.truncate(limit.max(1));
    if hits.is_empty() {
        let available: Vec<&str> = modules
            .iter()
            .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
            .collect();
        return format!(
            "no symbols matching `{query}`{}. available modules: {}",
            match module {
                Some(m) => format!(" in `{m}`"),
                None => String::new(),
            },
            available.join(", ")
        );
    }
    let total = hits.len();
    let mut out = format!("{total} match(es) for `{query}`:\n\n");
    out.push_str(
        &hits
            .into_iter()
            .map(|h| render(&h.fqn, h.kind, &h.module, &h.sig, h.docs))
            .collect::<Vec<_>>()
            .join("\n---\n"),
    );
    out
}

fn cache_status_payload(global: &Path, project: &Path, reconcile: bool, now_secs: u64) -> String {
    let policy = frontend::cache::CachePolicy::from_env_for_dir(global);
    let (usage, source, generated) = frontend::cache::global_cache_usage_cached(
        global,
        reconcile,
        policy.snapshot_ttl_secs,
        now_secs,
    );
    let products = usage
        .buckets
        .get(frontend::products::PRODUCTS_DIR)
        .cloned()
        .unwrap_or_default();
    let store = global.join("store");
    let store_bytes = usage
        .buckets
        .get("store")
        .map(|bucket| bucket.all_bytes)
        .unwrap_or(0);
    let project_cache = frontend::cache::project_cache_dir(project);
    serde_json::json!({
        "status": "ok",
        "global": {
            "path": global.display().to_string(),
            "bytes": usage.bin_bytes,
        },
        "store": {
            "path": store.display().to_string(),
            "bytes": store_bytes,
        },
        "products": { "files": products.product_files, "bytes": products.product_bytes },
        "project": {
            "root": project.display().to_string(),
            "cache": project_cache.display().to_string(),
            "bytes": frontend::cache::cache_usage_bytes(&project_cache),
        },
        "snapshot": {
            "source": match source {
                frontend::cache::SnapshotSource::Snapshot => "snapshot",
                frontend::cache::SnapshotSource::Scan => "scan",
            },
            "generated_at_secs": generated,
            "age_secs": now_secs.saturating_sub(generated),
            "reconcile": reconcile,
        },
    })
    .to_string()
}

fn truncate_text(text: &str, cap: usize) -> (String, bool) {
    if text.len() <= cap {
        return (text.to_string(), false);
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (format!("{}... [truncated {} of {} bytes]", &text[..end], text.len() - end, text.len()), true)
}

fn span_view(
    index: &diagnostics::LineIndex,
    src: &str,
    span: Option<diagnostics::Span>,
) -> (usize, usize, usize, usize, String) {
    let Some(span) = span else {
        return (0, 0, 0, 0, String::new());
    };
    let (line, col) = index.line_col(src, span.start);
    let (end_line, end_col) = index.line_col(src, span.end);
    let excerpt = index
        .line_at(src, line)
        .unwrap_or("")
        .chars()
        .take(240)
        .collect::<String>();
    (line, col, end_line, end_col, excerpt)
}

fn snippet_diag(
    index: &diagnostics::LineIndex,
    src: &str,
    d: &diagnostics::Diagnostic,
    severity: &str,
) -> serde_json::Value {
    let (line, col, end_line, end_col, excerpt) = span_view(index, src, d.span);
    let mut item = serde_json::json!({
        "code": d.code.as_str(),
        "severity": severity,
        "message": d.message,
        "line": line,
        "col": col,
        "end_line": end_line,
        "end_col": end_col,
        "excerpt": excerpt,
    });
    if let Some(hint) = d.hint.as_ref() {
        item["hint"] = serde_json::Value::String(hint.clone());
    }
    item
}

fn cap_items(mut items: Vec<serde_json::Value>) -> (Vec<serde_json::Value>, usize) {
    if items.len() <= DIAG_CAP {
        return (items, 0);
    }
    let dropped = items.len() - DIAG_CAP;
    items.truncate(DIAG_CAP);
    (items, dropped)
}

fn snippet_envelope(src: &str, report: &crate::CheckReport) -> String {
    let line_index = diagnostics::LineIndex::new(src);
    let errors: Vec<serde_json::Value> = report
        .errors
        .iter()
        .map(|d| snippet_diag(&line_index, src, d, "error"))
        .collect();
    let warnings: Vec<serde_json::Value> = report
        .warnings
        .iter()
        .map(|d| snippet_diag(&line_index, src, d, "warning"))
        .collect();
    let (errors, dropped_errors) = cap_items(errors);
    let (warnings, dropped_warnings) = cap_items(warnings);
    let status = if errors.is_empty() { "ok" } else { "error" };
    serde_json::json!({
        "status": status,
        "errors": errors,
        "warnings": warnings,
        "dropped_errors": dropped_errors,
        "dropped_warnings": dropped_warnings,
    })
    .to_string()
}

fn reshape_cli_json(stdout: &str) -> String {
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(stdout);
    let Ok(items) = parsed else {
        let (text, _) = truncate_text(stdout, TEXT_CAP);
        return serde_json::json!({ "status": "error", "errors": [], "warnings": [], "raw": text }).to_string();
    };
    let empty = Vec::new();
    let list = items.as_array().unwrap_or(&empty);
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for item in list {
        let severity = item.get("severity").and_then(|s| s.as_str()).unwrap_or("error");
        if severity == "warning" {
            warnings.push(item.clone());
        } else {
            errors.push(item.clone());
        }
    }
    let (errors, dropped_errors) = cap_items(errors);
    let (warnings, dropped_warnings) = cap_items(warnings);
    let status = if errors.is_empty() { "ok" } else { "error" };
    serde_json::json!({
        "status": status,
        "errors": errors,
        "warnings": warnings,
        "dropped_errors": dropped_errors,
        "dropped_warnings": dropped_warnings,
    })
    .to_string()
}

async fn blocking_task<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("background task failed: {e}"))
}

async fn check_path_envelope(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err(format!("cannot check `{}`: no such file or directory", path.display()));
    }
    let owned = path.to_path_buf();
    let outcome = blocking_task(move || {
        crate::check::run_check(std::slice::from_ref(&owned), None, true, false, true)
    })
    .await?;
    if outcome.stdout.trim().is_empty() {
        let (text, _) = truncate_text(&outcome.stderr, TEXT_CAP);
        return Err(format!("check produced no JSON for `{}`: {text}", path.display()));
    }
    Ok(reshape_cli_json(&outcome.stdout))
}

async fn check_path_pretty(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err(format!("cannot check `{}`: no such file or directory", path.display()));
    }
    let owned = path.to_path_buf();
    blocking_task(move || {
        let report = crate::check_files(&owned.to_string_lossy());
        if report.errors.is_empty() && report.warnings.is_empty() {
            return Ok("ok: no errors, no warnings".to_string());
        }
        let theme = diagnostics::theme::AuraTheme::plain();
        let failure = crate::report::CompileFailure {
            diags: report.errors.clone(),
            snapshot: report.snapshot.clone(),
            sources: match &report.snapshot {
                Some(snap) => snap
                    .files
                    .iter()
                    .map(|(path, _)| (path.clone(), std::fs::read_to_string(path).unwrap_or_default()))
                    .collect(),
                None => Vec::new(),
            },
        };
        let mut out = crate::report::render_compile_failure(&theme, &owned, &failure);
        for w in &report.warnings {
            out.push_str(&format!("warning[{}]: {}\n", w.code.as_str(), w.message));
        }
        Ok(out)
    })
    .await?
}

fn render_snippet_pretty(src: &str, report: &crate::CheckReport) -> String {
    if report.errors.is_empty() && report.warnings.is_empty() {
        return "ok: no errors, no warnings".to_string();
    }
    static PRETTY_COUNTER: AtomicUsize = AtomicUsize::new(0);
    let tmp = std::env::temp_dir().join(format!(
        "rnx-mcp-check-{}-{}.rnx",
        std::process::id(),
        PRETTY_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    if std::fs::write(&tmp, src).is_err() {
        return snippet_envelope(src, report);
    }
    let theme = diagnostics::theme::AuraTheme::plain();
    let failure = crate::report::CompileFailure {
        diags: report.errors.clone(),
        snapshot: report.snapshot.clone(),
        sources: match &report.snapshot {
            Some(snap) => snap
                .files
                .iter()
                .map(|(p, _)| {
                    let text = if *p == snap.root {
                        src.to_string()
                    } else {
                        std::fs::read_to_string(p).unwrap_or_default()
                    };
                    (p.clone(), text)
                })
                .collect(),
            None => Vec::new(),
        },
    };
    let mut out = crate::report::render_compile_failure(&theme, &tmp, &failure);
    for w in &report.warnings {
        out.push_str(&format!("warning[{}]: {}\n", w.code.as_str(), w.message));
    }
    let _ = std::fs::remove_file(&tmp);
    out
}

#[derive(Default)]
struct ExecSlot {
    active: AtomicUsize,
    abandoned: AtomicUsize,
}

struct ExecGuard {
    slot: Arc<ExecSlot>,
    detached: bool,
}

impl ExecSlot {
    fn try_begin(self: &Arc<Self>) -> Result<ExecGuard, String> {
        if self.active.load(Ordering::SeqCst) > 0 {
            return Err("another run or build is still executing; wait for it to finish before starting a new one".to_string());
        }
        self.active.store(1, Ordering::SeqCst);
        Ok(ExecGuard { slot: Arc::clone(self), detached: false })
    }

    fn abandoned(&self) -> usize {
        self.abandoned.load(Ordering::SeqCst)
    }
}

impl Drop for ExecGuard {
    fn drop(&mut self) {
        if !self.detached {
            self.slot.active.store(0, Ordering::SeqCst);
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CheckInput {
    /// Rasmalai source text. Exactly one of `source` or `path` is required.
    source: Option<String>,
    /// Path to a `.rnx` file or project directory, resolved project-aware (relative imports work).
    path: Option<String>,
    /// Return human-readable diagnostics instead of the default structured JSON.
    pretty: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RunInput {
    /// Rasmalai source text. Exactly one of `source` or `path` is required.
    source: Option<String>,
    /// Path to a `.rnx` file, run project-aware (relative imports resolve against the file).
    path: Option<String>,
    /// Entry function name. Defaults to `Main`.
    entry: Option<String>,
    /// Cap on captured stdout plus the return value, in bytes. Defaults to 32768, max 262144.
    max_output_bytes: Option<u64>,
    /// Return the legacy human-readable rendering instead of the default structured JSON.
    pretty: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct UiDriveInput {
    /// Path to the app entry file (`.rnx`), resolved project-aware.
    path: String,
    /// Semicolon-separated UI steps, e.g. `press:button:Add;wait:2;assert:button:Add`.
    steps: String,
    /// Kill the app after this many seconds. Defaults to the shared run timeout.
    timeout_secs: Option<u64>,
    /// Baseline PNG to compare against the last `shot:` step.
    golden: Option<String>,
    /// Per-channel difference allowed when comparing against `golden` (0-255).
    golden_tolerance: Option<u32>,
    /// Fraction of pixels allowed to differ, from 0.0 to 1.0.
    golden_max_diff_ratio: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct FmtInput {
    /// Rasmalai source text. Exactly one of `source` or `path` is required.
    source: Option<String>,
    /// Path to a `.rnx` file or directory. Default mode rewrites files in place.
    path: Option<String>,
    /// Report whether files are formatted without writing anything.
    check: Option<bool>,
    /// Show a unified diff instead of writing (path mode only).
    diff: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ExplainInput {
    /// Diagnostic code such as `E108`, `E303`, or `W104` (case-insensitive).
    code: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LookupInput {
    /// Symbol or keyword to search (e.g. `ByteBuffer`, `AtomicInt`, `File.read`, `Process`).
    query: String,
    /// Optional standard module filter (e.g. `@std/bytes`, `@std/sync`).
    module: Option<String>,
    /// Max matches to return (1-20, default 8). Keep small to save tokens.
    limit: Option<u8>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AuditInput {
    /// Path to the package directory to analyze. Defaults to the current project directory.
    path: Option<String>,
    /// Include the license graph report (like `rnx audit --licenses`).
    licenses: Option<bool>,
    /// Deny these SPDX license ids (like `rnx audit --deny-license`).
    deny_licenses: Option<Vec<String>>,
    /// Return the minimal publishing manifest instead of the audit (like `--export-manifest`).
    export_manifest: Option<bool>,
    /// Check locked deps against the registry advisory feed (fail-soft offline). Defaults to true.
    include_advisories: Option<bool>,
    /// Registry URL for advisories (or RNX_REGISTRY). Defaults to the toolchain default.
    registry: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct BuildInput {
    /// Rasmalai source text. Exactly one of `source` or `path` is required.
    source: Option<String>,
    /// Path to a `.rnx` entry file, built project-aware (relative imports resolve against the file).
    path: Option<String>,
    /// Entry function name. Defaults to `Main`.
    entry: Option<String>,
    /// Release mode (LLVM -O3, stripped). Slow; explicit opt-in only.
    release: Option<bool>,
    /// Optimization level, 0 or 1. Defaults to 1.
    opt_level: Option<u8>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct TestInput {
    /// Path to a project directory or `.rnx` entry file. Defaults to the server working directory.
    path: Option<String>,
    /// Run only tests whose names contain this substring.
    filter: Option<String>,
    /// Backend: `interpreter`, `cranelift` (default, matches `rnx test`), or `llvm`.
    backend: Option<String>,
    /// Match the filter as an exact test name.
    exact: Option<bool>,
    /// Reporter forwarded to `rnx test --reporter` (for example `json`).
    reporter: Option<String>,
    /// Per-file timeout in milliseconds forwarded to `rnx test --timeout`.
    timeout_ms: Option<u64>,
    /// Extra attempts for failing files forwarded to `rnx test --retries`.
    retries: Option<usize>,
    /// Cap on captured output, in bytes. Defaults to 32768, max 262144.
    max_output_bytes: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LintInput {
    /// Path to a `.rnx` file, directory, or project. Defaults to the server working directory.
    path: Option<String>,
    /// Workspace member name (like `rnx lint -p`).
    package: Option<String>,
    /// Exit non-zero when any finding exists (still returns the findings).
    deny_warnings: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DocInput {
    /// Path to a project directory. Defaults to the server working directory.
    path: Option<String>,
    /// Workspace member name (like `rnx doc -p`).
    package: Option<String>,
    /// Skip path dependencies (like `rnx doc --no-deps`).
    no_deps: Option<bool>,
    /// Include private items (like `rnx doc --all`).
    include_private: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DoctorInput {
    /// Path used to locate the enclosing project for per-dependency status. Defaults to the server working directory.
    path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CacheInput {
    /// Path used to locate the enclosing project cache. Defaults to the server working directory.
    path: Option<String>,
    /// Force a fresh disk scan instead of the cached snapshot. Defaults to false.
    reconcile: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PackageInput {
    /// Package name (e.g. `httpkit`, `@rovelstars/ui`).
    name: String,
    /// Version requirement (e.g. `^3.45.0`, `*`). Defaults to `*`.
    range: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PackageDocsInput {
    /// Package specifier (e.g. `@std/bytes` or a plain registry name like `httpkit`).
    package: String,
    /// Relative `.md` path inside the package (e.g. `README.md`, `docs/guides/setup.md`). Omit to list the available docs.
    path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct EvalInput {
    /// Rasmalai expression or declaration, evaluated in a persistent JIT session. `:type <expr>` prints the static type; `:reset` clears state.
    code: String,
    /// Clear all session state before evaluating.
    reset: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ReloadInput {
    /// Optional specific file path to re-check. The whole program rebuilds regardless.
    file: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DiagPathInput {
    /// File path to typecheck (project-aware). Exactly one of `path` or `source` is required.
    path: Option<String>,
    /// Rasmalai source text (self-contained snippet). Exactly one of `path` or `source` is required.
    source: Option<String>,
}

#[derive(Clone)]
pub struct DevLink {
    tx: mpsc::Sender<DevCommand>,
}

impl DevLink {
    pub fn new(tx: mpsc::Sender<DevCommand>) -> Self {
        DevLink { tx }
    }
}

#[derive(Clone)]
pub struct RnxMcp {
    session: Arc<Mutex<ReplSession>>,
    dev: Option<DevLink>,
    exec: Arc<ExecSlot>,
    child_env: Vec<(String, String)>,
}

impl RnxMcp {
    pub fn new() -> Self {
        RnxMcp {
            session: Arc::new(Mutex::new(ReplSession::new())),
            dev: None,
            exec: Arc::new(ExecSlot::default()),
            child_env: captured_child_env(),
        }
    }

    pub fn with_dev(link: DevLink) -> Self {
        RnxMcp {
            session: Arc::new(Mutex::new(ReplSession::new())),
            dev: Some(link),
            exec: Arc::new(ExecSlot::default()),
            child_env: captured_child_env(),
        }
    }
}

fn captured_child_env() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for key in [
        "RNX_VENDOR_DIR",
        "RNX_CACHE_HOME",
        "RNX_SYSROOT",
        "PKG_CONFIG_PATH",
        "LD_LIBRARY_PATH",
    ] {
        if let Ok(value) = std::env::var(key) {
            out.push((key.to_string(), value));
        }
    }
    out
}

impl Default for RnxMcp {
    fn default() -> Self {
        Self::new()
    }
}

fn eval_in_session(session: &Mutex<ReplSession>, code: &str, reset: bool) -> (Vec<String>, bool) {
    let mut guard = match session.lock() {
        Ok(g) => g,
        Err(poison) => {
            let mut fresh = ReplSession::new();
            std::mem::swap(&mut *poison.into_inner(), &mut fresh);
            match session.lock() {
                Ok(g) => g,
                Err(_) => return (vec!["repl session unusable; reconnect".to_string()], true),
            }
        }
    };
    if reset {
        *guard = ReplSession::new();
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| guard.eval(code)));
    match outcome {
        Ok(ReplOut::Exit) => (vec!["session persists; use :reset to clear state".to_string()], false),
        Ok(ReplOut::Lines(lines)) => {
            let is_error = lines.iter().any(|l| l.contains("error["));
            (lines, is_error)
        }
        Err(_) => {
            let fresh = ReplSession::new();
            *guard = fresh;
            (
                vec!["eval panicked; session was reset to a clean state".to_string()],
                true,
            )
        }
    }
}

fn text_result(text: String, is_error: bool) -> CallToolResult {
    if is_error {
        CallToolResult::error(vec![ContentBlock::text(text)])
    } else {
        CallToolResult::success(vec![ContentBlock::text(text)])
    }
}

fn output_cap(requested: Option<u64>) -> usize {
    let cap = requested.unwrap_or(OUTPUT_CAP).max(1).min(OUTPUT_MAX);
    cap as usize
}

fn cap_lines(lines: &[String], cap: usize) -> (Vec<String>, bool, usize) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let piece = line.strip_suffix('\n').unwrap_or(line);
        if used + piece.len() + 1 > cap {
            if kept.is_empty() {
                let mut end = cap.min(piece.len());
                while end > 0 && !piece.is_char_boundary(end) {
                    end -= 1;
                }
                kept.push(piece[..end].to_string());
            }
            return (kept, true, lines.len() - index);
        }
        used += piece.len() + 1;
        kept.push(piece.to_string());
    }
    (kept, false, 0)
}

fn run_value_json(
    result: crate::RunResult,
    cap: usize,
    abandoned: usize,
) -> serde_json::Value {
    let (stdout_lines, truncated_stdout, dropped_stdout) = cap_lines(&result.output, cap);
    let (status, value, message) = match &result.outcome {
        RunOutcome::Value(v) => ("value", Some(v.display()), None),
        RunOutcome::Thrown(v) => ("thrown", None, Some(v.display())),
        RunOutcome::Uncaught { message, .. } => ("uncaught", None, Some(message.clone())),
        RunOutcome::Fatal { message, .. } => ("fatal", None, Some(message.clone())),
        RunOutcome::Compile(_) => ("compile_error", None, None),
    };
    let mut out = serde_json::json!({
        "status": status,
        "stdout_lines": stdout_lines,
        "truncated_stdout": truncated_stdout,
        "dropped_stdout_lines": dropped_stdout,
        "abandoned_workers": abandoned,
    });
    if let Some(v) = value {
        let (capped, cut) = truncate_text(&v, cap);
        out["value"] = serde_json::Value::String(capped);
        out["truncated_value"] = serde_json::Value::Bool(cut);
    }
    if status == "compile_error" {
        if let RunOutcome::Compile(failure) = &result.outcome {
            let items: Vec<serde_json::Value> = failure.diags
                .iter()
                .map(|d| {
                    let mut item = serde_json::json!({
                        "code": d.code.as_str(),
                        "severity": "error",
                        "message": d.message,
                    });
                    if let Some(hint) = d.hint.as_ref() {
                        item["hint"] = serde_json::Value::String(hint.clone());
                    }
                    item
                })
                .collect();
            let (items, dropped) = cap_items(items);
            out["errors"] = serde_json::Value::Array(items);
            out["dropped_errors"] = serde_json::Value::from(dropped);
        }
    }
    if let Some(m) = message {
        let (capped, cut) = truncate_text(&m, cap);
        out["message"] = serde_json::Value::String(capped);
        out["truncated_message"] = serde_json::Value::Bool(cut);
    }
    out
}

fn run_pretty(result: crate::RunResult) -> String {
    let mut out: String = result
        .output
        .iter()
        .map(|s| s.strip_suffix('\n').unwrap_or(s))
        .collect::<Vec<_>>()
        .join("\n");
    match result.outcome {
        RunOutcome::Value(v) => {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("=> {}", v.display()));
        }
        RunOutcome::Thrown(v) => {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("thrown: {}", v.display()));
        }
        RunOutcome::Uncaught { message, .. } => {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("Uncaught exception: {message}"));
        }
        RunOutcome::Fatal { message, .. } => {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("fatal: {message}"));
        }
        RunOutcome::Compile(failure) => {
            let theme = diagnostics::theme::AuraTheme::plain();
            out = crate::report::render_compile_failure(&theme, Path::new("input.rnx"), &failure);
        }
    }
    out
}

fn run_snippet(src: String, entry: String, timeout: Duration, slot: Arc<ExecSlot>) -> Result<crate::RunResult, String> {
    let mut guard = slot.try_begin()?;
    let abandoned_handle = Arc::clone(&slot);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = crate::run_source(&src, &entry, Vec::new());
        let _ = tx.send(result);
        abandoned_handle.active.store(0, Ordering::SeqCst);
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => Ok(result),
        Err(_) => {
            slot.abandoned.fetch_add(1, Ordering::SeqCst);
            guard.detached = true;
            let total = slot.abandoned();
            Err(format!(
                "run exceeded the {}s limit and its worker was abandoned ({} abandoned total); \
                wait for the worker to exit before starting another run or build, or restart `rnx mcp`",
                timeout.as_secs(),
                total
            ))
        }
    }
}

fn run_path_program(path: String, entry: String, timeout: Duration, slot: Arc<ExecSlot>) -> Result<crate::RunResult, String> {
    if !Path::new(&path).exists() {
        return Err(format!("cannot run `{path}`: no such file or directory"));
    }
    let mut guard = slot.try_begin()?;
    let abandoned_handle = Arc::clone(&slot);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = crate::run_files(&path, &entry, Vec::new());
        let _ = tx.send(result);
        abandoned_handle.active.store(0, Ordering::SeqCst);
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => Ok(result),
        Err(_) => {
            slot.abandoned.fetch_add(1, Ordering::SeqCst);
            guard.detached = true;
            let total = slot.abandoned();
            Err(format!(
                "run exceeded the {}s limit and its worker was abandoned ({} abandoned total); \
                wait for the worker to exit before starting another run or build, or restart `rnx mcp`",
                timeout.as_secs(),
                total
            ))
        }
    }
}

fn run_ui_script(
    path: &str,
    steps: &str,
    timeout: Duration,
    child_env: &[(String, String)],
) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate rnx binary: {e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("run").arg(path);
    for (key, value) in child_env {
        cmd.env(key, value);
    }
    let mut child = cmd
        .env("RNX_UI_SCRIPT", steps)
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot spawn app worker: {e}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().map_err(|e| format!("cannot poll app worker: {e}"))? {
            Some(_) => break,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(format!(
                        "exit status: timeout\n\napp exceeded the {}s limit and was killed",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("cannot read app output: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let (stdout, stdout_cut) = truncate_text(&stdout, TEXT_CAP);
    let (stderr, stderr_cut) = truncate_text(&stderr, TEXT_CAP);
    let code = output
        .status
        .code()
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".to_string());
    let mut text = format!("exit status: {code}\n\nstdout:\n{stdout}\nstderr:\n{stderr}");
    if stdout_cut || stderr_cut {
        text.push_str("\n[output truncated]");
    }
    Ok(text)
}

struct GoldenReport {
    width: u32,
    height: u32,
    differing: u64,
    total: u64,
    max_delta: u32,
    ratio: f64,
    matched: bool,
}

impl GoldenReport {
    fn render(&self) -> String {
        format!(
            "golden: {} {}x{} differing {}/{} max-delta {} ratio {:.6}",
            if self.matched { "match" } else { "mismatch" },
            self.width,
            self.height,
            self.differing,
            self.total,
            self.max_delta,
            self.ratio
        )
    }
}

fn decode_rgba(path: &str) -> Result<(u32, u32, Vec<u8>), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(
        png::Transformations::EXPAND
            | png::Transformations::STRIP_16
            | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("cannot decode {path}: {e}"))?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| format!("{path}: image is too large to compare"))?;
    let mut buf = vec![0u8; size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("cannot decode {path}: {e}"))?;
    let data = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(data.len() / 3 * 4);
            for px in data.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(data.len() * 2);
            for px in data.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(data.len() * 4);
            for &g in data {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(format!("{path}: indexed PNG was not expanded"));
        }
    };
    Ok((info.width, info.height, rgba))
}

fn compare_png(
    shot: &str,
    golden: &str,
    tolerance: u32,
    max_ratio: f64,
) -> Result<GoldenReport, String> {
    let (sw, sh, sp) = decode_rgba(shot)?;
    let (gw, gh, gp) = decode_rgba(golden)?;
    if sw != gw || sh != gh {
        return Ok(GoldenReport {
            width: sw,
            height: sh,
            differing: 0,
            total: 0,
            max_delta: 255,
            ratio: 1.0,
            matched: false,
        });
    }
    let total = u64::from(sw) * u64::from(sh);
    let mut differing = 0u64;
    let mut max_delta = 0u32;
    for (a, b) in sp.chunks_exact(4).zip(gp.chunks_exact(4)) {
        let mut delta = 0u32;
        for i in 0..4 {
            let d = u32::from(a[i].abs_diff(b[i]));
            if d > delta {
                delta = d;
            }
        }
        if delta > max_delta {
            max_delta = delta;
        }
        if delta > tolerance {
            differing += 1;
        }
    }
    let ratio = if total == 0 {
        0.0
    } else {
        differing as f64 / total as f64
    };
    Ok(GoldenReport {
        width: sw,
        height: sh,
        differing,
        total,
        max_delta,
        ratio,
        matched: ratio <= max_ratio,
    })
}

fn last_shot_path(steps: &str) -> Option<String> {
    let mut found = None;
    for step in steps.split(';') {
        if let Some(path) = step.trim().strip_prefix("shot:") {
            let path = path.trim();
            if !path.is_empty() {
                found = Some(path.to_string());
            }
        }
    }
    found
}

fn read_shot_image(path: &str) -> Option<ImageContent> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    if bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(ImageContent::new(data, "image/png"))
}

#[tool_router]
impl RnxMcp {
    #[tool(
        name = "check",
        description = "Typecheck Rasmalai code project-aware (`path`) or self-contained (`source`). Returns structured JSON `{status, errors[], warnings[]}` with line/col/excerpt spans by default, or readable diagnostics with `pretty: true`. Prefer `get_diagnostics` for machine loops; `check` reports the same verdicts."
    )]
    async fn check(&self, params: Parameters<CheckInput>) -> Result<String, String> {
        let pretty = params.0.pretty.unwrap_or(false);
        match (&params.0.source, &params.0.path) {
            (Some(src), None) => {
                let owned = src.clone();
                let report = blocking_task(move || crate::check_source(&owned)).await?;
                if pretty {
                    Ok(render_snippet_pretty(src, &report))
                } else {
                    Ok(snippet_envelope(src, &report))
                }
            }
            (None, Some(path)) => {
                let p = Path::new(path);
                if pretty {
                    check_path_pretty(p).await
                } else {
                    check_path_envelope(p).await
                }
            }
            (Some(_), Some(_)) => Err("pass exactly one of `source` or `path`".to_string()),
            (None, None) => Err("pass `source` with Rasmalai code or `path` to a `.rnx` file or project directory".to_string()),
        }
    }

    #[tool(
        name = "run",
        description = "Typecheck and execute Rasmalai code in the interpreter (30s limit). `path` runs project-aware so relative imports resolve; `source` must be self-contained. Returns structured JSON `{status, stdout_lines[], value|message, truncated_*}` by default, or the legacy rendering with `pretty: true`. A timed-out worker is abandoned and blocks further runs until it exits."
    )]
    async fn run(&self, params: Parameters<RunInput>) -> Result<String, String> {
        let entry = params.0.entry.clone().unwrap_or_else(|| "Main".to_string());
        let cap = output_cap(params.0.max_output_bytes);
        let pretty = params.0.pretty.unwrap_or(false);
        let timeout = run_timeout();
        let slot = Arc::clone(&self.exec);
        let result = match (&params.0.source, &params.0.path) {
            (Some(src), None) => run_snippet(src.clone(), entry, timeout, slot)?,
            (None, Some(path)) => run_path_program(path.clone(), entry, timeout, slot)?,
            (Some(_), Some(_)) => return Err("pass exactly one of `source` or `path`".to_string()),
            (None, None) => return Err("pass `source` with Rasmalai code or `path` to a `.rnx` file".to_string()),
        };
        let abandoned = self.exec.abandoned();
        if pretty {
            Ok(run_pretty(result))
        } else {
            Ok(run_value_json(result, cap, abandoned).to_string())
        }
    }

    #[tool(
        name = "ui_drive",
        description = "Drive a running app through its UI script transport headless. Runs `rnx run <path>` with `RNX_UI_SCRIPT=<steps>` and returns the exit status plus captured stdout and stderr. Steps are semicolon-separated: press:role:name, click:role:name, focus:role:name, set:role:name:value, inc:role:name:delta, key:role:name:enter|tab|escape|space|up|down|left|right|backspace|home|end, scroll:role:name:dy, fling:role:name:velocity, drag:role:name:dx:dy, wait:N, shot:/path.png, assert:role:name, assertValue:role:name:value, assertChecked:role:name:true|false, assertFocus:role:name, inspect:on|off. When a step writes a PNG, the tool also returns that image as an image content block so an AI client can inspect the frame directly. Pass `golden` with a baseline PNG to run a pixel comparison; the result reports dimensions, differing pixels, and the maximum channel delta."
    )]
    async fn ui_drive(&self, params: Parameters<UiDriveInput>) -> Result<CallToolResult, String> {
        let path = params.0.path.trim().to_string();
        if path.is_empty() {
            return Err("pass `path` to the app entry `.rnx` file".to_string());
        }
        if !Path::new(&path).exists() {
            return Err(format!("cannot run `{path}`: no such file or directory"));
        }
        if params.0.steps.trim().is_empty() {
            return Err("pass `steps` with at least one UI step".to_string());
        }
        let timeout = params
            .0
            .timeout_secs
            .map(|s| Duration::from_secs(s.max(1)))
            .unwrap_or_else(run_timeout);
        let steps = params.0.steps.clone();
        let child_env = self.child_env.clone();
        let shot = last_shot_path(&steps);
        let mut text =
            blocking_task(move || run_ui_script(&path, &steps, timeout, &child_env)).await??;
        let mut content = Vec::new();
        let mut golden_failed = false;
        if let Some(golden) = params.0.golden.as_deref() {
            let Some(shot) = shot.as_deref() else {
                return Err("pass a `shot:` step when comparing against `golden`".to_string());
            };
            let tolerance = params.0.golden_tolerance.unwrap_or(0).min(255);
            let ratio = params.0.golden_max_diff_ratio.unwrap_or(0.0).clamp(0.0, 1.0);
            match compare_png(shot, golden, tolerance, ratio) {
                Ok(report) => {
                    text.push_str("\n\n");
                    text.push_str(&report.render());
                    golden_failed = !report.matched;
                }
                Err(e) => {
                    text.push_str("\n\ngolden: error ");
                    text.push_str(&e);
                    golden_failed = true;
                }
            }
        }
        content.push(ContentBlock::text(text));
        if let Some(shot) = shot {
            if let Some(image) = read_shot_image(&shot) {
                content.push(ContentBlock::Image(image));
            }
        }
        if golden_failed {
            Ok(CallToolResult::error(content))
        } else {
            Ok(CallToolResult::success(content))
        }
    }

    #[tool(
        name = "fmt",
        description = "Format Rasmalai code per the style specification. Snippet mode returns the formatted source (or a formatted/clean verdict with `check: true`). Path mode formats `.rnx` files in place by default; pass `check: true` for a read-only formatted check or `diff: true` for a unified diff."
    )]
    async fn fmt(&self, params: Parameters<FmtInput>) -> Result<String, String> {
        let check = params.0.check.unwrap_or(false);
        let diff = params.0.diff.unwrap_or(false);
        match (&params.0.source, &params.0.path) {
            (Some(src), None) => {
                if diff {
                    return Err("`diff` needs `path`; snippet mode returns the formatted source directly".to_string());
                }
                match frontend::fmt::format_source(src) {
                    Ok(formatted) if formatted == *src => Ok("already formatted".to_string()),
                    Ok(formatted) if check => {
                        let _ = formatted;
                        Ok("needs formatting".to_string())
                    }
                    Ok(formatted) => Ok(formatted),
                    Err(e) => Err(e),
                }
            }
            (None, Some(path)) => {
                let pb = Path::new(path);
                if !pb.exists() {
                    return Err(format!("cannot format `{path}`: no such file or directory"));
                }
                let outcome = crate::fmt::run_fmt(std::slice::from_ref(&pb.to_path_buf()), check, diff);
                let mut text = outcome.stdout;
                text.push_str(&outcome.stderr);
                let (capped, _) = truncate_text(&text, TEXT_CAP);
                if capped.is_empty() {
                    if check {
                        return Ok("already formatted".to_string());
                    }
                    return Ok("formatted".to_string());
                }
                Ok(capped)
            }
            (Some(_), Some(_)) => Err("pass exactly one of `source` or `path`".to_string()),
            (None, None) => Err("pass `source` with Rasmalai code or `path` to a `.rnx` file or directory".to_string()),
        }
    }

    #[tool(
        name = "explain",
        description = "Explain a Rasmalai diagnostic code (E108, E303, W104, ...). Returns the meaning and the fix hint."
    )]
    async fn explain(&self, params: Parameters<ExplainInput>) -> Result<String, String> {
        let code = params.0.code.trim().to_ascii_uppercase();
        match crate::explain(&code) {
            Some((title, fix)) => Ok(format!("{code}: {title}\nfix: {fix}")),
            None => Err(format!("unknown diagnostic code `{}`", params.0.code)),
        }
    }

    #[tool(
        name = "rasmalai_lookup_symbol",
        description = "Search the Rasmalai standard library (@std/*) for classes, methods, functions, interfaces, and types. Returns exact signatures, parameter types, and doc comments. Use this before guessing an @std/* API; it is cheaper than reading the stdlib catalog resource."
    )]
    async fn lookup_symbol(&self, params: Parameters<LookupInput>) -> Result<String, String> {
        let limit = params.0.limit.unwrap_or(8).clamp(1, 20) as usize;
        match stdlib_api() {
            Ok(api) => Ok(lookup_symbol(api, &params.0.query, params.0.module.as_deref(), limit)),
            Err(e) => Err(e.clone()),
        }
    }

    #[tool(
        name = "eval_code",
        description = "Evaluate a Rasmalai expression or declaration in a persistent JIT session (first eval pays JIT warmup). State carries across calls. `:type <expr>` prints the static type, `:reset` clears state (or pass `reset: true`). Code is capped at 32768 bytes to keep sessions responsive."
    )]
    async fn eval_code(&self, params: Parameters<EvalInput>) -> Result<CallToolResult, String> {
        if params.0.code.len() > EVAL_CODE_CAP {
            return Err(format!(
                "code is {} bytes, over the {EVAL_CODE_CAP} byte cap; split it into smaller evals",
                params.0.code.len()
            ));
        }
        let reset = params.0.reset.unwrap_or(false);
        let (lines, is_error) = eval_in_session(&self.session, &params.0.code, reset);
        Ok(text_result(lines.join("\n"), is_error))
    }

    #[tool(
        name = "hot_reload",
        description = "Force delta analysis and hot-swap updated functions in the running `rnx dev --mcp` session. Returns status (swapped, restarted, no_change, error), swapped function names, compile time, and diagnostics. Without an attached dev session it reports status error."
    )]
    async fn hot_reload(&self, params: Parameters<ReloadInput>) -> Result<CallToolResult, String> {
        let link = match &self.dev {
            Some(l) => l.clone(),
            None => {
                let report = HotReport {
                    status: "error".to_string(),
                    swapped_functions: Vec::new(),
                    compile_time_ms: 0,
                    diagnostics: vec![
                        "no dev session attached; start `rnx dev <file> --mcp` to enable hot reloads".to_string(),
                    ],
                };
                let text = serde_json::to_string_pretty(&report).unwrap_or_default();
                return Ok(text_result(text, true));
            }
        };
        let file = params.0.file.map(std::path::PathBuf::from);
        let (tx, rx) = mpsc::channel();
        link.tx
            .send(DevCommand::Rebuild { file, reply: tx })
            .map_err(|_| "dev watcher thread exited".to_string())?;
        match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(report) => {
                let text = serde_json::to_string_pretty(&report).unwrap_or_default();
                Ok(text_result(text, report.status == "error"))
            }
            Err(_) => Ok(text_result(
                "hot reload timed out after 120s".to_string(),
                true,
            )),
        }
    }

    #[tool(
        name = "get_diagnostics",
        description = "Typecheck a file or source string without running it. Returns structured JSON `{status, errors[], warnings[]}` with code, message, byte span, line/col, excerpt, and hint. `path` is project-aware (relative imports resolve); `source` must be self-contained."
    )]
    async fn get_diagnostics(&self, params: Parameters<DiagPathInput>) -> Result<CallToolResult, String> {
        let text = match (&params.0.path, &params.0.source) {
            (Some(path), None) => check_path_envelope(Path::new(path)).await?,
            (None, Some(source)) => {
                let owned = source.clone();
                let report = blocking_task(move || crate::check_source(&owned)).await?;
                snippet_envelope(source, &report)
            }
            (Some(_), Some(_)) => return Err("pass exactly one of `path` or `source`".to_string()),
            (None, None) => return Err("pass `path` to a `.rnx` file or `source` with Rasmalai code".to_string()),
        };
        let is_error = text.contains("\"status\":\"error\"");
        Ok(text_result(text, is_error))
    }

    #[tool(
        name = "version",
        description = "Report the Rasmalai toolchain version served by this MCP server."
    )]
    async fn version(&self) -> Result<String, String> {
        Ok(format!("rnx {}", env!("CARGO_PKG_VERSION")))
    }

    #[tool(
        name = "inspect_package_capabilities",
        description = "Audit a package directory: capability surface (filesystem, network, exec, env, FFI), tier classification, and provenance chains, plus lockfile drift, license graph (`licenses`), and registry advisory verdicts (`include_advisories`, fail-soft offline). Read-only; advisory misses never fail the tool."
    )]
    async fn inspect_package_capabilities(
        &self,
        params: Parameters<AuditInput>,
    ) -> Result<String, String> {
        let dir = match &params.0.path {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?,
        };
        if !dir.exists() {
            return Err(format!("cannot audit `{}`: no such file or directory", dir.display()));
        }
        if params.0.export_manifest.unwrap_or(false) {
            let report = crate::audit::audit_path(&dir).map_err(|e| format!("{e}"))?;
            return Ok(crate::audit::export_manifest(&report));
        }
        let report = crate::audit::audit_path(&dir).map_err(|e| format!("{e}"))?;
        let report_text = crate::audit::report_json(&report);
        let capabilities: serde_json::Value = match serde_json::from_str(&report_text) {
            Ok(value) => value,
            Err(_) => serde_json::Value::String(report_text),
        };
        let drift = crate::audit::lockfile_drift(&dir);
        let denied = crate::audit::parse_deny_licenses(
            &params.0.deny_licenses.unwrap_or_default(),
        );
        for license in &denied {
            if !frontend::license::is_known_spdx(license) {
                return Err(format!("unknown license `{license}` in deny list (expected a known SPDX id)"));
            }
        }
        let want_licenses = params.0.licenses.unwrap_or(false) || !denied.is_empty();
        let (licenses_text, conflicts, denied_hits) = if want_licenses {
            match crate::audit::license_report_for_dir(&dir) {
                Ok(license_report) => {
                    let text = crate::audit::render_license_text(&license_report, &denied);
                    let denied_hits = crate::audit::denied_hits(&license_report, &denied);
                    let conflicts = license_report.conflicts.clone();
                    let (capped, _) = truncate_text(&text, TEXT_CAP);
                    (Some(capped), conflicts, denied_hits)
                }
                Err(e) => return Err(format!("{e}")),
            }
        } else {
            (None, Vec::new(), Vec::new())
        };
        let advisories = if params.0.include_advisories.unwrap_or(true) {
            let base = crate::audit::advisory_registry(params.0.registry.as_deref());
            let dir_owned = dir.clone();
            let verdict = blocking_task(move || crate::audit::audit_advisories(&dir_owned, &base)).await?;
            match verdict {
                crate::audit::AdvisoryCheck::Skipped(note) => {
                    serde_json::json!({ "status": "skipped", "note": note })
                }
                crate::audit::AdvisoryCheck::Rejected(reason) => {
                    serde_json::json!({ "status": "rejected", "note": reason })
                }
                crate::audit::AdvisoryCheck::Done(findings) => {
                    let text = crate::audit::render_advisory_text(&findings);
                    let (capped, _) = truncate_text(&text, TEXT_CAP);
                    serde_json::json!({ "status": "done", "findings": capped })
                }
            }
        } else {
            serde_json::json!({ "status": "disabled" })
        };
        Ok(serde_json::json!({
            "status": "ok",
            "path": dir.display().to_string(),
            "capabilities": capabilities,
            "drift": drift,
            "licenses": licenses_text,
            "denied": denied_hits,
            "conflicts": conflicts,
            "advisories": advisories,
        })
        .to_string())
    }

    #[tool(
        name = "build",
        description = "Typecheck and lower Rasmalai code to an LLVM object (kept in memory; use `rnx build` to link a binary). `path` builds project-aware. Returns `{status, bytes, entry, backend}` JSON. `release: true` runs LLVM -O3 and is slow: explicit opt-in only. Subject to the shared run/build execution slot and a 180s limit."
    )]
    async fn build(&self, params: Parameters<BuildInput>) -> Result<String, String> {
        let entry = params.0.entry.clone().unwrap_or_else(|| "Main".to_string());
        let release = params.0.release.unwrap_or(false);
        let opt_level = params.0.opt_level.unwrap_or(1);
        if opt_level > 1 {
            return Err(format!("bad `opt_level` {opt_level}: expected 0 or 1"));
        }
        let timeout = job_timeout();
        let slot = Arc::clone(&self.exec);
        let mut guard = slot.try_begin()?;
        let (tx, rx) = mpsc::channel();
        match (&params.0.source, &params.0.path) {
            (Some(src), None) => {
                let src = src.clone();
                let worker = Arc::clone(&slot);
                std::thread::spawn(move || {
                    let result = crate::build_object(&src, &entry, release);
                    let _ = tx.send((result.map_err(|e| (e, None)), entry, src));
                    worker.active.store(0, Ordering::SeqCst);
                });
            }
            (None, Some(path)) => {
                let path = path.clone();
                if !Path::new(&path).exists() {
                    return Err(format!("cannot build `{path}`: no such file or directory"));
                }
                let worker = Arc::clone(&slot);
                std::thread::spawn(move || {
                    let result = crate::build_files_cfg(&path, &entry, release, opt_level, None, &crate::CompileConfig::default());
                    let path_buf = Path::new(&path).to_path_buf();
                    let _ = tx.send((result.map_err(|e| (e, Some(path_buf))), entry, String::new()));
                    worker.active.store(0, Ordering::SeqCst);
                });
            }
            (Some(_), Some(_)) => return Err("pass exactly one of `source` or `path`".to_string()),
            (None, None) => return Err("pass `source` with Rasmalai code or `path` to a `.rnx` entry file".to_string()),
        };
        let (result, entry, src) = match rx.recv_timeout(timeout) {
            Ok((result, entry, src)) => (result, entry, src),
            Err(_) => {
                slot.abandoned.fetch_add(1, Ordering::SeqCst);
                guard.detached = true;
                return Err(format!(
                    "build exceeded the {}s limit and its worker was abandoned; wait for the worker to exit before starting another run or build, or restart `rnx mcp`",
                    timeout.as_secs()
                ));
            }
        };
        match result {
            Ok(bytes) => Ok(serde_json::json!({
                "status": "ok",
                "bytes": bytes.len(),
                "entry": entry,
                "backend": if release { "llvm -O3 (release)" } else { "llvm dev" },
                "note": "object kept in memory; use `rnx build` to link a binary",
            })
            .to_string()),
            Err((errs, file)) => {
                let line_index = diagnostics::LineIndex::new(&src);
                let items: Vec<serde_json::Value> = errs
                    .iter()
                    .map(|d| {
                        if file.is_none() && !src.is_empty() {
                            snippet_diag(&line_index, &src, d, "error")
                        } else {
                            let mut item = serde_json::json!({
                                "code": d.code.as_str(),
                                "severity": "error",
                                "message": d.message,
                            });
                            if let Some(path) = d.file.as_ref() {
                                item["file"] = serde_json::Value::String(path.display().to_string());
                            }
                            if let Some(hint) = d.hint.as_ref() {
                                item["hint"] = serde_json::Value::String(hint.clone());
                            }
                            item
                        }
                    })
                    .collect();
                let (items, dropped) = cap_items(items);
                Ok(serde_json::json!({
                    "status": "compile_error",
                    "errors": items,
                    "dropped_errors": dropped,
                })
                .to_string())
            }
        }
    }

    #[tool(
        name = "test",
        description = "Run `test fn` blocks for a project (Cranelift JIT by default, like `rnx test`). `path` selects the project directory or entry file. Returns `{status, code, output}` JSON with capped output. Kills the worker past the 180s limit, so no state leaks."
    )]
    async fn test(&self, params: Parameters<TestInput>) -> Result<String, String> {
        let backend = params.0.backend.clone().unwrap_or_else(|| "cranelift".to_string());
        if !["interpreter", "cranelift", "llvm"].contains(&backend.as_str()) {
            return Err(format!("unknown backend `{backend}`: expected interpreter, cranelift, or llvm"));
        }
        let cap = output_cap(params.0.max_output_bytes);
        let dir = match &params.0.path {
            Some(p) => {
                let pb = Path::new(p);
                if !pb.exists() {
                    return Err(format!("cannot test `{p}`: no such file or directory"));
                }
                if pb.is_file() {
                    pb.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| Path::new(".").to_path_buf())
                } else {
                    pb.to_path_buf()
                }
            }
            None => std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?,
        };
        let exe = std::env::current_exe().map_err(|e| format!("cannot locate rnx binary: {e}"))?;
        let mut args = vec!["--no-color".to_string(), "test".to_string()];
        if let Some(filter) = &params.0.filter {
            args.push(filter.clone());
        }
        args.push("-O".to_string());
        args.push("1".to_string());
        args.push("--backend".to_string());
        args.push(backend);
        if params.0.exact.unwrap_or(false) {
            args.push("--exact".to_string());
        }
        if let Some(reporter) = &params.0.reporter {
            args.push("--reporter".to_string());
            args.push(reporter.clone());
        }
        if let Some(timeout_ms) = params.0.timeout_ms {
            args.push("--timeout".to_string());
            args.push(timeout_ms.to_string());
        }
        if let Some(retries) = params.0.retries {
            args.push("--retries".to_string());
            args.push(retries.to_string());
        }
        let mut child = std::process::Command::new(exe)
            .args(&args)
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot spawn test worker: {e}"))?;
        let deadline = Instant::now() + job_timeout();
        loop {
            match child.try_wait().map_err(|e| format!("cannot poll test worker: {e}"))? {
                Some(_) => break,
                None => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("test exceeded the 180s limit and was killed".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
        let output = child.wait_with_output().map_err(|e| format!("cannot read test output: {e}"))?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        if !output.stderr.is_empty() {
            text.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        let (capped, truncated) = truncate_text(&text, cap);
        let code = output.status.code().unwrap_or(1);
        Ok(serde_json::json!({
            "status": if code == 0 { "pass" } else { "fail" },
            "code": code,
            "output": capped,
            "truncated": truncated,
        })
        .to_string())
    }

    #[tool(
        name = "lint",
        description = "Run the read-only static checks (L001 unused variable, L002 unused parameter, L003 unreachable code, L004 missing docs, L005 empty block) over a file, directory, or project. Returns findings as JSON. Never rewrites files."
    )]
    async fn lint(&self, params: Parameters<LintInput>) -> Result<String, String> {
        let root = match &params.0.path {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?,
        };
        if !root.exists() {
            return Err(format!("cannot lint `{}`: no such file or directory", root.display()));
        }
        let outcome = crate::lint::run_lint(
            std::slice::from_ref(&root),
            params.0.package.as_deref(),
            false,
            true,
            params.0.deny_warnings.unwrap_or(false),
            false,
        );
        if !outcome.stderr.is_empty() && outcome.stdout.trim().is_empty() {
            return Err(outcome.stderr.trim().to_string());
        }
        let parsed: serde_json::Value =
            serde_json::from_str(outcome.stdout.trim()).unwrap_or(serde_json::Value::Null);
        let total = parsed.as_array().map(|a| a.len()).unwrap_or(0);
        let findings = if let Some(arr) = parsed.as_array() {
            let capped: Vec<serde_json::Value> = arr.iter().take(DIAG_CAP).cloned().collect();
            serde_json::Value::Array(capped)
        } else {
            parsed
        };
        Ok(serde_json::json!({
            "status": if total == 0 { "ok" } else { "findings" },
            "code": outcome.code,
            "findings_total": total,
            "findings_dropped": total.saturating_sub(DIAG_CAP),
            "findings": findings,
        })
        .to_string())
    }

    #[tool(
        name = "doc",
        description = "Collect the JSON API docs for a project (like `rnx doc --json`, written under `target/doc`). Returns module names, counts, and a capped preview. Read-only apart from the `target/doc` build artifact."
    )]
    async fn doc(&self, params: Parameters<DocInput>) -> Result<String, String> {
        let dir = match &params.0.path {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?,
        };
        if !dir.exists() {
            return Err(format!("cannot document `{}`: no such file or directory", dir.display()));
        }
        let out_path = crate::generate_docs_json(
            &dir,
            params.0.package.as_deref(),
            params.0.no_deps.unwrap_or(false),
            params.0.include_private.unwrap_or(false),
        )
        .map_err(|e| e.message)?;
        let text = std::fs::read_to_string(&out_path)
            .map_err(|e| format!("cannot read {}: {e}", out_path.display()))?;
        let parsed: serde_json::Value =
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        let modules: &[serde_json::Value] = parsed
            .get("modules")
            .and_then(|m| m.as_array())
            .or_else(|| parsed.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);
        let names: Vec<serde_json::Value> = modules
            .iter()
            .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
            .map(|n| serde_json::Value::String(n.to_string()))
            .collect();
        let (preview, truncated) = truncate_text(&text, TEXT_CAP / 2);
        Ok(serde_json::json!({
            "status": "ok",
            "path": out_path.display().to_string(),
            "bytes": text.len(),
            "module_count": modules.len(),
            "modules": names,
            "preview": preview,
            "preview_truncated": truncated,
        })
        .to_string())
    }

    #[tool(
        name = "doctor",
        description = "Report toolchain cache health without repairing anything: stdlib pin and missing packages, precompiled product status, and per-dependency cached/absent state. Read-only; repair stays on the `rnx doctor --repair-std` CLI."
    )]
    async fn doctor(&self, params: Parameters<DoctorInput>) -> Result<String, String> {
        let cwd = match &params.0.path {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?,
        };
        if !cwd.exists() {
            return Err(format!("cannot diagnose `{}`: no such file or directory", cwd.display()));
        }
        let stdlib = match frontend::stdlib_seed::read_std_pin() {
            None => serde_json::json!({
                "status": "missing",
                "note": "no pin file; run `rnx download` to seed the cache",
            }),
            Some(pin) => {
                let missing = frontend::stdlib_seed::missing_std_packages();
                if missing.is_empty() {
                    let mut status = serde_json::json!({
                        "status": "ok",
                        "packages": pin.packages.len(),
                    });
                    match frontend::products::std_products_summary() {
                        Some((files, pkgs)) => {
                            status["products"] = serde_json::json!({
                                "status": "precompiled",
                                "files": files,
                                "packages": pkgs,
                            });
                        }
                        _ => {
                            status["products"] = serde_json::json!({
                                "status": "absent",
                                "note": "run `rnx download` to precompile them",
                            });
                        }
                    }
                    status
                } else {
                    serde_json::json!({
                        "status": "incomplete",
                        "missing": missing,
                        "note": "run `rnx download` (or `rnx doctor --repair-std`)",
                    })
                }
            }
        };
        let (product_files, product_bytes) = frontend::products::products_usage();
        let root = frontend::project::find_project_root(&cwd).unwrap_or_else(|| cwd.clone());
        let deps: Vec<serde_json::Value> = frontend::modules::product_statuses(&root)
            .iter()
            .map(|s| {
                serde_json::json!({
                    "package": s.pkg,
                    "version": s.version,
                    "present": s.present,
                })
            })
            .collect();
        Ok(serde_json::json!({
            "status": "ok",
            "stdlib": stdlib,
            "products": { "files": product_files, "bytes": product_bytes },
            "product_objects_bytes": frontend::products::global_objects_usage_bytes(),
            "project_root": root.display().to_string(),
            "dependencies": deps,
        })
        .to_string())
    }

    #[tool(
        name = "cache_status",
        description = "Report cache pool sizes (global cache, content-addressed store, products, project cache) without pruning anything. Reads the cached snapshot by default; pass `reconcile: true` to rescan disk. Read-only; pruning stays on the `rnx cache prune` CLI."
    )]
    async fn cache_status(&self, params: Parameters<CacheInput>) -> Result<String, String> {
        let cwd = match &params.0.path {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?,
        };
        let global = frontend::cache::global_cache_dir();
        let project = frontend::project::find_project_root(&cwd).unwrap_or_else(|| cwd.clone());
        Ok(cache_status_payload(
            &global,
            &project,
            params.0.reconcile.unwrap_or(false),
            frontend::cache::unix_now_secs(),
        ))
    }

    #[tool(
        name = "package_resolve",
        description = "Resolve a registry package version from the local cache only (never touches the network). Returns the best cached match for the range plus the full cached version list, so agents can tell `cached` apart from `download-needed` before shelling out to `rnx download`."
    )]
    async fn package_resolve(&self, params: Parameters<PackageInput>) -> Result<String, String> {
        let name = params.0.name.trim().to_string();
        if name.is_empty() {
            return Err("pass a package `name` (e.g. `httpkit`)".to_string());
        }
        let range = params.0.range.unwrap_or_else(|| "*".to_string());
        if !frontend::fetch::is_valid_range(&range) {
            return Err(format!("bad version range `{range}`"));
        }
        let probe = frontend::fetch::probe_cache(&name, &range);
        let download_needed = probe.resolved.is_none();
        Ok(serde_json::json!({
            "status": "ok",
            "name": probe.requested,
            "range": probe.range,
            "resolved": probe.resolved,
            "cached_versions": probe.cached_versions,
            "engine_blocked": probe.engine_blocked,
            "download_needed": download_needed,
            "hint": if download_needed {
                "no cached version satisfies the range; run `rnx download` online to seed the cache"
            } else {
                "a verified cached copy satisfies the range; locked builds stay off the wire"
            },
        })
        .to_string())
    }

    #[tool(
        name = "rasmalai_read_package_docs",
        description = "List or read the markdown docs of a downloaded/resolved package. Without `path`, lists the package's README.md and docs/**/*.md with byte sizes. With a relative `.md` `path`, returns that file's text. Resolves `@std/*` from the stdlib source tree or seeded cache, and other packages from RNX_VENDOR_DIR, the project `.vendor` dir, or the global cache store; never touches the network. The same files are served at `rasmalai://pkg/<name>/docs/<path>`."
    )]
    async fn rasmalai_read_package_docs(
        &self,
        params: Parameters<PackageDocsInput>,
    ) -> Result<String, String> {
        let package = params.0.package.trim().to_string();
        let root = resolve_package_root(&package)?;
        let rel = params
            .0
            .path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        match rel {
            None => {
                let docs: Vec<serde_json::Value> = list_package_docs(&root)
                    .into_iter()
                    .map(|(path, bytes)| serde_json::json!({ "path": path, "bytes": bytes }))
                    .collect();
                Ok(serde_json::json!({
                    "status": "ok",
                    "package": package,
                    "root": root.display().to_string(),
                    "docs": docs,
                })
                .to_string())
            }
            Some(rel) => {
                let text = read_package_doc(&root, &package, rel)?;
                Ok(serde_json::json!({
                    "status": "ok",
                    "package": package,
                    "path": validate_doc_path(rel)?.to_string_lossy().into_owned(),
                    "bytes": text.len(),
                    "text": text,
                })
                .to_string())
            }
        }
    }
}

fn version_key(version: &str) -> (u64, u64, u64, String) {
    let (core, pre) = match version.trim().split_once('-') {
        Some((c, p)) => (c, p.to_string()),
        None => (version.trim(), String::new()),
    };
    let mut nums = core.split('.').map(|s| s.parse::<u64>().unwrap_or(0));
    (
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
        pre,
    )
}

fn resolve_package_root(spec: &str) -> Result<PathBuf, String> {
    let pkg = spec.trim();
    if pkg.is_empty() {
        return Err("pass a package specifier (e.g. `@std/bytes` or `httpkit`)".to_string());
    }
    for seg in pkg.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
            return Err(format!("bad package specifier `{pkg}`"));
        }
    }
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?;
    let anchor = frontend::fetch::cache_anchor(&cwd);
    if let Some(dir) = frontend::fetch::local_override_dir(pkg, &anchor) {
        return Ok(dir);
    }
    if pkg.starts_with("@std/")
        && let Some(dir) = frontend::stdvfs::seeded_std_package_dir(pkg)
    {
        return Ok(dir);
    }
    let mut best: Option<((u64, u64, u64, String), PathBuf)> = None;
    for entry in frontend::fetch::store_have().iter() {
        if entry.full != pkg {
            continue;
        }
        let Some(dir) = frontend::fetch::store_pkg_dir(&entry.integrity) else {
            continue;
        };
        if !dir.join("Project.config").is_file() {
            continue;
        }
        let key = version_key(&entry.version);
        if best.as_ref().is_none_or(|(bk, _)| key > *bk) {
            best = Some((key, dir));
        }
    }
    if let Some((_, dir)) = best {
        return Ok(dir);
    }
    Err(format!(
        "cannot resolve package `{pkg}`: not found under RNX_VENDOR_DIR, the project `.vendor` dir, \
         or the global cache store; run `rnx download` to seed it"
    ))
}

fn validate_doc_path(rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim();
    if rel.is_empty() {
        return Err("pass a relative `.md` path inside the package (e.g. `README.md`)".to_string());
    }
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\\') {
        return Err(format!("bad doc path `{rel}`: absolute paths are not allowed"));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            std::path::Component::Normal(seg) => clean.push(seg),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(format!("bad doc path `{rel}`: `..` escapes are not allowed"));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("bad doc path `{rel}`"));
    }
    let is_md = clean
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md"));
    if !is_md {
        return Err(format!("bad doc path `{rel}`: only `.md` files are served"));
    }
    Ok(clean)
}

fn read_package_doc(root: &Path, package: &str, rel: &str) -> Result<String, String> {
    let clean = validate_doc_path(rel)?;
    let full = root.join(&clean);
    let canon_root = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve package `{package}` root: {e}"))?;
    let canon = full
        .canonicalize()
        .map_err(|e| format!("no doc `{rel}` in package `{package}`: {e}"))?;
    if !canon.starts_with(&canon_root) {
        return Err(format!("bad doc path `{rel}`: escapes the package root"));
    }
    if !canon.is_file() {
        return Err(format!("no doc `{rel}` in package `{package}`"));
    }
    std::fs::read_to_string(&canon).map_err(|e| format!("cannot read doc `{rel}`: {e}"))
}

fn collect_md_docs(dir: &Path, root: &Path, out: &mut Vec<(String, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_md_docs(&path, root, out);
        } else if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            && let Ok(rel) = path.strip_prefix(root)
        {
            let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            out.push((rel.to_string_lossy().replace('\\', "/"), bytes));
        }
    }
}

fn list_package_docs(root: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let readme = root.join("README.md");
    if readme.is_file() {
        let bytes = std::fs::metadata(&readme).map(|m| m.len()).unwrap_or(0);
        out.push(("README.md".to_string(), bytes));
    }
    collect_md_docs(&root.join("docs"), root, &mut out);
    out.sort();
    out.dedup();
    out
}

fn resource_entries() -> Vec<Resource> {
    let mut entries: Vec<(String, String, String)> = vec![
        (RESOURCE_GRAMMAR.to_string(), "Rasmalai grammar".to_string(), "Syntax, types, operators, imports, and control-flow rules.".to_string()),
        (RESOURCE_ARCHITECTURE.to_string(), "Rasmalai architecture".to_string(), "ARC memory model, GenRefs, and systems-language contrasts.".to_string()),
        (RESOURCE_MANIFEST.to_string(), "Project.config manifest".to_string(), "Manifest layout, SemVer deps, and @std imports.".to_string()),
        (RESOURCE_PACKAGES.to_string(), "Package management lifecycle".to_string(), "Add, lock, fetch, download, vendor, doctor, cache, audit, and offline E113 rules.".to_string()),
    ];
    match stdlib_api() {
        Ok(api) => {
            for name in stdlib_module_names(api) {
                entries.push((
                    format!("{RESOURCE_STDLIB_PREFIX}{name}{RESOURCE_STDLIB_SUFFIX}"),
                    format!("@std/{name} API"),
                    format!("Symbol catalog for @std/{name}. Prefer rasmalai_lookup_symbol for single-symbol questions."),
                ));
            }
            entries.push((
                RESOURCE_STDLIB_API.to_string(),
                "Rasmalai stdlib API".to_string(),
                "Complete @std/* symbol catalog as JSON (heavy: prefer rasmalai_lookup_symbol or a per-module resource).".to_string(),
            ));
        }
        Err(_) => {
            entries.push((
                RESOURCE_STDLIB_API.to_string(),
                "Rasmalai stdlib API".to_string(),
                "Complete @std/* symbol catalog as JSON (unavailable: no local stdlib sources and RNX_STDLIB_API is unset).".to_string(),
            ));
        }
    }
    entries
        .into_iter()
        .map(|(uri, name, description)| {
            let mime = if uri.ends_with(".json") {
                "application/json"
            } else {
                "text/markdown"
            };
            Resource::new(uri, name)
                .with_description(description)
                .with_mime_type(mime)
        })
        .collect()
}

fn read_resource_text(uri: &str) -> Result<(String, String), McpError> {
    match uri {
        RESOURCE_GRAMMAR => Ok((
            spec_text("Rasmalai grammar", MANUAL_GRAMMAR_FILE),
            "text/markdown".to_string(),
        )),
        RESOURCE_ARCHITECTURE => Ok((
            spec_text("Rasmalai architecture", MANUAL_ARCHITECTURE_FILE),
            "text/markdown".to_string(),
        )),
        RESOURCE_MANIFEST => Ok((
            spec_text("Project.config manifest", MANUAL_MANIFEST_FILE),
            "text/markdown".to_string(),
        )),
        RESOURCE_PACKAGES => Ok((
            spec_text("Package management lifecycle", MANUAL_PACKAGES_FILE),
            "text/markdown".to_string(),
        )),
        RESOURCE_STDLIB_API => {
            let api = stdlib_api()
                .as_ref()
                .map_err(|e| McpError::internal_error(e.clone(), None))?;
            let text = serde_json::to_string(api)
                .map_err(|e| McpError::internal_error(format!("cannot serialize stdlib catalog: {e}"), None))?;
            Ok((text, "application/json".to_string()))
        }
        _ => {
            if let Some(rest) = uri.strip_prefix(RESOURCE_PKG_PREFIX) {
                let Some((pkg, rel)) = rest.split_once("/docs/") else {
                    return Err(McpError::invalid_params(
                        format!(
                            "package doc URI must look like rasmalai://pkg/<name>/docs/<path>, got `{uri}`"
                        ),
                        None,
                    ));
                };
                if let Err(e) = validate_doc_path(rel) {
                    return Err(McpError::invalid_params(e, None));
                }
                let root = resolve_package_root(pkg).map_err(|e| {
                    McpError::resource_not_found(e, None)
                })?;
                let text = read_package_doc(&root, pkg, rel).map_err(|e| {
                    McpError::resource_not_found(e, None)
                })?;
                return Ok((text, "text/markdown".to_string()));
            }
            if let Some(rest) = uri.strip_prefix(RESOURCE_STDLIB_PREFIX)
                && let Some(module) = rest.strip_suffix(RESOURCE_STDLIB_SUFFIX)
            {
                let api = stdlib_api()
                    .as_ref()
                    .map_err(|e| McpError::internal_error(e.clone(), None))?;
                let empty = Vec::new();
                let modules = api.get("modules").and_then(|m| m.as_array()).unwrap_or(&empty);
                for m in modules {
                    if m.get("name").and_then(|n| n.as_str()) == Some(module) {
                        let shard = serde_json::json!({ "modules": [m] }).to_string();
                        return Ok((shard, "application/json".to_string()));
                    }
                }
                return Err(McpError::resource_not_found(
                    format!("unknown stdlib module `{module}`; list resources or call rasmalai_lookup_symbol"),
                    None,
                ));
            }
            Err(McpError::resource_not_found(format!("unknown resource `{uri}`"), None))
        }
    }
}

fn expert_prompt_text() -> String {
    format!(
        "You are a Rasmalai expert working through the rnx MCP tools.\n\n\
Read `{RESOURCE_GRAMMAR}` before writing Rasmalai code, `{RESOURCE_ARCHITECTURE}` for the memory \
model, `{RESOURCE_MANIFEST}` before touching Project.config, and `{RESOURCE_PACKAGES}` before \
touching locks, downloads, or the cache. `Float` is `f64`; `Float32` and `Float64` are distinct types. Classes are built with `new` (`new Meter(20)`); calling a class directly is E204, while structs and records use direct calls.\n\n\
Modules: each file is a namespace; `public` items import freely between project files. A minimal \
multi-file project looks like this (`src/main.rnx` plus `src/math.rnx`, entry defaults to `src/main.rnx`):\n\n\
```rnx\n// src/math.rnx\nfn double(x: Int): Int {{\n    return x * 2;\n}}\n```\n\n\
```rnx\n// src/main.rnx\nimport {{ double }} from \"./math\";\nimport {{ ByteBuffer }} from \"@std/bytes\";\n\nfn Main(): Int {{\n    return double(21);\n}}\n```\n\n\
Standard library: never guess an `@std/*` signature: call `rasmalai_lookup_symbol` first (it is \
cheaper than reading any catalog resource), and browse one module at a time with \
`rasmalai://stdlib/<module>.json` instead of the full 300 KB+ `rasmalai://stdlib/api.json` catalog. \
For a downloaded package's guides, use `rasmalai_read_package_docs` (list first, then read a relative \
`path`; the same files are at `rasmalai://pkg/<name>/docs/<path>`).\n\n\
Loop: validate with `get_diagnostics` (structured JSON, machine-first) or `check` (`pretty: true` for \
readable output), execute with `run`, lint with `lint`, test with `test`, lower with `build`. \
Prefer `path` inputs for project files so relative imports resolve; `source` snippets must be \
self-contained. Always run `check` on generated code before answering. In `eval_code`, `:type <expr>` \
prints the static type and `:reset` (or `reset: true`) clears the session."
    )
}

fn convert_prompt_text(source_language: &str, code: &str) -> String {
    format!(
        "Translate the following {source_language} code into idiomatic Rasmalai.\n\n\
Read `{RESOURCE_GRAMMAR}` before writing Rasmalai code and `{RESOURCE_ARCHITECTURE}` for the memory \
model. Construct classes with `new Class(...)` (a direct class call is E204); structs and records use direct calls. Map the source language's concurrency to `@std/sync` threadpool, mutex, or barrier APIs after \
confirming signatures with `rasmalai_lookup_symbol`; keep `fn Main(): Int` as the entry point when \
producing a runnable program. Confirm every `@std/*` signature with `rasmalai_lookup_symbol` instead \
of guessing, then verify the result with the `check` tool before answering.\n\n\
```{source_language}\n{code}\n```"
    )
}

#[tool_handler]
impl rmcp::ServerHandler for RnxMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new("rnx-mcp", env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(vec![ProtocolVersion::V_2024_11_05])
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(resource_entries()))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let (text, mime) = read_resource_text(&request.uri)?;
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(text, &request.uri).with_mime_type(mime),
        ])
        .into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(vec![
            Prompt::new(
                "rasmalai-expert",
                Some("Bootstrap an AI agent with complete context on Rasmalai syntax, invariants, and compiler validation tools."),
                None,
            ),
            Prompt::new(
                "convert-to-rasmalai",
                Some("Translate code from Rust, Go, TypeScript, or C++ into idiomatic Rasmalai."),
                Some(vec![
                    PromptArgument::new("source_language")
                        .with_required(true)
                        .with_description("Source language: rust, go, typescript, or c++"),
                    PromptArgument::new("code")
                        .with_required(true)
                        .with_description("Source code to translate"),
                ]),
            ),
        ]))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let args = request.arguments.clone().unwrap_or_default();
        let arg = |name: &str| args.get(name).and_then(|v| v.as_str()).unwrap_or("").to_string();
        match request.name.as_str() {
            "rasmalai-expert" => Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                Role::User,
                expert_prompt_text(),
            )])
            .into()),
            "convert-to-rasmalai" => {
                let language = arg("source_language");
                let code = arg("code");
                if language.is_empty() || code.is_empty() {
                    return Err(McpError::invalid_params(
                        "convert-to-rasmalai requires `source_language` and `code` arguments",
                        None,
                    ));
                }
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                    Role::User,
                    convert_prompt_text(&language, &code),
                )])
                .into())
            }
            other => Err(McpError::invalid_params(format!("unknown prompt `{other}`"), None)),
        }
    }
}

pub async fn serve() -> Result<(), String> {
    serve_with(RnxMcp::new()).await
}

pub async fn serve_with_dev(link: DevLink) -> Result<(), String> {
    serve_with(RnxMcp::with_dev(link)).await
}

async fn serve_with(server: RnxMcp) -> Result<(), String> {
    tokio::task::spawn_blocking(|| {
        let _ = stdlib_api();
    });
    let transport = rmcp::transport::io::stdio();
    let service = rmcp::serve_server(server, transport)
        .await
        .map_err(|e| format!("mcp serve failed: {e}"))?;
    service
        .waiting()
        .await
        .map_err(|e| format!("mcp server exited: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod shot_tests {
    use super::{compare_png, last_shot_path, read_shot_image};

    #[test]
    fn last_shot_wins() {
        let steps = "press:button:Add;shot:/tmp/a.png;wait:2;shot:/tmp/b.png";
        assert_eq!(last_shot_path(steps).as_deref(), Some("/tmp/b.png"));
        assert_eq!(last_shot_path("wait:2"), None);
    }

    #[test]
    fn png_shots_become_image_blocks() {
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        let dir = std::env::temp_dir().join("rnx-mcp-shot-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("one.png");
        std::fs::write(&path, &png).unwrap();
        let image = read_shot_image(path.to_str().unwrap()).expect("png image");
        assert_eq!(image.mime_type, "image/png");
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(&image.data).unwrap(),
            png
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn identical_pngs_match() {
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        let dir = std::env::temp_dir().join("rnx-mcp-shot-test");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.png");
        let b = dir.join("b.png");
        std::fs::write(&a, &png).unwrap();
        std::fs::write(&b, &png).unwrap();
        let report = compare_png(a.to_str().unwrap(), b.to_str().unwrap(), 0, 0.0).unwrap();
        assert!(report.matched);
        assert_eq!(report.differing, 0);
        std::fs::remove_file(&a).ok();
        std::fs::remove_file(&b).ok();
    }

    fn write_pixel(path: &std::path::Path, rgba: [u8; 4]) {
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
    }

    #[test]
    fn different_pngs_report_a_mismatch() {
        let dir = std::env::temp_dir().join("rnx-mcp-shot-test");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("red.png");
        let b = dir.join("blue.png");
        write_pixel(&a, [255, 0, 0, 255]);
        write_pixel(&b, [0, 0, 255, 255]);
        let report = compare_png(a.to_str().unwrap(), b.to_str().unwrap(), 0, 0.0).unwrap();
        assert!(!report.matched);
        assert_eq!(report.differing, 1);
        assert_eq!(report.max_delta, 255);
        let lenient = compare_png(a.to_str().unwrap(), b.to_str().unwrap(), 255, 0.0).unwrap();
        assert!(lenient.matched);
        std::fs::remove_file(&a).ok();
        std::fs::remove_file(&b).ok();
    }

    #[test]
    fn non_png_files_are_ignored() {
        let dir = std::env::temp_dir().join("rnx-mcp-shot-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("not.png");
        std::fs::write(&path, b"not a png").unwrap();
        assert!(read_shot_image(path.to_str().unwrap()).is_none());
        std::fs::remove_file(&path).ok();
    }
}

#[cfg(test)]
mod cache_status_tests {
    use super::cache_status_payload;

    #[test]
    fn cache_status_uses_snapshot_until_reconcile() {
        let global = crate::scratch::dir("mcp-cache-global");
        let project = crate::scratch::dir("mcp-cache-project");
        let store = global.join("store");
        let products = global.join(frontend::products::PRODUCTS_DIR);
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&products).unwrap();
        std::fs::write(store.join("blob.bin"), b"12345").unwrap();
        std::fs::write(store.join("notes.txt"), b"abc").unwrap();
        std::fs::write(products.join("product-a.bin"), b"1234567").unwrap();
        let project_cache = frontend::cache::project_cache_dir(&project);
        std::fs::create_dir_all(project_cache.join("objects")).unwrap();
        std::fs::write(project_cache.join("objects").join("x.bin"), b"1234").unwrap();

        let first: serde_json::Value =
            serde_json::from_str(&cache_status_payload(&global, &project, false, 1000)).unwrap();
        assert_eq!(first["status"], "ok", "{first:?}");
        assert_eq!(first["global"]["bytes"], 5 + 7, "{first:?}");
        assert_eq!(first["store"]["bytes"], 8, "{first:?}");
        assert_eq!(first["products"]["files"], 1, "{first:?}");
        assert_eq!(first["products"]["bytes"], 7, "{first:?}");
        assert_eq!(first["project"]["bytes"], 4, "{first:?}");
        assert_eq!(first["snapshot"]["source"], "scan", "{first:?}");
        assert_eq!(first["snapshot"]["generated_at_secs"], 1000, "{first:?}");
        assert_eq!(first["snapshot"]["reconcile"], false, "{first:?}");

        std::fs::write(products.join("product-b.bin"), vec![b'x'; 100]).unwrap();
        let second: serde_json::Value =
            serde_json::from_str(&cache_status_payload(&global, &project, false, 1100)).unwrap();
        assert_eq!(second["snapshot"]["source"], "snapshot", "{second:?}");
        assert_eq!(second["snapshot"]["age_secs"], 100, "{second:?}");
        assert_eq!(second["products"]["bytes"], 7, "{second:?}");

        let third: serde_json::Value =
            serde_json::from_str(&cache_status_payload(&global, &project, true, 1200)).unwrap();
        assert_eq!(third["snapshot"]["source"], "scan", "{third:?}");
        assert_eq!(third["snapshot"]["reconcile"], true, "{third:?}");
        assert_eq!(third["products"]["bytes"], 107, "{third:?}");
        assert_eq!(third["products"]["files"], 2, "{third:?}");
    }
}

#[cfg(test)]
mod lookup_tests {
    use super::{doc_matches, dotted_score, lookup_symbol, name_score};

    fn old_score(text: &str, q: &str) -> u8 {
        let n = text.to_lowercase();
        if n == q {
            3
        } else if n.starts_with(q) {
            2
        } else if n.contains(q) {
            1
        } else {
            0
        }
    }

    #[test]
    fn scores_match_lowercase_reference() {
        let names = ["ByteBuffer", "readBytes", "", "x", "Caf\u{e9}", "bytes", "a.b", "UPPER"];
        let queries = ["", "bytebuffer", "byte", "s.byte", "bytes.", ".bytebuffer", "read", "caf\u{e9}", "caf", "x", ".", "a.b", "upper", "UP"];
        for name in names {
            for q in queries {
                let ql = q.to_lowercase();
                assert_eq!(name_score(name, &ql), old_score(name, &ql), "name={name:?} q={q:?}");
            }
        }
        let pairs = [("bytes", "ByteBuffer"), ("ByteBuffer", "readBytes"), ("", "x"), ("Caf\u{e9}", "Menu"), ("a", "b.c")];
        for (a, b) in pairs {
            for q in queries {
                let ql = q.to_lowercase();
                assert_eq!(
                    dotted_score(a, b, &ql),
                    old_score(&format!("{a}.{b}"), &ql),
                    "pair={a:?}.{b:?} q={q:?}"
                );
            }
        }
    }

    #[test]
    fn doc_match_ignores_ascii_case() {
        let docs = serde_json::json!({ "description": "Fast Reader for UPPER data" });
        assert!(doc_matches(&docs, "fast reader"));
        assert!(doc_matches(&docs, "upper"));
        assert!(!doc_matches(&docs, "slow"));
        assert!(doc_matches(&docs, ""));
    }

    fn fixture_api() -> serde_json::Value {
        serde_json::json!({
            "modules": [{
                "name": "bytes",
                "classes": [{
                    "name": "ByteBuffer",
                    "docs": { "description": "A growable buffer" },
                    "init": "init(cap: Int)",
                    "fields": [{ "name": "cap", "ty": "Int", "docs": {} }],
                    "methods": [{ "name": "readBytes", "sig": "fn readBytes(n: Int): Array", "docs": { "description": "Fast reader" } }]
                }],
                "functions": [{ "name": "abs", "sig": "fn abs(x: Int): Int", "docs": { "description": "Absolute value" } }],
                "enums": [{ "name": "Color", "docs": {}, "variants": [{ "name": "Red", "docs": {} }] }],
                "constants": [{ "name": "LIMIT", "sig": "const LIMIT: Int", "docs": {} }]
            }]
        })
    }

    #[test]
    fn lookup_covers_exact_prefix_crossing_and_doc_hits() {
        let api = fixture_api();
        let exact = lookup_symbol(&api, "bytebuffer", None, 8);
        assert!(exact.starts_with("3 match(es)"), "{exact}");
        assert!(exact.contains("## `ByteBuffer` (class, @std/bytes)"), "{exact}");
        let crossing = lookup_symbol(&api, "s.byte", None, 8);
        assert!(crossing.contains("`ByteBuffer`"), "{crossing}");
        let doc_hit = lookup_symbol(&api, "fast", None, 8);
        assert!(doc_hit.contains("`ByteBuffer.readBytes`"), "{doc_hit}");
        let variant = lookup_symbol(&api, "color.red", None, 8);
        assert!(variant.contains("`Color.Red`"), "{variant}");
        let constant = lookup_symbol(&api, "limit", None, 8);
        assert!(constant.contains("`LIMIT`"), "{constant}");
        let miss = lookup_symbol(&api, "zzzz", None, 8);
        assert!(miss.contains("no symbols matching `zzzz`"), "{miss}");
        let filtered = lookup_symbol(&api, "bytebuffer", Some("@std/math"), 8);
        assert!(filtered.contains("in `@std/math`"), "{filtered}");
    }

    #[test]
    fn snippet_envelope_reuses_one_line_index() {
        let src = "fn a(): Int { return 1; }\nfn b(): Int { return unknown; }\n";
        let span = diagnostics::Span { start: 41, end: 48 };
        let mut diag = diagnostics::Diagnostic::new(diagnostics::Code::E108, "boom");
        diag.span = Some(span);
        let report = crate::CheckReport {
            errors: vec![diag],
            warnings: vec![],
            snapshot: None,
        };
        let text = super::snippet_envelope(src, &report);
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["status"], "error");
        assert_eq!(parsed["errors"][0]["line"], 2);
        assert_eq!(parsed["errors"][0]["excerpt"], "fn b(): Int { return unknown; }");
    }
}

#[cfg(test)]
mod manual_dir_tests {
    use super::{
        MANUAL_GRAMMAR_FILE, resolve_manual_dir_with, spec_stub, spec_text_with_dir,
    };
    use std::path::{Path, PathBuf};

    fn manual_with_grammar(root: &Path, tag: &str) -> PathBuf {
        let dir = root.join(tag);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANUAL_GRAMMAR_FILE), "grammar").unwrap();
        dir
    }

    fn checkout_manual(root: &Path) -> PathBuf {
        let dir = root.join("website/src/content/manual");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANUAL_GRAMMAR_FILE), "grammar").unwrap();
        dir
    }

    #[test]
    fn env_dir_wins_and_invalid_env_falls_through() {
        let env_root = crate::scratch::dir("manual-env");
        let env_manual = manual_with_grammar(env_root.as_ref(), "env-manual");
        let exe_root = crate::scratch::dir("manual-exe");
        let exe_manual = checkout_manual(exe_root.as_ref());
        let exe_dir = exe_root.join("target/debug");
        std::fs::create_dir_all(&exe_dir).unwrap();
        assert_eq!(
            resolve_manual_dir_with(
                Some(env_manual.as_path()),
                Some(exe_dir.as_path()),
                None,
                &[],
            ),
            Some(env_manual.clone())
        );
        let empty_root = crate::scratch::dir("manual-empty");
        assert_eq!(
            resolve_manual_dir_with(
                Some(empty_root.as_ref()),
                Some(exe_dir.as_path()),
                None,
                &[],
            ),
            Some(exe_manual)
        );
    }

    #[test]
    fn exe_then_cwd_ancestors_find_checkout_manual() {
        let exe_root = crate::scratch::dir("manual-exe-anc");
        let exe_manual = checkout_manual(exe_root.as_ref());
        let exe_dir = exe_root.join("target/ci/deps");
        std::fs::create_dir_all(&exe_dir).unwrap();
        assert_eq!(
            resolve_manual_dir_with(None, Some(exe_dir.as_path()), None, &[]),
            Some(exe_manual)
        );
        let cwd_root = crate::scratch::dir("manual-cwd-anc");
        let cwd_manual = checkout_manual(cwd_root.as_ref());
        let cwd = cwd_root.join("compiler/cli");
        std::fs::create_dir_all(&cwd).unwrap();
        assert_eq!(
            resolve_manual_dir_with(None, None, Some(cwd.as_path()), &[]),
            Some(cwd_manual)
        );
    }

    #[test]
    fn vendor_sibling_then_inner_manual() {
        let root = crate::scratch::dir("manual-vendor");
        let vendor = root.join("stdlib/src");
        std::fs::create_dir_all(&vendor).unwrap();
        let sibling = manual_with_grammar(root.join("stdlib").as_path(), "manual");
        assert_eq!(
            resolve_manual_dir_with(None, None, None, std::slice::from_ref(&vendor)),
            Some(vendor.join("..").join("manual"))
        );
        assert_eq!(sibling, root.join("stdlib/manual"));

        let root2 = crate::scratch::dir("manual-vendor-inner");
        let vendor2 = root2.join("stdlib/src");
        let inner = manual_with_grammar(vendor2.as_path(), "manual");
        assert_eq!(
            resolve_manual_dir_with(None, None, None, std::slice::from_ref(&vendor2)),
            Some(inner)
        );
    }

    #[test]
    fn no_manual_dir_yields_stub() {
        let stub = spec_stub("Rasmalai grammar");
        assert_eq!(
            stub,
            "# Rasmalai grammar\n\nNot available locally. Run `rnx download` to seed toolchain docs, set RNX_MANUAL_DIR to a manual directory, or read the online manual. For API signatures use `rasmalai_lookup_symbol`; for package guides use `rasmalai_read_package_docs`.\n"
        );
        assert_eq!(spec_text_with_dir(None, "Rasmalai grammar", MANUAL_GRAMMAR_FILE), stub);
        let root = crate::scratch::dir("manual-stub");
        let manual = manual_with_grammar(root.as_ref(), "manual");
        assert_eq!(
            spec_text_with_dir(Some(manual.as_path()), "Rasmalai grammar", MANUAL_GRAMMAR_FILE),
            "grammar"
        );
        assert_eq!(
            spec_text_with_dir(
                Some(manual.as_path()),
                "Rasmalai architecture",
                super::MANUAL_ARCHITECTURE_FILE,
            ),
            spec_stub("Rasmalai architecture")
        );
    }
}
