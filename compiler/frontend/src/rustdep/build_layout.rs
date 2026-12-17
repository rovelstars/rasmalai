use crate::checksum::Sha256;
use crate::rustdep::bridge::BridgeInputs;
use crate::rustdep::docs::{RustItem, TraitDef};
use crate::rustdep::rustdoc;
use diagnostics::{Code, Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub fn builds_root() -> PathBuf {
    crate::cache::global_cache_dir().join("bridge-builds")
}

fn layout_timing_enabled() -> bool {
    std::sync::OnceLock::new().get_or_init(|| std::env::var_os("RNX_TIMING").is_some()).clone()
}

fn layout_timing_point(label: &str, started: std::time::Instant) {
    if layout_timing_enabled() {
        eprintln!("[rnx-timing] {label}: {:.3}s", started.elapsed().as_secs_f64());
    }
}

// Per-chunk phases run through this helper: indexes are built once up front,
// chunks are mapped in parallel, and results collect into indexed slots, so
// merge order stays the input order. New per-chunk phases should use it
// instead of bespoke loops.
fn parallel_map_chunks<T, R>(
    items: &[T],
    parallel: bool,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    parallel_map_weighted(items, |_| 1usize, 4, parallel, f)
}

pub(crate) fn parallel_map_weighted<T, R>(
    items: &[T],
    weight: impl Fn(&T) -> usize,
    min_total_weight: usize,
    parallel: bool,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    let total_weight: usize = items.iter().map(|item| weight(item)).sum();
    if parallel && items.len() >= 2 && total_weight >= min_total_weight {
        use rayon::prelude::*;
        items.par_iter().map(|item| f(item)).collect()
    } else {
        items.iter().map(|item| f(item)).collect()
    }
}

fn use_parallel_for_bytes(workers: usize, items: usize, total_bytes: usize) -> bool {
    workers > 1 && items >= 2 && total_bytes >= 32 * 1024
}

pub(crate) fn staging_path(root: &Path, tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = format!("{tag}-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    root.join(unique)
}

pub(crate) fn replace_call_aliases(source: String, renames: &BTreeMap<String, String>) -> String {
    if renames.is_empty() {
        return source;
    }
    let mut out = String::with_capacity(source.len());
    let mut iter = source.char_indices().peekable();
    while let Some((start, ch)) = iter.next() {
        if ch.is_ascii_alphabetic() || ch == '_' {
            let mut end = start + ch.len_utf8();
            while let Some(&(next_start, next)) = iter.peek() {
                if next.is_ascii_alphanumeric() || next == '_' {
                    end = next_start + next.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
            let token = &source[start..end];
            if source[end..].starts_with('(') {
                if let Some(new) = renames.get(token) {
                    out.push_str(new);
                } else {
                    out.push_str(token);
                }
            } else {
                out.push_str(token);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn publish_dir(staged: &Path, target: &Path) -> Result<(), Diagnostic> {
    match std::fs::rename(staged, target) {
        Ok(()) => Ok(()),
        Err(e) if matches!(
            e.kind(),
            std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::DirectoryNotEmpty
        ) => {
            if !target.is_dir() {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("cannot publish {}: target is not a directory", target.display()),
                ));
            }
            std::fs::remove_dir_all(staged).ok();
            Ok(())
        }
        Err(e) => Err(Diagnostic::new(
            Code::E108,
            format!("cannot publish {}: {e}", target.display()),
        )),
    }
}

const LAYOUT_VERSION: u32 = 9;

pub const BUILD_GENERATION_FILE: &str = "_layout-gen";

pub fn write_build_generation_stamp(dir: &Path) -> Result<(), Diagnostic> {
    let text = format!(
        "gen:{}\nabi:{}\nlayout:{}\n",
        crate::rustdep::graph::GENERATION_SEQUENCE,
        crate::rustdep::graph::BRIDGE_ABI_VERSION,
        LAYOUT_VERSION,
    );
    std::fs::write(dir.join(BUILD_GENERATION_FILE), text).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write bridge build generation stamp: {e}"))
    })
}

pub fn build_generation_current(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join(BUILD_GENERATION_FILE)) else {
        return false;
    };
    let want = |key: &str, value: u32| {
        text.lines().any(|line| line.trim() == format!("{key}:{value}"))
    };
    want("gen", crate::rustdep::graph::GENERATION_SEQUENCE)
        && want("abi", crate::rustdep::graph::BRIDGE_ABI_VERSION)
        && want("layout", LAYOUT_VERSION)
}

pub fn build_digest(
    wrapper_digest: &str,
    surfaces: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used: &BTreeSet<String>,
    preserved: &BTreeSet<String>,
    inputs: &BridgeInputs,
) -> String {
    let mut material = format!("layout:{LAYOUT_VERSION}\nwrapper:{wrapper_digest}\n");
    material.push_str(&format!("abi:{}\n", crate::rustdep::graph::BRIDGE_ABI_VERSION));
    material.push_str(&format!("rnx:{}\n", env!("CARGO_PKG_VERSION")));
    material.push_str(&format!("rustc:{}\nllvm:{}\nhost:{}\n", inputs.rustc_version, inputs.llvm_version, inputs.host));
    material.push_str(&format!("async:{}\n", inputs.async_promise()));
    if inputs.native_trace_enabled() {
        material.push_str("native_trace:true\n");
    }
    for (module, digest) in surfaces {
        material.push_str(&format!("surface:{module}:{digest}\n"));
    }
    for (module, paths) in inputs.opaque_paths_by_module() {
        for (name, path) in paths {
            material.push_str(&format!("opaque:{module}:{name}:{path}\n"));
        }
    }
    for (module, types) in inputs.opaque_constructors_by_module() {
        for (type_name, methods) in types {
            for (name, signature) in methods {
                material.push_str(&format!("ctor:{module}:{type_name}:{name}:{signature}\n"));
            }
        }
    }
    for (module, types) in inputs.opaque_methods_by_module() {
        for (type_name, methods) in types {
            for (name, signature) in methods {
                material.push_str(&format!("method:{module}:{type_name}:{name}:{signature}\n"));
            }
        }
    }
    for (module, tuples) in monomorphs {
        material.push_str(&format!("mono:{module}:{}\n", tuples.iter().map(|t| t.join(",")).collect::<Vec<_>>().join(";")));
    }
    for module in used {
        material.push_str(&format!("used:{module}\n"));
    }
    // generate_build_layout renames declarations differently for preserved
    // names, so layouts built from the same wrappers under different
    // preserved sets must not share a digest directory.
    for name in preserved {
        material.push_str(&format!("preserved:{name}\n"));
    }
    Sha256::hexdigest(material.as_bytes())
}

/// Declares every configured Rust dependency as used, even when the source
/// that ran `rnx lock` has not imported it yet. The marker written by lock
/// selects the build digest used for module resolution later, so a digest
/// built from imports alone can omit a shim the build then cannot resolve.
fn layout_used_paths<'a>(
    root: &Path,
    items: &BTreeMap<String, Vec<crate::rustdep::docs::RustItem>>,
    declared: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<String> {
    let modules: BTreeSet<String> = items.keys().cloned().collect();
    let mut used = crate::rustdep::usage::imported_wrapper_paths(root, &modules);
    for name in declared {
        used.insert(name.to_string());
    }
    used
}

fn tag(module: &str) -> String {
    module
        .split(|c: char| c == '_' || c == '/')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let base = part.split('<').next().unwrap_or(part);
            let cleaned: String = base
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let mut chars = cleaned.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn declaration_name(line: &str, keywords: &[&str]) -> Option<String> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let trimmed = line.trim();
    let unqualified = trimmed
        .strip_prefix("export ")
        .or_else(|| trimmed.strip_prefix("pub "))
        .unwrap_or(trimmed);
    for keyword in keywords {
        if let Some(rest) = unqualified.strip_prefix(keyword) {
            let name = rest.split(|c: char| c == '(' || c == '{' || c == '<' || c.is_whitespace()).next().unwrap_or("");
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn exported_names(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in source.lines() {
        if let Some(name) = declaration_name(line, &["fn ", "class ", "struct ", "enum ", "trait ", "interface ", "record "]) {
            out.insert(name);
        }
        let trimmed = line.trim();
        if let Some(list) = trimmed.strip_prefix("export {") {
            if let Some(end) = list.find('}') {
                for spec in list[..end].split(',') {
                    let name = spec.trim().split(" as ").last().unwrap_or("").trim();
                    if !name.is_empty() {
                        out.insert(name.to_string());
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn declared_type_names(source: &str) -> BTreeSet<String> {
    source
        .lines()
        .filter_map(|line| declaration_name(line, &["class ", "struct ", "enum ", "trait ", "interface ", "record "]))
        .collect()
}

fn exported_fn_names(source: &str) -> BTreeSet<String> {
    source
        .lines()
        .filter_map(|line| declaration_name(line, &["fn "]))
        .collect()
}

fn collect_wrapper_files(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_wrapper_files(base, &path, out);
        } else if path.extension().is_some_and(|ext| ext == "rnx") {
            let name = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((name, path));
        }
    }
}

fn import_alias_line(line: &str) -> Option<String> {
    let (_, alias) = line.trim().rsplit_once(" as ")?;
    let alias = alias.trim_end_matches(',').trim();
    (!alias.is_empty()).then(|| alias.to_string())
}

fn split_imports(source: &str) -> (Vec<Vec<String>>, String) {
    let mut imports: Vec<Vec<String>> = Vec::new();
    let mut body = Vec::new();
    let mut in_import = false;
    for line in source.lines() {
        if in_import {
            if let Some(block) = imports.last_mut() {
                block.push(line.to_string());
            }
            if line.contains("from ") {
                in_import = false;
            }
            continue;
        }
        if line.trim_start().starts_with("import ") {
            imports.push(vec![line.to_string()]);
            if !line.contains("from ") {
                in_import = true;
            }
            continue;
        }
        body.push(line.to_string());
    }
    (imports, body.join("\n"))
}

fn split_import_lines(source: &str) -> Vec<Vec<String>> {
    let mut imports: Vec<Vec<String>> = Vec::new();
    let mut in_import = false;
    for line in source.lines() {
        if in_import {
            if let Some(block) = imports.last_mut() {
                block.push(line.to_string());
            }
            if line.contains("from ") {
                in_import = false;
            }
            continue;
        }
        if line.trim_start().starts_with("import ") {
            imports.push(vec![line.to_string()]);
            if !line.contains("from ") {
                in_import = true;
            }
        }
    }
    imports
}

fn read_manifest(wrapper_dir: &Path) -> BTreeMap<String, (String, Vec<String>, Vec<(String, String)>)> {
    let Ok(text) = std::fs::read_to_string(wrapper_dir.join("_manifest.tsv")) else {
        return BTreeMap::new();
    };
    let mut manifest = BTreeMap::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        if let (Some(module), Some(owner)) = (fields.next(), fields.next())
            && !module.is_empty()
            && !owner.is_empty()
        {
            let mut types = Vec::new();
            let mut aliases = Vec::new();
            for entry in fields.next().unwrap_or("").split(',').filter(|name| !name.is_empty()) {
                match entry.split_once('=') {
                    Some((local, declared)) if !local.is_empty() && !declared.is_empty() => {
                        aliases.push((local.to_string(), declared.to_string()));
                    }
                    _ => types.push(entry.to_string()),
                }
            }
            manifest.insert(module.to_string(), (owner.to_string(), types, aliases));
        }
    }
    manifest
}

fn declaration_kind_and_name(line: &str) -> Option<(&'static str, String)> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let trimmed = line.trim();
    let unqualified = trimmed
        .strip_prefix("export ")
        .or_else(|| trimmed.strip_prefix("pub "))
        .unwrap_or(trimmed);
    for keyword in ["class ", "struct ", "enum ", "trait ", "interface ", "record ", "fn "] {
        if let Some(rest) = unqualified.strip_prefix(keyword) {
            let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if !name.is_empty() {
                let kind = match keyword {
                    "class " => "class",
                    _ => "type",
                };
                return Some((kind, name));
            }
        }
    }
    None
}

fn brace_delta(line: &str, in_block_comment: &mut bool) -> i64 {
    let bytes = line.as_bytes();
    let mut state = if *in_block_comment { 2u8 } else { 0u8 };
    let mut delta = 0i64;
    let mut i = 0;
    while i < bytes.len() {
        match state {
            0 => match bytes[i] {
                b'/' if bytes.get(i + 1) == Some(&b'/') => {
                    state = 1;
                    i += 2;
                }
                b'/' if bytes.get(i + 1) == Some(&b'*') => {
                    state = 2;
                    i += 2;
                }
                b'"' => {
                    state = 3;
                    i += 1;
                }
                b'\'' => {
                    state = 4;
                    i += 1;
                }
                b'{' => {
                    delta += 1;
                    i += 1;
                }
                b'}' => {
                    delta -= 1;
                    i += 1;
                }
                _ => i += 1,
            },
            1 => i = bytes.len(),
            2 => {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    state = 0;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            3 => {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    state = 0;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            _ => {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    state = 0;
                    i += 1;
                } else {
                    i += 1;
                }
            }
        }
    }
    *in_block_comment = state == 2;
    delta
}

enum Chunk {
    Plain(Vec<String>),
    Decl(String, Vec<String>),
}

fn mergeable_decl(key: &str) -> bool {
    key.starts_with("class:") || key.starts_with("type:")
}

fn decl_header_kind(lines: &[String]) -> Option<String> {
    for line in lines {
        if declaration_kind_and_name(line).is_some() {
            let trimmed = line.trim();
            let rest = trimmed
                .strip_prefix("export ")
                .or_else(|| trimmed.strip_prefix("pub "))
                .unwrap_or(trimmed);
            return rest.split_whitespace().next().map(str::to_string);
        }
    }
    None
}

fn decl_block_kind(chunks: &[Chunk], index: usize) -> Option<String> {
    match &chunks[index] {
        Chunk::Decl(_, lines) => decl_header_kind(lines),
        Chunk::Plain(_) => None,
    }
}

fn member_key(lines: &[String]) -> String {
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('*') || trimmed.starts_with("#[") {
            continue;
        }
        let body = trimmed.strip_prefix("static ").unwrap_or(trimmed);
        if let Some(rest) = body.strip_prefix("fn ") {
            let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            return format!("fn:{name}");
        }
        if let Some(rest) = body.strip_prefix("let ") {
            let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            return format!("let:{name}");
        }
        if body == "init" || body.starts_with("init(") || body.starts_with("init ") {
            return "init".to_string();
        }
        if body == "deinit" || body.starts_with("deinit ") || body.starts_with("deinit{") {
            return "deinit".to_string();
        }
        return format!("raw:{trimmed}");
    }
    "raw:".to_string()
}

fn member_text(lines: &[String]) -> String {
    lines.iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn split_decl_members(lines: &[String]) -> Option<(Vec<String>, Vec<Vec<String>>, Vec<String>)> {
    let header = lines.iter().position(|line| declaration_kind_and_name(line).is_some())?;
    let close = lines.iter().rposition(|line| line.trim() == "}")?;
    if close <= header {
        return Some((lines[..=header].to_vec(), Vec::new(), lines[close..].to_vec()));
    }
    let mut members: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut depth: i64 = 1;
    let mut in_block_comment = false;
    for line in &lines[header + 1..close] {
        let before = depth;
        depth += brace_delta(line, &mut in_block_comment);
        current.push(line.clone());
        let trimmed = line.trim();
        let attaches = trimmed.is_empty()
            || trimmed.starts_with('/')
            || trimmed.starts_with('*')
            || trimmed.starts_with("#[");
        if depth == 1 && (before > 1 || (before == 1 && depth == 1 && !attaches)) {
            members.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        if let Some(last) = members.last_mut() {
            last.extend(current);
        } else {
            members.push(current);
        }
    }
    Some((lines[..=header].to_vec(), members, lines[close..].to_vec()))
}

fn decl_member_keys(lines: &[String]) -> Option<Vec<String>> {
    let header = lines.iter().position(|line| declaration_kind_and_name(line).is_some())?;
    let close = lines.iter().rposition(|line| line.trim() == "}")?;
    if close <= header {
        return Some(Vec::new());
    }
    let mut keys: Vec<String> = Vec::new();
    let mut member_start: Option<usize> = None;
    let mut depth: i64 = 1;
    let mut in_block_comment = false;
    for index in header + 1..close {
        let line = &lines[index];
        let before = depth;
        depth += brace_delta(line, &mut in_block_comment);
        if member_start.is_none() {
            member_start = Some(index);
        }
        let trimmed = line.trim();
        let attaches = trimmed.is_empty()
            || trimmed.starts_with('/')
            || trimmed.starts_with('*')
            || trimmed.starts_with("#[");
        if depth == 1 && (before > 1 || (before == 1 && depth == 1 && !attaches)) {
            keys.push(member_key(&lines[member_start.take().expect("member start")..=index]));
        }
    }
    if let Some(start) = member_start
        && keys.is_empty()
    {
        keys.push(member_key(&lines[start..close]));
    }
    Some(keys)
}

fn valid_member(member: &[String]) -> bool {
    let mut code_lines = member.iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty() && !line.starts_with('/') && !line.starts_with('*') && !line.starts_with("#["));
    let Some(first) = code_lines.next() else { return true };
    let rest = first.strip_prefix("static ").unwrap_or(first);
    if let Some(_) = rest.strip_prefix("let ") {
        return code_lines.next().is_none();
    }
    if rest.starts_with("fn ") || rest == "init" || rest.starts_with("init(") || rest.starts_with("init ")
        || rest == "deinit" || rest.starts_with("deinit ") || rest.starts_with("deinit{")
    {
        return true;
    }
    false
}

fn merge_decl_members(winner_lines: &mut Vec<String>, losers: &[Vec<String>]) -> (bool, Vec<Vec<String>>) {
    let Some((head, mut members, tail)) = split_decl_members(winner_lines) else { return (false, Vec::new()) };
    let mut known: BTreeMap<String, String> = BTreeMap::new();
    for member in &members {
        known.entry(member_key(member)).or_insert_with(|| member_text(member));
    }
    let winner_is_enum = decl_header_kind(winner_lines).as_deref() == Some("enum");
    let mut known_variants: BTreeSet<String> = BTreeSet::new();
    if winner_is_enum {
        for member in &members {
            let text = member_text(member);
            let variant: String = text.chars().skip_while(|c| c.is_whitespace()).take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if !variant.is_empty() {
                known_variants.insert(variant);
            }
        }
    }
    let mut conflict = false;
    let mut appended: Vec<Vec<String>> = Vec::new();
    for loser_lines in losers {
        let Some((_, loser_members, _)) = split_decl_members(loser_lines) else { continue };
        if winner_is_enum && decl_header_kind(loser_lines).as_deref() == Some("enum") {
            for member in loser_members {
                let text = member_text(&member);
                let variant: String = text.chars().skip_while(|c| c.is_whitespace()).take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                if variant.is_empty() || !known_variants.insert(variant) {
                    continue;
                }
                appended.push(member.clone());
                members.push(member);
            }
            continue;
        }
        if !loser_members.iter().all(|member| valid_member(member)) {
            conflict = true;
            continue;
        }
        for member in loser_members {
            let key = member_key(&member);
            let text = member_text(&member);
            match known.get(&key) {
                None => {
                    known.insert(key, text);
                    appended.push(member.clone());
                    members.push(member);
                }
                Some(existing) if *existing == text => {}
                Some(_) if key == "fn:default_" && decl_header_kind(winner_lines).as_deref() == Some("class") => {
                    // The class twin's own default_ wins; the struct twin's
                    // version calls class-only helpers and would lower to
                    // an empty body when the merged declaration is checked.
                }
                Some(existing) => {
                    let loser_typed = !text.contains("Array<Int>")
                        && text.split("Array<").nth(1).is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_uppercase()));
                    if existing.contains("Array<Int>") && loser_typed {
                        if let Some(slot) = members.iter_mut().find(|existing_member| member_key(existing_member) == key) {
                            *slot = member.clone();
                        }
                        known.insert(key, text);
                        appended.push(member.clone());
                    } else {
                        conflict = true;
                    }
                }
            }
        }
    }
    if members.is_empty() && head.is_empty() {
        return (false, Vec::new());
    }
    let mut rebuilt = head;
    for member in &members {
        rebuilt.extend(member.iter().cloned());
    }
    rebuilt.extend(tail);
    *winner_lines = rebuilt;
    (conflict, appended)
}

fn merge_into_winner(
    chunks: &mut [Chunk],
    winner: usize,
    losers: &[usize],
) -> (bool, Vec<Vec<String>>) {
    let loser_blocks: Vec<Vec<String>> = losers.iter()
        .filter_map(|&loser| match &chunks[loser] {
            Chunk::Decl(_, lines) => Some(lines.clone()),
            Chunk::Plain(_) => None,
        })
        .collect();
    match &mut chunks[winner] {
        Chunk::Decl(_, lines) => merge_decl_members(lines, &loser_blocks),
        Chunk::Plain(_) => (false, Vec::new()),
    }
}

fn build_chunks_segment(lines: &[&str]) -> (Vec<Chunk>, Vec<String>, Option<(String, String, Vec<String>, i64)>, bool) {
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    let mut current: Option<(String, String, Vec<String>, i64)> = None;
    let mut in_block_comment = false;
    for &line in lines {
        if let Some((_, _, body_lines, depth)) = current.as_mut() {
            body_lines.push(line.to_string());
            *depth += brace_delta(line, &mut in_block_comment);
            if *depth <= 0 {
                let (kind, name, body_lines, _) = current.take().expect("active declaration");
                let mut block = std::mem::take(&mut pending);
                block.extend(body_lines);
                chunks.push(Chunk::Decl(format!("{kind}:{name}"), block));
            }
            continue;
        }
        if let Some((kind, name)) = declaration_kind_and_name(line) {
            let depth = brace_delta(line, &mut in_block_comment);
            if depth <= 0 {
                let mut block = std::mem::take(&mut pending);
                block.push(line.to_string());
                chunks.push(Chunk::Decl(format!("{kind}:{name}"), block));
            } else {
                current = Some((kind.to_string(), name, vec![line.to_string()], depth));
            }
            continue;
        }
        let trimmed = line.trim();
        let attaches = trimmed.is_empty()
            || trimmed.starts_with('/')
            || trimmed.starts_with('*')
            || trimmed.starts_with("#[");
        pending.push(line.to_string());
        if !attaches {
            chunks.push(Chunk::Plain(std::mem::take(&mut pending)));
        }
    }
    (chunks, pending, current, in_block_comment)
}

fn finalize_chunks(
    mut chunks: Vec<Chunk>,
    pending: Vec<String>,
    leftover: Option<(String, String, Vec<String>, i64)>,
) -> Vec<Chunk> {
    if let Some((kind, name, lines, _)) = leftover {
        let mut block = pending;
        block.extend(lines);
        chunks.push(Chunk::Decl(format!("{kind}:{name}"), block));
    } else if !pending.is_empty() {
        chunks.push(Chunk::Plain(pending));
    }
    chunks
}

fn build_chunks_parallel(lines: &[&str]) -> Option<Vec<Chunk>> {
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    if workers < 2 || lines.len() < 100_000 {
        return None;
    }
    let step = lines.len() / workers;
    let mut starts: Vec<usize> = vec![0];
    let mut next_target = step;
    let mut depth: i64 = 0;
    let mut in_block_comment = false;
    for (index, line) in lines.iter().enumerate() {
        if index >= next_target
            && depth == 0
            && !in_block_comment
            && index + 1 < lines.len()
            && declaration_kind_and_name(line).is_some()
        {
            starts.push(index);
            next_target = index + step;
        }
        depth += brace_delta(line, &mut in_block_comment);
    }
    if starts.len() < 2 {
        return None;
    }
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(starts.len());
    for (position, &start) in starts.iter().enumerate() {
        let end = starts.get(position + 1).copied().unwrap_or(lines.len());
        ranges.push((start, end));
    }
    let results = parallel_map_weighted(&ranges, |(start, end)| end - start, 8192, true, |(start, end)| {
        build_chunks_segment(&lines[*start..*end])
    });
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut carry: Vec<String> = Vec::new();
    let segment_count = results.len();
    for (position, (mut segment_chunks, pending_out, leftover, comment_end)) in results.into_iter().enumerate() {
        let is_last = position + 1 == segment_count;
        if !is_last && (leftover.is_some() || comment_end) {
            return None;
        }
        if segment_chunks.is_empty() {
            carry.extend(pending_out);
        } else {
            if !carry.is_empty() {
                let mut taken = std::mem::take(&mut carry);
                match &mut segment_chunks[0] {
                    Chunk::Plain(first_lines) | Chunk::Decl(_, first_lines) => {
                        taken.append(first_lines);
                        *first_lines = taken;
                    }
                }
            }
            chunks.append(&mut segment_chunks);
            carry = pending_out;
        }
        if is_last {
            return Some(finalize_chunks(chunks, carry, leftover));
        }
    }
    None
}

struct TwinProbeFacts {
    by_name: BTreeMap<String, (bool, bool, bool)>,
    names: Vec<String>,
    variants: Vec<BTreeSet<String>>,
    trie_children: Vec<BTreeMap<u8, usize>>,
    trie_terminal: Vec<Option<usize>>,
}

fn scan_twin_lines(
    lines: &[String],
    trie_children: &[BTreeMap<u8, usize>],
    trie_terminal: &[Option<usize>],
    variants: &[BTreeSet<String>],
) -> (BTreeSet<usize>, BTreeSet<usize>, BTreeSet<usize>) {
    let mut variant_hits: BTreeSet<usize> = BTreeSet::new();
    let mut class_hits: BTreeSet<usize> = BTreeSet::new();
    let mut struct_hits: BTreeSet<usize> = BTreeSet::new();
    for line in lines {
        let bytes = line.as_bytes();
        let mut pos = 0usize;
        while pos < bytes.len() {
            if !(bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
                continue;
            }
            let start = pos;
            while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
            }
            let end = pos;
            let mut node = 0usize;
            let mut cursor = end;
            while cursor > start {
                cursor -= 1;
                let Some(&next) = trie_children[node].get(&bytes[cursor]) else { break };
                node = next;
                let Some(candidate) = trie_terminal[node] else { continue };
                let prev_ok = cursor == 0
                    || !(bytes[cursor - 1].is_ascii_alphanumeric() || bytes[cursor - 1] == b'_' || bytes[cursor - 1] == b'.');
                if bytes.get(end) == Some(&b'(') {
                    if cursor >= 4 && &bytes[cursor - 4..cursor] == b"new " {
                        class_hits.insert(candidate);
                    } else if prev_ok {
                        struct_hits.insert(candidate);
                    }
                }
                if bytes[end..].starts_with(b".wrap(") {
                    class_hits.insert(candidate);
                }
                if prev_ok && bytes.get(end) == Some(&b'.') {
                    let variant_start = end + 1;
                    let mut variant_end = variant_start;
                    while variant_end < bytes.len()
                        && (bytes[variant_end].is_ascii_alphanumeric() || bytes[variant_end] == b'_')
                    {
                        variant_end += 1;
                    }
                    if variant_end > variant_start
                        && let Ok(variant) = std::str::from_utf8(&bytes[variant_start..variant_end])
                        && variants[candidate].contains(variant)
                    {
                        variant_hits.insert(candidate);
                    }
                }
            }
        }
    }
    (variant_hits, class_hits, struct_hits)
}

fn build_twin_probe_facts(
    chunks: &[Chunk],
    groups: &BTreeMap<String, Vec<usize>>,
    winners: &BTreeMap<String, usize>,
    struct_keys: &[String],
    parallel: bool,
) -> Option<TwinProbeFacts> {
    let mut names: Vec<String> = Vec::new();
    for struct_key in struct_keys {
        let name = struct_key.trim_start_matches("type:");
        if !winners.contains_key(&format!("class:{name}")) {
            continue;
        }
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        names.push(name.to_string());
    }
    if names.is_empty() {
        return Some(TwinProbeFacts {
            by_name: BTreeMap::new(),
            names: Vec::new(),
            variants: Vec::new(),
            trie_children: vec![BTreeMap::new()],
            trie_terminal: vec![None],
        });
    }
    let mut variants: Vec<BTreeSet<String>> = Vec::with_capacity(names.len());
    for name in &names {
        let mut set: BTreeSet<String> = BTreeSet::new();
        if let Some(&winner) = winners.get(&format!("type:{name}"))
            && let Chunk::Decl(_, lines) = &chunks[winner]
        {
            for line in lines {
                if declaration_kind_and_name(line).is_some() {
                    continue;
                }
                let trimmed = line.trim();
                let variant: String = trimmed.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                if variant.is_empty() || !variant.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                    continue;
                }
                set.insert(variant);
            }
        }
        variants.push(set);
    }
    let mut trie_children: Vec<BTreeMap<u8, usize>> = vec![BTreeMap::new()];
    let mut trie_terminal: Vec<Option<usize>> = vec![None];
    for (index, name) in names.iter().enumerate() {
        let mut node = 0usize;
        for &byte in name.as_bytes().iter().rev() {
            let next = match trie_children[node].get(&byte) {
                Some(&next) => next,
                None => {
                    let next = trie_children.len();
                    trie_children[node].insert(byte, next);
                    trie_children.push(BTreeMap::new());
                    trie_terminal.push(None);
                    next
                }
            };
            node = next;
        }
        trie_terminal[node] = Some(index);
    }
    let chunk_indices: Vec<usize> = (0..chunks.len()).collect();
    let hits = parallel_map_weighted(
        &chunk_indices,
        |&index| match &chunks[index] {
            Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines.len(),
        },
        8192,
        parallel,
        |&index| {
            let lines = match &chunks[index] {
                Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
            };
            scan_twin_lines(lines, &trie_children, &trie_terminal, &variants)
        },
    );
    let twin_sets: Vec<BTreeSet<usize>> = names.iter().map(|name| {
        let mut twin: BTreeSet<usize> = BTreeSet::new();
        if let Some(indices) = groups.get(&format!("type:{name}")) {
            twin.extend(indices.iter().copied());
        }
        if let Some(indices) = groups.get(&format!("class:{name}")) {
            twin.extend(indices.iter().copied());
        }
        twin
    }).collect();
    let mut variant_use = vec![false; names.len()];
    let mut class_use = vec![false; names.len()];
    let mut struct_use = vec![false; names.len()];
    for (index, (variant_hits, class_hits, struct_hits)) in hits.iter().enumerate() {
        for &candidate in variant_hits {
            if !twin_sets[candidate].contains(&index) {
                variant_use[candidate] = true;
            }
        }
        for &candidate in class_hits {
            if !twin_sets[candidate].contains(&index) {
                class_use[candidate] = true;
            }
        }
        for &candidate in struct_hits {
            if !twin_sets[candidate].contains(&index) {
                struct_use[candidate] = true;
            }
        }
    }
    let mut by_name: BTreeMap<String, (bool, bool, bool)> = BTreeMap::new();
    for (index, name) in names.iter().enumerate() {
        by_name.insert(name.clone(), (variant_use[index], class_use[index], struct_use[index]));
    }
    Some(TwinProbeFacts { by_name, names, variants, trie_children, trie_terminal })
}

#[cfg(test)]
fn dedupe_named_declarations(body: &str) -> (String, Vec<String>) {
    dedupe_named_declarations_parallel(body, false)
}

fn dedupe_named_declarations_parallel(body: &str, parallel: bool) -> (String, Vec<String>) {
    let chunk_build_started = std::time::Instant::now();
    let lines: Vec<&str> = body.lines().collect();
    let mut chunks: Vec<Chunk> = if parallel {
        match build_chunks_parallel(&lines) {
            Some(chunks) => chunks,
            None => {
                let (chunks, pending, leftover, _) = build_chunks_segment(&lines);
                finalize_chunks(chunks, pending, leftover)
            }
        }
    } else {
        let (chunks, pending, leftover, _) = build_chunks_segment(&lines);
        finalize_chunks(chunks, pending, leftover)
    };
    layout_timing_point(&format!("layout dedupe chunk-build bytes={} chunks={}", body.len(), chunks.len()), chunk_build_started);
    let groups_started = std::time::Instant::now();
    let mut keep = vec![true; chunks.len()];
    let mut dropped: Vec<String> = Vec::new();
    let mut dropped_set: BTreeSet<String> = BTreeSet::new();
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, chunk) in chunks.iter().enumerate() {
        if let Chunk::Decl(key, _) = chunk {
            groups.entry(key.clone()).or_default().push(index);
        }
    }
    let mut winners: BTreeMap<String, usize> = BTreeMap::new();
    for (key, indices) in &groups {
        let mut winner = indices[0];
        for &index in &indices[1..] {
            let len = match &chunks[index] {
                Chunk::Decl(_, lines) => lines.len(),
                Chunk::Plain(_) => 0,
            };
            let winner_len = match &chunks[winner] {
                Chunk::Decl(_, lines) => lines.len(),
                Chunk::Plain(_) => 0,
            };
            if len > winner_len {
                winner = index;
            }
        }
        if key.starts_with("type:") && indices.len() > 1 {
            let name = key.trim_start_matches("type:");
            let kinds: Vec<Option<String>> = indices.iter().map(|&index| decl_block_kind(&chunks, index)).collect();
            if kinds.iter().any(|kind| kind.as_deref() == Some("struct")) && kinds.iter().any(|kind| kind.as_deref() == Some("enum")) {
                let mut variant_names: BTreeSet<String> = BTreeSet::new();
                let mut struct_arities: BTreeSet<usize> = BTreeSet::new();
                for (&index, kind) in indices.iter().zip(kinds.iter()) {
                    let Chunk::Decl(_, lines) = &chunks[index] else { continue };
                    if kind.as_deref() == Some("enum") {
                        for line in lines {
                            if declaration_kind_and_name(line).is_some() {
                                continue;
                            }
                            let variant: String = line.trim().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                            if !variant.is_empty() && variant.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                                variant_names.insert(variant);
                            }
                        }
                    } else if kind.as_deref() == Some("struct")
                        && let Some((_, fields)) = struct_decl_arity(lines)
                    {
                        struct_arities.insert(fields);
                    }
                }
                let group_set: BTreeSet<usize> = indices.iter().copied().collect();
                let mut variant_use = false;
                let mut struct_use = false;
                for (index, chunk) in chunks.iter().enumerate() {
                    if group_set.contains(&index) {
                        continue;
                    }
                    let lines = match chunk {
                        Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
                    };
                    if !variant_use && !variant_names.is_empty() {
                        for variant in &variant_names {
                            let needle = format!("{name}.{variant}");
                            let hit = lines.iter().any(|probe_line| {
                                let bytes = probe_line.as_bytes();
                                let mut search = 0usize;
                                while let Some(rel) = probe_line[search..].find(&needle) {
                                    let start = search + rel;
                                    let before_ok = start == 0
                                        || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'.');
                                    if before_ok {
                                        return true;
                                    }
                                    search = start + 1;
                                }
                                false
                            });
                            if hit {
                                variant_use = true;
                                break;
                            }
                        }
                    }
                    if !struct_use && !struct_arities.is_empty() {
                        let text = lines.join("\n");
                        if bare_ctor_call_arities(&text, name).iter().any(|argc| struct_arities.contains(argc)) {
                            struct_use = true;
                        }
                    }
                    if variant_use && struct_use {
                        break;
                    }
                }
                let largest_of_kind = |want: &str| -> Option<usize> {
                    indices.iter().copied()
                        .filter(|&index| decl_block_kind(&chunks, index).as_deref() == Some(want))
                        .max_by_key(|&index| match &chunks[index] {
                            Chunk::Decl(_, lines) => lines.len(),
                            Chunk::Plain(_) => 0,
                        })
                };
                if variant_use && !struct_use {
                    if let Some(enum_winner) = largest_of_kind("enum") {
                        winner = enum_winner;
                    }
                } else if struct_use && !variant_use {
                    if let Some(struct_winner) = largest_of_kind("struct") {
                        winner = struct_winner;
                    }
                }
            }
        }
        winners.insert(key.clone(), winner);
        for &index in indices {
            if index != winner {
                keep[index] = false;
            }
        }
        if indices.len() > 1 && !mergeable_decl(key) && dropped_set.insert(key.clone()) {
            dropped.push(key.clone());
        }
    }
    layout_timing_point("layout dedupe groups+winners", groups_started);
    let winner_merge_started = std::time::Instant::now();
    for (key, indices) in &groups {
        if indices.len() < 2 || !mergeable_decl(key) {
            continue;
        }
        let winner = winners[key];
        let winner_kind = decl_block_kind(&chunks, winner);
        let same_kind: Vec<usize> = indices.iter().copied()
            .filter(|&i| decl_block_kind(&chunks, i) == winner_kind)
            .collect();
        let other_kind = same_kind.len() != indices.len();
        let losers: Vec<usize> = same_kind.iter().copied().filter(|&i| i != winner).collect();
        let (conflict, _) = merge_into_winner(&mut chunks, winner, &losers);
        if (conflict || other_kind) && dropped_set.insert(key.clone()) {
            dropped.push(key.clone());
        }
    }
    layout_timing_point("layout dedupe winner-merge", winner_merge_started);
    let twin_started = std::time::Instant::now();
    let mut struct_keys: Vec<String> = groups.keys()
        .filter(|key| key.starts_with("type:"))
        .cloned()
        .collect();
    struct_keys.sort();
    let twin_facts = build_twin_probe_facts(&chunks, &groups, &winners, &struct_keys, parallel);
    let mut appended_variant_names: BTreeSet<String> = BTreeSet::new();
    let mut appended_class_names: BTreeSet<String> = BTreeSet::new();
    let mut appended_struct_names: BTreeSet<String> = BTreeSet::new();
    for struct_key in struct_keys {
        let name = struct_key.trim_start_matches("type:").to_string();
        let class_key = format!("class:{name}");
        let Some(&class_winner) = winners.get(&class_key) else { continue };
        let struct_indices = groups[&struct_key].clone();
        let struct_blocks: Vec<usize> = struct_indices.iter().copied()
            .filter(|&i| decl_block_kind(&chunks, i).as_deref() == Some("struct"))
            .collect();
        if struct_blocks.len() != struct_indices.len() {
            let class_indices = groups[&class_key].clone();
            let twin: BTreeSet<usize> = class_indices.iter().copied().chain(struct_indices.iter().copied()).collect();
            let probe_line_ok = |bytes: &[u8], start: usize| -> bool {
                start == 0
                    || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'.')
            };
            let facts_hit = twin_facts.as_ref().and_then(|facts| facts.by_name.get(&name).copied());
            let variant_use = {
                if let Some((snapshot_variant, _, _)) = facts_hit {
                    snapshot_variant || appended_variant_names.contains(&name)
                } else {
                let winner_lines = match &chunks[winners[&struct_key]] {
                    Chunk::Decl(_, lines) => lines.clone(),
                    Chunk::Plain(_) => Vec::new(),
                };
                let mut found = false;
                'variant_probe: for line in &winner_lines {
                    if declaration_kind_and_name(line).is_some() {
                        continue;
                    }
                    let trimmed = line.trim();
                    let variant: String = trimmed.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                    if variant.is_empty() || !variant.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                        continue;
                    }
                    let needle = format!("{name}.{variant}");
                    for (index, chunk) in chunks.iter().enumerate() {
                        if twin.contains(&index) {
                            continue;
                        }
                        let lines = match chunk {
                            Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
                        };
                        for probe_line in lines {
                            let bytes = probe_line.as_bytes();
                            let mut search = 0usize;
                            while let Some(rel) = probe_line[search..].find(&needle) {
                                let start = search + rel;
                                let end = start + needle.len();
                                let after_ok = bytes.get(end).is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'));
                                if probe_line_ok(bytes, start) && after_ok {
                                    found = true;
                                    break 'variant_probe;
                                }
                                search = start + 1;
                            }
                        }
                    }
                }
                found
                }
            };
            let class_use = {
                if let Some((_, snapshot_class, _)) = facts_hit {
                    snapshot_class || appended_class_names.contains(&name)
                } else {
                let wrap_needle = format!("{name}.wrap(");
                let new_needle = format!("new {name}(");
                let mut found = false;
                'class_probe: for (index, chunk) in chunks.iter().enumerate() {
                    if twin.contains(&index) {
                        continue;
                    }
                    let lines = match chunk {
                        Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
                    };
                    for probe_line in lines {
                        if probe_line.contains(&wrap_needle) || probe_line.contains(&new_needle) {
                            found = true;
                            break 'class_probe;
                        }
                    }
                }
                found
                }
            };
            let struct_use = {
                if let Some((_, _, snapshot_struct)) = facts_hit {
                    snapshot_struct || appended_struct_names.contains(&name)
                } else {
                let needle = format!("{name}(");
                let mut found = false;
                'struct_probe: for (index, chunk) in chunks.iter().enumerate() {
                    if twin.contains(&index) {
                        continue;
                    }
                    let lines = match chunk {
                        Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
                    };
                    for probe_line in lines {
                        let bytes = probe_line.as_bytes();
                        let mut search = 0usize;
                        while let Some(rel) = probe_line[search..].find(&needle) {
                            let start = search + rel;
                            let prefixed_new = start >= 4 && &bytes[start - 4..start] == b"new ";
                            if probe_line_ok(bytes, start) && !prefixed_new {
                                found = true;
                                break 'struct_probe;
                            }
                            search = start + 1;
                        }
                    }
                }
                found
                }
            };
            if (variant_use || struct_use) && !class_use {
                for &index in &class_indices {
                    keep[index] = false;
                }
                if dropped_set.insert(class_key.clone()) {
                    dropped.push(class_key);
                }
            } else if class_use && !variant_use && !struct_use {
                for &index in &struct_indices {
                    keep[index] = false;
                }
                if dropped_set.insert(struct_key.clone()) {
                    dropped.push(struct_key);
                }
            } else if dropped_set.insert(struct_key.clone()) {
                dropped.push(struct_key);
            }
            continue;
        }
        let drop_class_twin = {
            let class_indices: Vec<usize> = groups.get(&class_key).cloned().unwrap_or_default();
            let class_has_methods = match &chunks[class_winner] {
                Chunk::Decl(_, lines) => decl_member_keys(lines).is_some_and(|keys| {
                    keys.iter().any(|key| key.starts_with("fn:") && key != "fn:wrap")
                }),
                Chunk::Plain(_) => false,
            };
            let struct_field_count = if class_has_methods {
                0
            } else {
                match &chunks[winners[&struct_key]] {
                    Chunk::Decl(_, lines) => decl_member_keys(lines)
                        .map(|keys| keys.iter().filter(|key| key.starts_with("let:")).count())
                        .unwrap_or(0),
                    Chunk::Plain(_) => 0,
                }
            };
            let mut struct_ctor_use = false;
            let mut class_handle_use = false;
            if struct_field_count >= 2 && !class_has_methods {
                let twin: BTreeSet<usize> = class_indices.iter().copied().chain(struct_indices.iter().copied()).collect();
                let mut occurrences: Vec<usize> = Vec::new();
                'ctor_probe: for (index, chunk) in chunks.iter().enumerate() {
                    if twin.contains(&index) {
                        continue;
                    }
                    let lines = match chunk {
                        Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
                    };
                    for line in lines {
                        let bytes = line.as_bytes();
                        occurrences.clear();
                        let mut search = 0usize;
                        while let Some(rel) = line[search..].find(name.as_str()) {
                            let start = search + rel;
                            occurrences.push(start);
                            search = start + 1;
                        }
                        if !class_handle_use {
                            for &start in &occurrences {
                                let end = start + name.len();
                                if bytes[end..].starts_with(b".wrap(")
                                    || (start >= 4 && &bytes[start - 4..start] == b"new " && bytes.get(end) == Some(&b'('))
                                {
                                    class_handle_use = true;
                                    break;
                                }
                            }
                        }
                        let mut taken_end: Option<usize> = None;
                        for &start in &occurrences {
                            let end = start + name.len();
                            if taken_end.is_some_and(|taken| start < taken) {
                                continue;
                            }
                            taken_end = Some(end);
                            let prev_ok = start == 0
                                || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'.');
                            if !prev_ok {
                                continue;
                            }
                            let mut ahead = end;
                            while ahead < bytes.len() && (bytes[ahead] == b' ' || bytes[ahead] == b'\t') {
                                ahead += 1;
                            }
                            if bytes.get(ahead) != Some(&b'(') {
                                continue;
                            }
                            let mut depth = 1i32;
                            let mut commas = 0usize;
                            let mut any = false;
                            let mut closed = false;
                            for &byte in &bytes[ahead + 1..] {
                                match byte {
                                    b'(' | b'[' | b'{' => { depth += 1; any = true; }
                                    b')' | b']' | b'}' => {
                                        depth -= 1;
                                        if depth == 0 { closed = true; break; }
                                        any = true;
                                    }
                                    b',' if depth == 1 => { commas += 1; any = true; }
                                    b' ' | b'\t' => {}
                                    _ => { any = true; }
                                }
                            }
                            if closed && any && commas + 1 == struct_field_count {
                                struct_ctor_use = true;
                                break 'ctor_probe;
                            }
                        }
                    }
                }
            }
            if struct_ctor_use && !class_handle_use {
                for &index in &class_indices {
                    keep[index] = false;
                }
                if dropped_set.insert(class_key.clone()) {
                    dropped.push(class_key.clone());
                }
                true
            } else {
                false
            }
        };
        if drop_class_twin {
            continue;
        }
        let (conflict, appended_members) = merge_into_winner(&mut chunks, class_winner, &struct_indices);
        if let Some(facts) = &twin_facts {
            for member in &appended_members {
                let (variant_hits, class_hits, struct_hits) = scan_twin_lines(member, &facts.trie_children, &facts.trie_terminal, &facts.variants);
                for candidate in variant_hits {
                    appended_variant_names.insert(facts.names[candidate].clone());
                }
                for candidate in class_hits {
                    appended_class_names.insert(facts.names[candidate].clone());
                }
                for candidate in struct_hits {
                    appended_struct_names.insert(facts.names[candidate].clone());
                }
            }
        }
        if conflict && dropped_set.insert(struct_key.clone()) {
            dropped.push(struct_key);
        }
    }
    layout_timing_point("layout dedupe twin-probes+merge", twin_started);
    let mut by_decl_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (key, indices) in &groups {
        let name = key.split_once(':').map(|(_, name)| name.to_string()).unwrap_or_else(|| key.clone());
        by_decl_name.entry(name).or_default().extend(indices.iter().copied());
    }
    let mut restored_names: BTreeSet<&str> = BTreeSet::new();
    for (name, indices) in &by_decl_name {
        if indices.iter().any(|&index| keep[index]) {
            continue;
        }
        let winner = indices.iter().copied().max_by_key(|&index| match &chunks[index] {
            Chunk::Decl(_, lines) => lines.len(),
            Chunk::Plain(_) => 0,
        }).expect("grouped declaration");
        keep[winner] = true;
        restored_names.insert(name.as_str());
    }
    if !restored_names.is_empty() {
        dropped.retain(|key| match key.split_once(':') {
            Some((_, dropped_name)) => !restored_names.contains(dropped_name),
            None => true,
        });
    }
    let output_started = std::time::Instant::now();
    let mut order: Vec<usize> = (0..chunks.len()).filter(|&index| keep[index]).collect();
    let struct_keys_out: Vec<String> = groups.keys().filter(|key| key.starts_with("type:")).cloned().collect();
    for struct_key in &struct_keys_out {
        let name = struct_key.trim_start_matches("type:");
        let class_key = format!("class:{name}");
        let (Some(&struct_winner), Some(&class_winner)) = (winners.get(struct_key), winners.get(&class_key)) else { continue };
        if !keep[struct_winner] || !keep[class_winner] {
            continue;
        }
        if decl_block_kind(&chunks, struct_winner).as_deref() != Some("struct") {
            continue;
        }
        let Some(from) = order.iter().position(|&index| index == struct_winner) else { continue };
        let Some(to) = order.iter().position(|&index| index == class_winner) else { continue };
        if from > to {
            order.remove(from);
            order.insert(to, struct_winner);
        }
    }
    let mut out = String::with_capacity(body.len());
    for &index in &order {
        let chunk = &chunks[index];
        let lines = match chunk {
            Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
        };
        for line in lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    let repaired = repair_class_ctor_calls(&out);
    layout_timing_point("layout dedupe output+repair", output_started);
    (repaired, dropped)
}

fn twin_struct_fields(body: &str) -> BTreeMap<String, Vec<(String, String)>> {
    let mut fields_map: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut current: Option<(String, i64)> = None;
    let mut in_block_comment = false;
    for line in body.lines() {
        if let Some((name, depth)) = current.as_mut() {
            *depth += brace_delta(line, &mut in_block_comment);
            if *depth == 1 {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("let ") {
                    let field: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                    let ty = rest[field.len()..]
                        .trim_start()
                        .strip_prefix(':')
                        .map(|text| text.trim().trim_end_matches(';').trim().to_string())
                        .unwrap_or_default();
                    if !field.is_empty() && !ty.is_empty() {
                        fields_map.entry(name.clone()).or_default().push((field, ty));
                    }
                }
            }
            if *depth <= 0 {
                current = None;
            }
            continue;
        }
        if let Some((kind, name)) = declaration_kind_and_name(line) {
            if kind == "type" && line.trim_start().contains("struct ") && seen.insert(name.clone()) {
                let depth = brace_delta(line, &mut in_block_comment);
                if depth > 0 {
                    current = Some((name, depth));
                }
            }
        }
    }
    fields_map
}

fn twin_class_init_params(body: &str) -> BTreeMap<String, Vec<String>> {
    let mut params_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current: Option<(String, i64)> = None;
    let mut in_block_comment = false;
    for line in body.lines() {
        if let Some((name, depth)) = current.as_mut() {
            *depth += brace_delta(line, &mut in_block_comment);
            if *depth <= 0 {
                current = None;
                continue;
            }
            if params_map.contains_key(name) {
                continue;
            }
            let trimmed = line.trim();
            let Some(open) = trimmed.find("init(").filter(|at| trimmed[..*at].trim().is_empty()) else { continue };
            let params_start = open + "init(".len();
            let mut paren_depth = 1i32;
            let mut params_end = None;
            for (offset, ch) in trimmed[params_start..].char_indices() {
                match ch {
                    '(' => paren_depth += 1,
                    ')' => {
                        paren_depth -= 1;
                        if paren_depth == 0 {
                            params_end = Some(params_start + offset);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(params_end) = params_end else { continue };
            let params_text = &trimmed[params_start..params_end];
            let params: Vec<String> = if params_text.trim().is_empty() {
                Vec::new()
            } else {
                split_top_level_args(params_text)
                    .iter()
                    .map(|param| param.split(':').next().unwrap_or(param).trim().to_string())
                    .filter(|param| !param.is_empty())
                    .collect()
            };
            params_map.insert(name.clone(), params);
            continue;
        }
        if let Some((kind, name)) = declaration_kind_and_name(line) {
            if kind == "class" && !params_map.contains_key(&name) {
                let depth = brace_delta(line, &mut in_block_comment);
                if depth > 0 {
                    current = Some((name, depth));
                }
            }
        }
    }
    params_map
}

fn insert_twin_helpers(body: &str, helpers: &BTreeMap<String, Vec<(String, String)>>) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut inserted: BTreeSet<String> = BTreeSet::new();
    let mut current: Option<(String, i64)> = None;
    let mut in_block_comment = false;
    for line in body.lines() {
        if let Some((name, depth)) = current.as_mut() {
            *depth += brace_delta(line, &mut in_block_comment);
            if *depth <= 0 {
                if let Some(fields) = helpers.get(name) {
                    let params = fields.iter().map(|(field, ty)| format!("{field}: {ty}")).collect::<Vec<_>>().join(", ");
                    out_lines.push(format!("    static fn __rnx_from_fields({params}): {name} {{"));
                    out_lines.push(format!("        let __v = {name}.wrap(0)"));
                    for (field, _) in fields {
                        out_lines.push(format!("        __v.{field} = {field}"));
                    }
                    out_lines.push("        return __v".to_string());
                    out_lines.push("    }".to_string());
                }
                current = None;
            }
            out_lines.push(line.to_string());
            continue;
        }
        out_lines.push(line.to_string());
        if let Some((kind, name)) = declaration_kind_and_name(line) {
            if kind == "class" && helpers.contains_key(&name) && inserted.insert(name.clone()) {
                let depth = brace_delta(line, &mut in_block_comment);
                if depth > 0 {
                    current = Some((name, depth));
                }
            }
        }
    }
    let mut out = out_lines.join("\n");
    if body.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn repair_class_ctor_calls(body: &str) -> String {
    let mut classes: BTreeSet<String> = BTreeSet::new();
    let mut structs: BTreeSet<String> = BTreeSet::new();
    for line in body.lines() {
        if let Some((kind, name)) = declaration_kind_and_name(line) {
            if kind == "class" {
                classes.insert(name);
            } else if line.trim_start().contains("struct ") {
                structs.insert(name);
            }
        }
    }
    let targets: BTreeSet<String> = classes.difference(&structs).cloned().collect();
    let twins: BTreeSet<String> = classes.intersection(&structs).cloned().collect();
    if targets.is_empty() && twins.is_empty() {
        return body.to_string();
    }
    let struct_fields = if twins.is_empty() { BTreeMap::new() } else { twin_struct_fields(body) };
    let init_params = if targets.is_empty() && twins.is_empty() { BTreeMap::new() } else { twin_class_init_params(body) };
    let wrap_arities = wrap_decl_arities(body);
    let mut helpers_needed: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for name in &twins {
        let Some(fields) = struct_fields.get(name) else { continue };
        if fields.is_empty() || wrap_arities.get(name) != Some(&1) {
            continue;
        }
        let field_names: Vec<String> = fields.iter().map(|(field, _)| field.clone()).collect();
        if init_params.get(name) == Some(&field_names) {
            continue;
        }
        if bare_ctor_call_arities(body, name).iter().any(|argc| *argc == fields.len()) {
            helpers_needed.insert(name.clone(), fields.clone());
        }
    }
    let helper_names: BTreeSet<String> = helpers_needed.keys().cloned().collect();
    let mut owned_body = String::new();
    let body: &str = if helpers_needed.is_empty() {
        body
    } else {
        owned_body = insert_twin_helpers(body, &helpers_needed);
        owned_body.as_str()
    };
    let mut enum_lines: BTreeSet<usize> = BTreeSet::new();
    let mut in_enum = false;
    for (line_index, line) in body.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("pub enum ") || trimmed.starts_with("export enum ") {
            in_enum = true;
        }
        if in_enum {
            enum_lines.insert(line_index);
            if trimmed == "}" {
                in_enum = false;
            }
        }
    }
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut idx = 0usize;
    let mut copied = 0usize;
    let mut line_index = 0usize;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if !(byte.is_ascii_alphabetic() || byte == b'_') {
            if byte == b'\n' {
                line_index += 1;
            }
            idx += 1;
            continue;
        }
        let start = idx;
        while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
            idx += 1;
        }
        let token = &body[start..idx];
        let is_target = targets.contains(token);
        let is_twin = twins.contains(token);
        if (!is_target && !is_twin) || enum_lines.contains(&line_index) {
            continue;
        }
        let before_ok = start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'.');
        let prefix = body[..start].trim_end();
        let keyword_ok = !(prefix.ends_with("new") || prefix.ends_with("fn"));
        let mut ahead = idx;
        while ahead < bytes.len() && (bytes[ahead] == b' ' || bytes[ahead] == b'\t') {
            ahead += 1;
        }
        if !before_ok || !keyword_ok || ahead >= bytes.len() || bytes[ahead] != b'(' {
            continue;
        }
        let call_start = ahead + 1;
        let mut depth = 1i32;
        let mut end = call_start;
        while end < bytes.len() && depth > 0 {
            match bytes[end] {
                b'(' | b'[' | b'<' => depth += 1,
                b')' | b']' | b'>' => depth -= 1,
                _ => {}
            }
            end += 1;
        }
        if depth != 0 {
            continue;
        }
        let inner = &body[call_start..end - 1];
        let args: Vec<String> = if inner.trim().is_empty() {
            Vec::new()
        } else {
            split_top_level_args(inner).iter().map(|arg| arg.trim().to_string()).collect()
        };
        let argc = args.len();
        if is_twin {
            let fields = struct_fields.get(token);
            let init = init_params.get(token);
            let wrap_arity = wrap_arities.get(token).copied();
            let fields_match = fields.is_some_and(|fields| !fields.is_empty() && fields.len() == argc);
            let field_names: Option<Vec<String>> = fields.map(|fields| fields.iter().map(|(field, _)| field.clone()).collect());
            let init_matches_fields = fields_match && init.is_some_and(|params| Some(params) == field_names.as_ref());
            if init_matches_fields {
                out.push_str(&body[copied..start]);
                out.push_str("new ");
                copied = start;
                continue;
            }
            if fields_match && helper_names.contains(token) {
                out.push_str(&body[copied..idx]);
                out.push_str(".__rnx_from_fields");
                copied = idx;
                continue;
            }
            if argc == 1 && wrap_arity == Some(1) {
                out.push_str(&body[copied..idx]);
                out.push_str(".wrap");
                copied = idx;
                continue;
            }
            if init.is_some_and(|params| !params.is_empty() && params.len() == argc) {
                out.push_str(&body[copied..start]);
                out.push_str("new ");
                copied = start;
                continue;
            }
            continue;
        }
        if argc == 1 {
            out.push_str(&body[copied..idx]);
            out.push_str(".wrap");
            copied = idx;
            continue;
        }
        if init_params.get(token).is_some_and(|params| !params.is_empty() && params.len() == argc) {
            out.push_str(&body[copied..start]);
            out.push_str("new ");
            copied = start;
        }
    }
    out.push_str(&body[copied..]);
    out
}

fn wrap_decl_arities(body: &str) -> BTreeMap<String, usize> {
    let mut arities: BTreeMap<String, usize> = BTreeMap::new();
    let mut search_from = 0usize;
    while let Some(rel) = body[search_from..].find("export class ") {
        let start = search_from + rel + "export class ".len();
        let Some(rest) = body[start..].split([' ', '{', '\n']).next() else { break };
        let name = rest.trim_end_matches('<').to_string();
        let Some(brace_rel) = body[start..].find('{') else { break };
        let block_start = start + brace_rel;
        let mut window_end = (block_start + 4000).min(body.len());
        while !body.is_char_boundary(window_end) {
            window_end -= 1;
        }
        if let Some(wrap_rel) = body[block_start..window_end].find("static fn wrap(") {
            let params_start = block_start + wrap_rel + "static fn wrap(".len();
            let mut depth = 1i32;
            let mut commas = 0usize;
            let mut saw_any = false;
            let mut idx = params_start;
            let bytes = body.as_bytes();
            while idx < body.len() && depth > 0 {
                match bytes[idx] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 { break; }
                    }
                    b',' if depth == 1 => commas += 1,
                    b'"' => {
                        idx += 1;
                        while idx < body.len() && bytes[idx] != b'"' {
                            if bytes[idx] == b'\\' { idx += 1; }
                            idx += 1;
                        }
                    }
                    c if !c.is_ascii_whitespace() => saw_any = true,
                    _ => {}
                }
                idx += 1;
            }
            let arity = if saw_any { commas + 1 } else { 0 };
            arities.entry(name).or_insert(arity);
        }
        search_from = block_start + 1;
        if search_from >= body.len() {
            break;
        }
    }
    arities
}

fn split_top_level_args(args: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut last = 0usize;
    let bytes = args.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        match bytes[idx] {
            b'(' | b'[' | b'<' => {
                if bytes[idx] == b'<' {
                    depth += 1;
                } else {
                    depth += 1;
                }
            }
            b')' | b']' | b'>' => depth -= 1,
            b'"' => {
                idx += 1;
                while idx < bytes.len() && bytes[idx] != b'"' {
                    if bytes[idx] == b'\\' { idx += 1; }
                    idx += 1;
                }
            }
            b',' if depth == 0 => {
                parts.push(args[last..idx].to_string());
                last = idx + 1;
            }
            _ => {}
        }
        idx += 1;
    }
    let tail = &args[last..];
    if !tail.trim().is_empty() || !parts.is_empty() {
        parts.push(tail.to_string());
    }
    parts
}

fn repair_wrap_arity(body: &str) -> String {
    let arities: BTreeMap<String, usize> = wrap_decl_arities(body)
        .into_iter()
        .filter(|(_, arity)| *arity == 1 || *arity == 2)
        .collect();
    if arities.is_empty() {
        return body.to_string();
    }
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut copied = 0usize;
    let mut search = 0usize;
    while let Some(rel) = body[search..].find(".wrap(") {
        let dot = search + rel;
        let mut start = dot;
        while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
            start -= 1;
        }
        search = dot + 1;
        if start == dot {
            continue;
        }
        let before_ok = start == 0
            || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'.');
        if !before_ok {
            continue;
        }
        let Some(&arity) = arities.get(&body[start..dot]) else { continue };
        out.push_str(&body[copied..start]);
        let call_start = dot + ".wrap(".len();
        let mut depth = 1i32;
        let mut end = call_start;
        while end < bytes.len() && depth > 0 {
            match bytes[end] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 { break; }
                }
                b'"' => {
                    end += 1;
                    while end < bytes.len() && bytes[end] != b'"' {
                        if bytes[end] == b'\\' { end += 1; }
                        end += 1;
                    }
                }
                _ => {}
            }
            end += 1;
        }
        if depth != 0 || end >= bytes.len() {
            out.push_str(&body[start..]);
            copied = bytes.len();
            break;
        }
        let args_text = &body[call_start..end];
        let args = split_top_level_args(args_text);
        out.push_str(&body[start..call_start]);
        if arity == 1 && args.len() == 2 && args[1].trim() == "0" {
            out.push_str(args[0].trim_end());
        } else if arity == 2 && args.len() == 1 {
            out.push_str(args_text);
            out.push_str(", 0");
        } else {
            out.push_str(args_text);
        }
        out.push(')');
        copied = end + 1;
        search = copied;
    }
    if copied < bytes.len() {
        out.push_str(&body[copied..]);
    }
    out
}

fn struct_decl_arity(lines: &[String]) -> Option<(String, usize)> {
    if decl_header_kind(lines).as_deref() != Some("struct") {
        return None;
    }
    let header = lines.iter().find(|line| declaration_kind_and_name(line).is_some())?;
    let (_, name) = declaration_kind_and_name(header)?;
    let (_, members, _) = split_decl_members(lines)?;
    let fields = members.iter().filter(|member| member_key(member).starts_with("let:")).count();
    Some((name, fields))
}

fn call_argument_count(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut commas = 0usize;
    let mut saw_any = false;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in &bytes[open..] {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                saw_any = true;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > 1 {
                    saw_any = true;
                }
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(if saw_any { commas + 1 } else { 0 });
                }
                if depth < 0 {
                    return None;
                }
            }
            b',' if depth == 1 => {
                commas += 1;
                saw_any = true;
            }
            byte if !byte.is_ascii_whitespace() => saw_any = true,
            _ => {}
        }
    }
    None
}

fn bare_ctor_call_arities(text: &str, name: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_') {
            index += 1;
        }
        if &text[start..index] != name {
            continue;
        }
        let before_ok = start == 0
            || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'.');
        if !before_ok {
            continue;
        }
        let prefix = text[..start].trim_end();
        let prefixed_by_new = prefix.ends_with("new")
            && prefix[..prefix.len() - 3].chars().last().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        let prefixed_by_fn = prefix.ends_with("fn")
            && prefix[..prefix.len() - 2].chars().last().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        if prefixed_by_new || prefixed_by_fn {
            continue;
        }
        let mut ahead = index;
        while ahead < bytes.len() && (bytes[ahead] == b' ' || bytes[ahead] == b'\t') {
            ahead += 1;
        }
        if bytes.get(ahead) == Some(&b'(')
            && let Some(count) = call_argument_count(bytes, ahead)
        {
            out.push(count);
        }
    }
    out
}

fn repair_twin_ctor_calls(body: &str, local_by_canonical: &BTreeMap<String, BTreeSet<String>>) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let mut chunks = match build_chunks_parallel(&lines) {
        Some(chunks) => chunks,
        None => {
            let (chunks, pending, leftover, _) = build_chunks_segment(&lines);
            finalize_chunks(chunks, pending, leftover)
        }
    };
    let parallel_chunks = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) > 1;
    let chunk_weight = |chunk: &Chunk| match chunk {
        Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines.len(),
    };
    let mut arity_sets: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    let arity_parts = parallel_map_weighted(&chunks, chunk_weight, 8192, parallel_chunks, |chunk| match chunk {
        Chunk::Decl(_, chunk_lines) => struct_decl_arity(chunk_lines),
        Chunk::Plain(_) => None,
    });
    for (name, fields) in arity_parts.into_iter().flatten() {
        arity_sets.entry(name).or_default().insert(fields);
    }
    let arities: BTreeMap<String, usize> = arity_sets.into_iter()
        .filter_map(|(name, fields)| fields.iter().next().copied().filter(|_| fields.len() == 1).map(|count| (name, count)))
        .collect();
    if arities.is_empty() {
        return body.to_string();
    }
    let mut twins_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for wrong in arities.keys() {
        let Some(locals) = local_by_canonical.get(wrong) else { continue };
        let twins: Vec<String> = arities.keys()
            .filter(|candidate| {
                *candidate != wrong
                    && local_by_canonical.get(candidate.as_str()).is_some_and(|candidate_locals| {
                        !candidate_locals.is_disjoint(locals)
                    })
            })
            .cloned()
            .collect();
        if !twins.is_empty() {
            twins_of.insert(wrong.clone(), twins);
        }
    }
    if twins_of.is_empty() {
        return body.to_string();
    }
    let empty_variants = BTreeSet::new();
    let processed = parallel_map_weighted(&chunks, chunk_weight, 8192, parallel_chunks, |chunk| {
        let chunk_lines = match chunk {
            Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
        };
        let mut text = chunk_lines.join("\n");
        for (wrong, twins) in &twins_of {
            if !text.contains(wrong.as_str()) {
                continue;
            }
            let calls = bare_ctor_call_arities(&text, wrong);
            if calls.is_empty() || calls.iter().any(|count| Some(*count) == arities.get(wrong).copied()) {
                continue;
            }
            let distinct: BTreeSet<usize> = calls.iter().copied().collect();
            if distinct.len() != 1 {
                continue;
            }
            let wanted = distinct.iter().next().copied().expect("one call arity");
            let candidates: Vec<&String> = twins.iter()
                .filter(|twin| arities.get(twin.as_str()).copied() == Some(wanted))
                .collect();
            if candidates.len() != 1 {
                continue;
            }
            let map = BTreeMap::from([(wrong.clone(), candidates[0].clone())]);
            text = rename_identifiers(&text, &map, &BTreeMap::new(), &empty_variants, &empty_variants);
        }
        text.split('\n').map(str::to_string).collect::<Vec<String>>()
    });
    for (chunk, new_lines) in chunks.iter_mut().zip(processed) {
        let chunk_lines = match chunk {
            Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
        };
        *chunk_lines = new_lines;
    }
    let mut out = String::with_capacity(body.len());
    for chunk in &chunks {
        let chunk_lines = match chunk {
            Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
        };
        for line in chunk_lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn struct_decl_prefix(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("export struct ") {
        Some("export")
    } else if trimmed.starts_with("pub struct ") {
        Some("pub")
    } else {
        None
    }
}

fn struct_decl_name(line: &str) -> Option<String> {
    let prefix = struct_decl_prefix(line)?;
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix(&format!("{prefix} struct "))?;
    let name = rest.trim_end_matches(" {").trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn replace_doubled_classes_with_structs(body: &str) -> String {
    let all_lines: Vec<&str> = body.lines().collect();
    let structs: BTreeSet<String> = all_lines.iter()
        .filter_map(|line| struct_decl_name(line))
        .collect();
    let classes: BTreeSet<String> = all_lines.iter()
        .filter_map(|line| {
            let trimmed = line.trim_start().strip_prefix("export class ")?;
            let name = trimmed.trim_end_matches(" {").trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect();
    let pairs: BTreeMap<String, String> = classes.iter()
        .filter_map(|class| {
            structs.iter()
                .find(|name| {
                    class.strip_prefix(name.as_str())
                        .is_some_and(|rest| !rest.is_empty() && name.ends_with(rest))
                })
                .map(|base| (class.clone(), base.clone()))
        })
        .collect();
    if pairs.is_empty() {
        return body.to_string();
    }
    let mut block_ranges: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (index, line) in all_lines.iter().enumerate() {
        let Some(prefix) = struct_decl_prefix(line) else { continue };
        let Some(candidate) = struct_decl_name(line) else { continue };
        if !structs.contains(&candidate)
            || block_ranges.contains_key(&candidate)
            || line.trim_start() != format!("{prefix} struct {candidate} {{")
        {
            continue;
        }
        let mut end = all_lines.len();
        for (offset, block_line) in all_lines[index..].iter().enumerate() {
            if block_line.trim() == "}" {
                end = index + offset + 1;
                break;
            }
        }
        block_ranges.insert(candidate.to_string(), (index, end));
    }
    let mut out = String::with_capacity(body.len());
    let mut index = 0usize;
    while index < all_lines.len() {
        let line = all_lines[index];
        index += 1;
        let class_name = line.trim_start().strip_prefix("export class ")
            .and_then(|rest| rest.strip_suffix(" {"))
            .map(str::trim);
        let replacement = class_name
            .and_then(|name| pairs.get(name).map(|base| (name, base)))
            .and_then(|(name, base)| block_ranges.get(base).map(|range| (name, base, *range)));
        if let Some((class_name, base, (start, end))) = replacement {
            let mut block = String::new();
            for block_line in &all_lines[start..end] {
                block.push_str(block_line);
                block.push('\n');
            }
            let prefix = struct_decl_prefix(all_lines[start]).unwrap_or("pub");
            let block = block.replacen(
                &format!("{prefix} struct {base} {{"),
                &format!("{prefix} struct {class_name} {{"),
                1,
            );
            out.push_str(&block);
            let mut depth = 1usize;
            while depth > 0 && index < all_lines.len() {
                let next = all_lines[index];
                index += 1;
                depth = depth.saturating_add(next.matches('{').count())
                    .saturating_sub(next.matches('}').count());
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn decl_header_word(line: &str) -> Option<(String, String)> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let name = declaration_name(
        line,
        &["class ", "struct ", "enum ", "trait ", "interface ", "record "],
    )?;
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("export ")
        .or_else(|| trimmed.strip_prefix("pub "))
        .unwrap_or(trimmed);
    let word = rest.split_whitespace().next()?;
    Some((word.to_string(), name))
}

fn source_decls_and_spans(
    source: &str,
) -> (
    BTreeMap<String, Vec<(String, BTreeSet<String>)>>,
    BTreeMap<String, Vec<(usize, usize)>>,
) {
    let mut out: BTreeMap<String, Vec<(String, BTreeSet<String>)>> = BTreeMap::new();
    let mut spans: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let lines: Vec<&str> = source.lines().collect();
    let mut in_block_comment = false;
    let mut i = 0;
    while i < lines.len() {
        let Some((kind, name)) = decl_header_word(lines[i]) else {
            brace_delta(lines[i], &mut in_block_comment);
            i += 1;
            continue;
        };
        let header = i;
        let mut depth = brace_delta(lines[i], &mut in_block_comment);
        let mut variants = BTreeSet::new();
        if depth > 0 {
            i += 1;
            while i < lines.len() && depth > 0 {
                let before = depth;
                depth += brace_delta(lines[i], &mut in_block_comment);
                if kind == "enum" && before == 1 {
                    let variant: String = lines[i]
                        .trim()
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if variant.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                        variants.insert(variant);
                    }
                }
                i += 1;
            }
        } else {
            i += 1;
        }
        spans.entry(name.clone()).or_default().push((header, i));
        out.entry(name).or_default().push((kind, variants));
    }
    (out, spans)
}

fn has_variant_access(probe: &str, name: &str, variants: &BTreeSet<String>) -> bool {
    let needle = format!("{name}.");
    let mut search = 0usize;
    while let Some(rel) = probe[search..].find(&needle) {
        let start = search + rel;
        let before_ok = start == 0
            || !(probe.as_bytes()[start - 1].is_ascii_alphanumeric()
                || probe.as_bytes()[start - 1] == b'_'
                || probe.as_bytes()[start - 1] == b'.');
        if before_ok {
            let rest = &probe[start + needle.len()..];
            let variant: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if variants.contains(&variant) {
                return true;
            }
        }
        search = start + 1;
    }
    false
}

fn has_class_use(probe: &str, name: &str) -> bool {
    if probe.contains(&format!("{name}.wrap(")) || probe.contains(&format!("new {name}(")) {
        return true;
    }
    let needle = format!("{name}(");
    let mut search = 0usize;
    while let Some(rel) = probe[search..].find(&needle) {
        let start = search + rel;
        if start == 0
            || !(probe.as_bytes()[start - 1].is_ascii_alphanumeric()
                || probe.as_bytes()[start - 1] == b'_'
                || probe.as_bytes()[start - 1] == b'.')
        {
            return true;
        }
        search = start + 1;
    }
    false
}

fn split_block_segments(body: &str) -> Vec<String> {
    let mut segments: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut depth: i64 = 0;
    let mut in_block_comment = false;
    let mut current_is_block = false;
    let flush = |segments: &mut Vec<String>, current: &mut Vec<&str>| {
        if !current.is_empty() {
            segments.push(current.join("\n"));
            current.clear();
        }
    };
    for line in body.lines() {
        let is_header = depth == 0
            && !line.starts_with(char::is_whitespace)
            && (decl_header_word(line).is_some()
                || line.starts_with("fn ")
                || line.starts_with("export fn ")
                || line.starts_with("pub fn "));
        if is_header && !current.is_empty() {
            flush(&mut segments, &mut current);
            current_is_block = false;
        }
        if is_header {
            current_is_block = true;
        }
        current.push(line);
        depth += brace_delta(line, &mut in_block_comment);
        if depth <= 0 {
            depth = 0;
            if current_is_block {
                flush(&mut segments, &mut current);
                current_is_block = false;
            }
        }
    }
    flush(&mut segments, &mut current);
    segments
}

fn rewrite_variant_blocks(
    body: &str,
    local: &str,
    canonical: &str,
    variants: &BTreeSet<String>,
) -> String {
    let map = BTreeMap::from([(local.to_string(), canonical.to_string())]);
    let mut out = String::new();
    for segment in split_block_segments(body) {
        if has_variant_access(&segment, local, variants) && !has_class_use(&segment, local) {
            out.push_str(&rename_identifiers(&segment, &map, &BTreeMap::new(), variants, &BTreeSet::new()));
        } else {
            out.push_str(&segment);
        }
        out.push('\n');
    }
    out
}

fn enum_variant_names(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut in_enum = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("pub enum ") || trimmed.starts_with("export enum ") {
            in_enum = true;
            continue;
        }
        if !in_enum {
            continue;
        }
        if trimmed == "}" {
            in_enum = false;
            continue;
        }
        let variant = trimmed.trim_end_matches(',').split(|c: char| c == '(' || c == ',' || c.is_whitespace()).next().unwrap_or("");
        if variant.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            out.insert(variant.to_string());
        }
    }
    out
}

fn rename_identifiers(
    source: &str,
    map: &BTreeMap<String, String>,
    fn_map: &BTreeMap<String, String>,
    enum_variants: &BTreeSet<String>,
    preserved: &BTreeSet<String>,
) -> String {
    #[derive(PartialEq)]
    enum State {
        Normal,
        LineComment,
        BlockComment,
        Str,
        Char,
    }
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut state = State::Normal;
    let mut after_dot = false;
    let mut last_was_renamed = false;
    let mut in_export_list = false;
    let mut brace_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut enum_pending = false;
    let mut in_enum = false;
    let mut enum_brace: usize = 0;
    let mut expect_variant = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let clen = if c < 0x80 {
            1
        } else {
            source[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1)
        };
        match state {
            State::Normal => {
                if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
                    out.push_str("//");
                    i += 2;
                    state = State::LineComment;
                    continue;
                }
                if c == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    out.push_str("/*");
                    i += 2;
                    state = State::BlockComment;
                    continue;
                }
                if c == b'"' {
                    out.push('"');
                    i += 1;
                    state = State::Str;
                    continue;
                }
                if c == b'\'' {
                    out.push('\'');
                    i += 1;
                    state = State::Char;
                    continue;
                }
                if c.is_ascii_alphanumeric() || c == b'_' {
                    let start = i;
                    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                        i += 1;
                    }
                    let token = &source[start..i];
                    let next_nonspace = source[i..].chars().find(|ch| !ch.is_whitespace());
                    let is_call = next_nonspace == Some('(');
                    let in_enum_variant = in_enum
                        && brace_depth == enum_brace + 1
                        && paren_depth == 0
                        && expect_variant;
                    let renamed: std::borrow::Cow<'_, str> = if preserved.contains(token) {
                        token.into()
                    } else if in_enum_variant || (after_dot && enum_variants.contains(token)) {
                        token.into()
                    } else if after_dot {
                        if last_was_renamed {
                            map.get(token).map(|value| value.as_str().into()).unwrap_or_else(|| token.into())
                        } else {
                            token.into()
                        }
                    } else if let Some(value) = map.get(token) {
                        value.as_str().into()
                    } else if (is_call || in_export_list)
                        && let Some(value) = fn_map.get(token)
                    {
                        value.as_str().into()
                    } else {
                        token.into()
                    };
                    last_was_renamed = renamed.as_ref() != token;
                    if in_enum_variant {
                        expect_variant = false;
                    } else if !after_dot && token == "enum" {
                        enum_pending = true;
                    } else if token == "export" && next_nonspace == Some('{') {
                        in_export_list = true;
                    }
                    out.push_str(&renamed);
                    after_dot = false;
                    continue;
                }
                if c == b'{' {
                    if enum_pending {
                        in_enum = true;
                        enum_brace = brace_depth;
                        enum_pending = false;
                        expect_variant = true;
                    }
                    brace_depth += 1;
                } else if c == b'}' {
                    brace_depth = brace_depth.saturating_sub(1);
                    in_export_list = false;
                    if in_enum && brace_depth == enum_brace {
                        in_enum = false;
                        expect_variant = false;
                    }
                } else if in_enum && brace_depth == enum_brace + 1 {
                    if c == b'(' {
                        paren_depth += 1;
                    } else if c == b')' {
                        paren_depth = paren_depth.saturating_sub(1);
                    } else if c == b',' && paren_depth == 0 {
                        expect_variant = true;
                    }
                }
                after_dot = c == b'.';
                out.push_str(&source[i..i + clen]);
                i += clen;
            }
            State::LineComment => {
                out.push_str(&source[i..i + clen]);
                i += clen;
                if c == b'\n' {
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                out.push_str(&source[i..i + clen]);
                i += clen;
                if c == b'*' && bytes.get(i) == Some(&b'/') {
                    out.push('/');
                    i += 1;
                    state = State::Normal;
                }
            }
            State::Str | State::Char => {
                out.push_str(&source[i..i + clen]);
                i += clen;
                if c == b'\\' && i < bytes.len() {
                    let next_len = if bytes[i] < 0x80 {
                        1
                    } else {
                        source[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1)
                    };
                    out.push_str(&source[i..i + next_len]);
                    i += next_len;
                } else if (state == State::Str && c == b'"') || (state == State::Char && c == b'\'') {
                    state = State::Normal;
                }
            }
        }
    }
    out
}

/// Builds one implementation file per build digest. Every generated wrapper
/// is merged into `bridge.rnx` with its top-level names tagged by module, so
/// all names live in one namespace and collisions are resolved at once. The
/// `<module>.rnx` files are thin shims that re-export the original names.
pub fn generate_build_layout(
    wrapper_dir: &Path,
    digest: &str,
    used: Option<&BTreeSet<String>>,
    preserved: &BTreeSet<String>,
) -> Result<PathBuf, Diagnostic> {
    let root = builds_root();
    let dir = root.join(digest);
    if dir.is_dir() {
        let _ = write_build_generation_stamp(&dir);
        return Ok(dir);
    }
    let staged = staging_path(&root, &format!(".{digest}"));
    std::fs::create_dir_all(&staged).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot create bridge build staging directory: {e}"))
    })?;
    let mut files = Vec::new();
    collect_wrapper_files(wrapper_dir, wrapper_dir, &mut files);
    let manifest = read_manifest(wrapper_dir);
    let layout_workers = crate::config::resolve::current().jobs()
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));
    let files_bytes: usize = files.iter()
        .map(|(_, path)| std::fs::metadata(path).map(|meta| meta.len() as usize).unwrap_or(0))
        .sum();
    let parallel_layout = layout_workers > 1
        && (files.len() >= 4 || use_parallel_for_bytes(layout_workers, files.len(), files_bytes));
    let parallel_dedupe = layout_workers > 1;
    let read_sources = |files: &[(String, PathBuf)]| -> Vec<Option<String>> {
        if parallel_layout {
            use rayon::prelude::*;
            files.par_iter().map(|(_, path)| std::fs::read_to_string(path).ok()).collect()
        } else {
            files.iter().map(|(_, path)| std::fs::read_to_string(path).ok()).collect()
        }
    };
    let read_started = std::time::Instant::now();
    let all_sources = read_sources(&files);
    layout_timing_point(&format!("layout build read chunks files={}", files.len()), read_started);
    let canonical_started = std::time::Instant::now();
    let name_entries: Vec<(&(String, PathBuf), &Option<String>)> = files.iter().zip(all_sources.iter()).collect();
    let name_parts = parallel_map_weighted(&name_entries, |(_, source)| source.as_ref().map_or(0, String::len), 32 * 1024, layout_workers > 1, |((module, _), source)| {
        let mut part: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let Some(source) = source else { return part };
        let owner = manifest.get(module)
            .map(|(owner, ..)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string());
        let mut names = declared_type_names(source);
        if let Some((_, types, _)) = manifest.get(module) {
            names.extend(types.iter().cloned());
        }
        let prefix = tag(&owner);
        for name in names {
            if name.starts_with("Tuple_") {
                continue;
            }
            let canonical = if preserved.contains(&name) {
                name.clone()
            } else {
                format!("{prefix}{name}")
            };
            part.entry(name).or_default().insert(canonical);
        }
        part
    });
    let mut global_names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for part in name_parts {
        for (name, canonicals) in part {
            global_names.entry(name).or_default().extend(canonicals);
        }
    }
    let owner_lookup = |module: &String| {
        manifest.get(module)
            .map(|(owner, ..)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string())
    };
    let mut paired: Vec<((String, PathBuf), Option<String>)> = files.into_iter().zip(all_sources).collect();
    if let Some(used) = used {
        if !used.is_empty() {
            let used_owners: BTreeSet<String> = used.iter().map(|module| owner_lookup(module)).collect();
            paired.retain(|((module, _), _)| used_owners.contains(&owner_lookup(module)));
        }
    }
    let mut sources: Vec<(String, String)> = Vec::new();
    for ((module, path), source) in paired {
        let Some(source) = source else {
            return Err(Diagnostic::new(Code::E108, format!("cannot read generated wrapper: {}", path.display())));
        };
        sources.push((module, source));
    }
    let owner_of = |module: &String| {
        manifest.get(module)
            .map(|(owner, ..)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string())
    };
    let alias_parts = parallel_map_weighted(&sources, |(_, source)| source.len(), 32 * 1024, layout_workers > 1, |(module, source)| {
        let mut owners_part: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut symbols_part: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let module_imports = split_import_lines(source);
        for block in module_imports {
            for line in block {
                if let Some(alias) = import_alias_line(&line) {
                    owners_part.entry(alias.clone()).or_default().insert(module.clone());
                    if let Some(symbol) = line.trim().strip_prefix("fn ").and_then(|rest| rest.split('(').next()) {
                        symbols_part.entry(alias).or_default().insert(symbol.trim().to_string());
                    }
                }
            }
        }
        (owners_part, symbols_part)
    });
    let mut alias_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut alias_symbols: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (owners_part, symbols_part) in alias_parts {
        for (alias, owners) in owners_part {
            alias_owners.entry(alias).or_default().extend(owners);
        }
        for (alias, symbols) in symbols_part {
            alias_symbols.entry(alias).or_default().extend(symbols);
        }
    }
    let mut global_alias_renames: BTreeMap<String, String> = BTreeMap::new();
    let mut taken_canonicals: BTreeSet<String> = BTreeSet::new();
    for (alias, owners) in &alias_owners {
        if owners.len() <= 1 {
            continue;
        }
        let Some(symbols) = alias_symbols.get(alias) else { continue };
        if symbols.len() != 1 {
            continue;
        }
        let first = owners.iter().next().expect("colliding alias has an owner");
        let canonical = format!("{alias}{}", tag(first));
        if alias_symbols.get(&canonical).is_some_and(|existing| existing != symbols) {
            continue;
        }
        if !taken_canonicals.insert(canonical.clone()) {
            continue;
        }
        global_alias_renames.insert(alias.clone(), canonical);
    }
    let decl_parts = parallel_map_weighted(&sources, |(_, source)| source.len(), 32 * 1024, layout_workers > 1, |(module, source)| {
        let (decls, spans) = source_decls_and_spans(source);
        (module.clone(), decls, spans)
    });
    let mut decls_by_module: BTreeMap<String, BTreeMap<String, Vec<(String, BTreeSet<String>)>>> = BTreeMap::new();
    let mut spans_by_module: BTreeMap<String, BTreeMap<String, Vec<(usize, usize)>>> = BTreeMap::new();
    for (module, decls, spans) in decl_parts {
        decls_by_module.insert(module.clone(), decls);
        spans_by_module.insert(module, spans);
    }
    let mut global_enum_variants: BTreeSet<String> = BTreeSet::new();
    for decls in decls_by_module.values() {
        for (kind, variants) in decls.values().flatten() {
            if kind == "enum" {
                global_enum_variants.extend(variants.iter().cloned());
            }
        }
    }
    let mut enum_collapse: BTreeMap<String, String> = BTreeMap::new();
    let mut enum_blocked_rewrites: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    {
        let mut enum_sets: BTreeMap<String, BTreeSet<BTreeSet<String>>> = BTreeMap::new();
        let mut enum_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut nonenum_kinds: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (module, decls) in &decls_by_module {
            let owner = owner_of(module);
            for (name, entries) in decls {
                for (kind, variants) in entries {
                    if kind == "enum" {
                        enum_sets.entry(name.clone()).or_default().insert(variants.clone());
                        enum_owners.entry(name.clone()).or_default().insert(owner.clone());
                    } else {
                        nonenum_kinds.entry(name.clone()).or_default().insert(kind.clone());
                    }
                }
            }
        }
        struct EnumProbeCandidate {
            name: String,
            variants: BTreeSet<String>,
            owner: String,
        }
        let mut candidates: Vec<EnumProbeCandidate> = Vec::new();
        for (name, sets) in &enum_sets {
            if sets.len() != 1 || preserved.contains(name) {
                continue;
            }
            let variants = sets.iter().next().expect("one enum variant set");
            if variants.is_empty() {
                continue;
            }
            let Some(kinds) = nonenum_kinds.get(name) else { continue };
            if kinds.len() != 1 || !kinds.contains("class") {
                continue;
            }
            let owner = enum_owners[name].iter().next().expect("enum owner present").clone();
            candidates.push(EnumProbeCandidate {
                name: name.clone(),
                variants: variants.clone(),
                owner,
            });
        }
        let probe_parts = parallel_map_weighted(&sources, |(_, source)| source.len(), 32 * 1024, layout_workers > 1, |(module, source)| {
            let mut part: Vec<(usize, bool, bool)> = Vec::new();
            let Some(decls) = decls_by_module.get(module) else { return part };
            let Some(module_spans) = spans_by_module.get(module) else { return part };
            let relevant: Vec<(usize, &EnumProbeCandidate)> = candidates
                .iter()
                .enumerate()
                .filter(|(_, candidate)| {
                    decls
                        .get(&candidate.name)
                        .is_some_and(|entries| entries.iter().any(|(kind, _)| kind != "enum"))
                })
                .collect();
            if relevant.is_empty() {
                return part;
            }
            let bytes = source.as_bytes();
            let mut line_starts: Vec<usize> = vec![0];
            for (index, &byte) in bytes.iter().enumerate() {
                if byte == b'\n' {
                    line_starts.push(index + 1);
                }
            }
            for (candidate_index, candidate) in relevant {
                let name = &candidate.name;
                let empty_spans: Vec<(usize, usize)> = Vec::new();
                let excluded = module_spans.get(name).unwrap_or(&empty_spans);
                let line_excluded_at = |offset: usize| -> bool {
                    let line = line_starts.partition_point(|&start| start <= offset) - 1;
                    excluded.iter().any(|&(start, end)| line >= start && line < end)
                };
                let before_ok_at = |start: usize| -> bool {
                    start == 0
                        || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'.')
                };
                let mut variant_access = false;
                let needle = format!("{name}.");
                let mut search = 0usize;
                while let Some(rel) = source[search..].find(&needle) {
                    let start = search + rel;
                    search = start + 1;
                    if !before_ok_at(start) || line_excluded_at(start) {
                        continue;
                    }
                    let rest = &bytes[start + needle.len()..];
                    let mut end = 0usize;
                    while end < rest.len() && (rest[end].is_ascii_alphanumeric() || rest[end] == b'_') {
                        end += 1;
                    }
                    if let Ok(variant) = std::str::from_utf8(&rest[..end])
                        && candidate.variants.contains(variant)
                    {
                        variant_access = true;
                        break;
                    }
                }
                let mut class_use = false;
                for probe_needle in [format!("{name}.wrap("), format!("new {name}(")] {
                    let mut search = 0usize;
                    while let Some(rel) = source[search..].find(&probe_needle) {
                        let start = search + rel;
                        search = start + 1;
                        if !line_excluded_at(start) {
                            class_use = true;
                            break;
                        }
                    }
                    if class_use {
                        break;
                    }
                }
                if !class_use {
                    let needle = format!("{name}(");
                    let mut search = 0usize;
                    while let Some(rel) = source[search..].find(&needle) {
                        let start = search + rel;
                        search = start + 1;
                        if before_ok_at(start) && !line_excluded_at(start) {
                            class_use = true;
                            break;
                        }
                    }
                }
                part.push((candidate_index, variant_access, class_use));
            }
            part
        });
        let mut variant_access_by: Vec<bool> = vec![false; candidates.len()];
        let mut class_use_by: Vec<bool> = vec![false; candidates.len()];
        for part in probe_parts {
            for (index, variant_access, class_use) in part {
                variant_access_by[index] |= variant_access;
                class_use_by[index] |= class_use;
            }
        }
        for (index, candidate) in candidates.iter().enumerate() {
            if variant_access_by[index] && !class_use_by[index] {
                enum_collapse.insert(
                    candidate.name.clone(),
                    format!("{}{}", tag(&candidate.owner), candidate.name),
                );
            } else if variant_access_by[index] {
                enum_blocked_rewrites.insert(
                    candidate.name.clone(),
                    (
                        format!("{}{}", tag(&candidate.owner), candidate.name),
                        candidate.variants.clone(),
                    ),
                );
            }
        }
    }
    layout_timing_point(&format!("layout build canonical+enum prep chunks={}", sources.len()), canonical_started);
    let rename_started = std::time::Instant::now();
    let renamed_parts = parallel_map_weighted(&sources, |(_, source)| source.len(), 32 * 1024, layout_workers > 1, |(module, source)| {
        let (mut module_imports, mut body) = split_imports(source);
        let mut alias_renames = global_alias_renames.clone();
        for block in &mut module_imports {
            for line in block.iter_mut() {
                if let Some(alias) = import_alias_line(line)
                    && alias_owners.get(&alias).is_some_and(|owners| owners.len() > 1)
                {
                    let renamed = global_alias_renames.get(&alias).cloned()
                        .unwrap_or_else(|| format!("{alias}{}", tag(module)));
                    if !global_alias_renames.contains_key(&alias) {
                        alias_renames.insert(alias.clone(), renamed.clone());
                    }
                    *line = line.replacen(&format!(" as {alias}"), &format!(" as {renamed}"), 1);
                }
            }
        }
        body = replace_call_aliases(body, &alias_renames);
        let owner = manifest.get(module)
            .map(|(owner, ..)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string());
        let prefix = tag(&owner);
        let mut rename: BTreeMap<String, String> = global_names.iter()
            .filter_map(|(name, canonical)| {
                if preserved.contains(name) {
                    None
                } else if canonical.len() == 1 {
                    canonical.iter().next().map(|value| (name.clone(), value.clone()))
                } else {
                    let own = format!("{prefix}{name}");
                    if canonical.contains(&own) {
                        Some((name.clone(), own))
                    } else {
                        let mut best: Option<&String> = None;
                        let mut best_count = 0usize;
                        for candidate in canonical {
                            let Some(candidate_prefix) = candidate.strip_suffix(name.as_str()) else { continue };
                            if candidate_prefix.is_empty() {
                                continue;
                            }
                            let count = source.matches(candidate_prefix).count();
                            if count > best_count {
                                best_count = count;
                                best = Some(candidate);
                            }
                        }
                        best.map(|candidate| (name.clone(), candidate.clone()))
                    }
                }
            })
            .collect();
        if let Some(decls) = decls_by_module.get(module) {
            for (name, canonical) in &enum_collapse {
                if decls.contains_key(name) {
                    rename.insert(name.clone(), canonical.clone());
                }
            }
        }
        let fn_rename: BTreeMap<String, String> = exported_fn_names(source)
            .into_iter()
            .filter(|name| !rename.contains_key(name))
            .map(|name| {
                let renamed = format!("{prefix}{name}");
                (name, renamed)
            })
            .collect();
        let reverse: BTreeMap<String, String> = rename.iter()
            .chain(fn_rename.iter())
            .map(|(local, canonical)| (canonical.clone(), local.clone()))
            .collect();
        let mut enum_variants = global_enum_variants.clone();
        enum_variants.extend(enum_variant_names(source));
        let renamed = rename_identifiers(&body, &rename, &fn_rename, &enum_variants, preserved);
        let renamed = replace_doubled_classes_with_structs(&renamed);
        let renamed = enum_blocked_rewrites.iter().fold(renamed, |body, (name, (canonical, variants))| {
            match rename.get(name) {
                Some(local) if local != canonical => rewrite_variant_blocks(&body, local, canonical, variants),
                _ => body,
            }
        });
        let has_facade = renamed.contains("export class ") && renamed.contains("let tag: Int;");
        let mut shim_names: BTreeSet<String> = exported_names(&renamed);
        if let Some((_, types, _)) = manifest.get(module) {
            for name in types {
                shim_names.insert(rename.get(name).cloned().unwrap_or_else(|| name.clone()));
            }
        }
        let mut shim_entries: Vec<(String, String)> = Vec::new();
        for name in shim_names {
            let original = reverse.get(&name).cloned().unwrap_or_else(|| name.clone());
            shim_entries.push((name.clone(), original.clone()));
            if preserved.contains(&name) && original != name {
                shim_entries.push((name.clone(), name));
            }
        }
        let mut alias_notes: Vec<String> = Vec::new();
        if let Some((_, _, aliases)) = manifest.get(module) {
            let mut aliases: Vec<&(String, String)> = aliases.iter().collect();
            aliases.sort();
            for (local, declared) in aliases {
                if local == declared {
                    continue;
                }
                let unique = rename.get(declared).cloned().unwrap_or_else(|| declared.clone());
                if unique == *local {
                    continue;
                }
                if shim_entries.iter().any(|(_, original)| original == local) {
                    alias_notes.push(format!("alias-collision:{module}::{local}"));
                    continue;
                }
                shim_entries.push((unique, local.clone()));
            }
        }
        (module.clone(), module_imports, renamed, has_facade, shim_entries, alias_notes)
    });
    let mut imports: Vec<String> = Vec::new();
    let mut seen_imports: BTreeSet<String> = BTreeSet::new();
    let mut seen_import_lines: BTreeSet<String> = BTreeSet::new();
    let mut bodies: Vec<(String, String, bool)> = Vec::new();
    let mut shims: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut alias_notes: Vec<String> = Vec::new();
    for (module, module_imports, renamed, has_facade, shim_entries, notes) in renamed_parts {
        alias_notes.extend(notes);
        for block in module_imports {
            let footer = block.last().cloned().unwrap_or_default();
            let had_fn_lines = block.iter().any(|line| line.trim().starts_with("fn "));
            let mut kept: Vec<String> = Vec::new();
            for line in block {
                if line.trim().starts_with("fn ")
                    && !seen_import_lines.insert(format!("{footer}\n{}", line.trim_end().trim_end_matches(',')))
                {
                    continue;
                }
                kept.push(line);
            }
            if had_fn_lines && !kept.iter().any(|line| line.trim().starts_with("fn ")) {
                continue;
            }
            let key = kept.join("\n");
            if seen_imports.insert(key) {
                imports.extend(kept);
            }
        }
        bodies.push((module.clone(), renamed, has_facade));
        shims.entry(module).or_default().extend(shim_entries);
    }
    layout_timing_point(&format!("layout build rename chunks={}", bodies.len()), rename_started);
    let dedupe_started = std::time::Instant::now();
    let mut bridge = String::from("// Generated by rnx. One namespace for all Rust wrappers.\n");
    for line in imports {
        bridge.push_str(&line);
        bridge.push('\n');
    }
    bodies.sort_by_key(|(module, body, has_facade)| {
        let owner = owner_of(module);
        let is_owner = module.as_str() == owner.as_str() || module.starts_with(&format!("{owner}/"));
        (!is_owner, !*has_facade, std::cmp::Reverse(body.len()))
    });
    let mut combined = String::new();
    for (_, body, _) in &bodies {
        combined.push_str(body);
        combined.push('\n');
    }
    let (deduped, mut dropped_decls) = dedupe_named_declarations_parallel(&combined, parallel_dedupe);
    alias_notes.sort();
    alias_notes.dedup();
    dropped_decls.extend(alias_notes);
    layout_timing_point(&format!("layout build dedupe combined_bytes={}", combined.len()), dedupe_started);
    let write_started = std::time::Instant::now();
    let mut local_by_canonical: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (local, canonicals) in &global_names {
        for canonical in canonicals {
            local_by_canonical.entry(canonical.clone()).or_default().insert(local.clone());
        }
    }
    let twin_repaired = repair_twin_ctor_calls(&deduped, &local_by_canonical);
    bridge.push_str(&repair_wrap_arity(&twin_repaired));
    bridge.push('\n');
    let mut available = declared_type_names(&bridge);
    available.extend(exported_fn_names(&bridge));
    for names in shims.values_mut() {
        names.retain(|(unique, _)| available.contains(unique));
        names.sort();
        names.dedup();
    }
    shims.retain(|_, names| !names.is_empty());
    std::fs::write(staged.join("bridge.rnx"), &bridge).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write bridge.rnx: {e}"))
    })?;
    if !dropped_decls.is_empty() {
        let mut text = String::from("Duplicate declarations dropped during bridge merge (largest block kept):\n\n");
        for dropped in &dropped_decls {
            text.push_str(&format!("- {dropped}\n"));
        }
        std::fs::write(staged.join("dedupe.unsupported.md"), text).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot write dedupe.unsupported.md: {e}"))
        })?;
    }
    fn copy_unsupported(base: &Path, dir: &Path, staged: &Path) -> Result<(), Diagnostic> {
        let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                copy_unsupported(base, &path, staged)?;
            } else if path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(".unsupported.md")) {
                let relative = path.strip_prefix(base).unwrap_or(&path);
                let target = staged.join(relative);
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::copy(&path, &target).map_err(|e| {
                    Diagnostic::new(Code::E108, format!("cannot copy unsupported report: {e}"))
                })?;
            }
        }
        Ok(())
    }
    copy_unsupported(wrapper_dir, wrapper_dir, &staged)?;
    for (module, names) in shims {
        let depth = module.matches('/').count();
        let bridge_path = if depth == 0 {
            "./bridge.rnx".to_string()
        } else {
            format!("{}bridge.rnx", "../".repeat(depth))
        };
        let mut source = String::from("// Generated by rnx. Thin module shim.\n");
        for (unique, original) in names {
            source.push_str(&format!("export {{ {unique} as {original} }} from \"{bridge_path}\"\n"));
        }
        let shim = staged.join(format!("{module}.rnx"));
        if let Some(parent) = shim.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(shim, source).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot write bridge shim: {e}"))
        })?;
    }
    publish_dir(&staged, &dir)?;
    let _ = write_build_generation_stamp(&dir);
    layout_timing_point("layout build write-out+publish", write_started);
    Ok(dir)
}

const WRAPPER_INDEX_VERSION: u32 = 36;

fn wrapper_index_dir() -> PathBuf {
    rustdoc::wrappers_root().join("_index")
}

fn valid_wrapper_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn wrapper_surface_salt(symbols: &BTreeSet<String>) -> String {
    let mut material = String::new();
    for symbol in symbols {
        material.push_str(symbol);
        material.push('\n');
    }
    crate::checksum::Sha256::hexdigest(material.as_bytes())
}

fn wrapper_fingerprint(
    surface_digests: &BTreeMap<String, String>,
    filter_salt: &str,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    inputs: &BridgeInputs,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    externals: &BTreeMap<String, BTreeMap<String, String>>,
    constructors: &BTreeMap<String, crate::project::OpaqueConstructors>,
    methods: &BTreeMap<String, crate::project::OpaqueMethods>,
    media_modules: &BTreeSet<String>,
    module_crates: &BTreeMap<String, String>,
) -> String {
    let mut header = Sha256::new();
    header.update(format!(
        "widx:{WRAPPER_INDEX_VERSION}\nfilter:{filter_salt}\nabi:{}\ngen:{}\nrnx:{}\nrustc:{}\nllvm:{}\nhost:{}\nasync:{}\nnative:{}\nmain:{:?}\n",
        crate::rustdep::graph::BRIDGE_ABI_VERSION,
        crate::rustdep::graph::GENERATION_SEQUENCE,
        env!("CARGO_PKG_VERSION"),
        inputs.rustc_version,
        inputs.llvm_version,
        inputs.host,
        inputs.async_promise(),
        inputs.native_trace_enabled(),
        inputs.main_class(),
    ).as_bytes());
    header.update(format!("surfaces:{surface_digests:?}\n").as_bytes());
    header.update(format!("monomorphs:{monomorphs:?}\n").as_bytes());
    header.update(format!("externals:{externals:?}\n").as_bytes());
    header.update(format!("constructors:{constructors:?}\n").as_bytes());
    header.update(format!("methods:{methods:?}\n").as_bytes());
    header.update(format!("media:{media_modules:?}\n").as_bytes());
    header.update(format!("module_crates:{module_crates:?}\n").as_bytes());
    header.update(format!("hints:{:?}\n", crate::rustdep::abi::call_site_hints_snapshot()).as_bytes());
    let parallel = inputs.effective_jobs() > 1;
    let module_entries: Vec<(&String, &Vec<RustItem>)> = items.iter().collect();
    let subhashes = parallel_map_weighted(
        &module_entries,
        |(module, module_items)| {
            module_items.len() + traits.get(module.as_str()).map_or(0, Vec::len)
        },
        1024,
        parallel,
        |(module, module_items)| {
        let mut h = Sha256::new();
        h.update(module.as_bytes());
        h.update(b"\n");
        for item in module_items.iter() {
            h.update(format!("{item:?}\n").as_bytes());
        }
        if let Some(module_traits) = traits.get(module.as_str()) {
            for def in module_traits.iter() {
                h.update(format!("trait:{def:?}\n").as_bytes());
            }
        }
        h.finish()
    });
    for sub in &subhashes {
        header.update(sub);
    }
    crate::checksum::hex_of(&header.finish())
}

fn read_wrapper_index(fingerprint: &str) -> Option<(String, BTreeSet<String>)> {
    let text = std::fs::read_to_string(wrapper_index_dir().join(fingerprint)).ok()?;
    let mut lines = text.lines();
    let digest = lines.next()?.trim();
    if !valid_wrapper_digest(digest) {
        return None;
    }
    let preserved = lines.map(|line| line.trim()).filter(|line| !line.is_empty()).map(str::to_string).collect();
    Some((digest.to_string(), preserved))
}

fn write_wrapper_index(fingerprint: &str, digest: &str, preserved: &BTreeSet<String>) {
    let dir = wrapper_index_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut text = String::from(digest);
    text.push('\n');
    for name in preserved {
        text.push_str(name);
        text.push('\n');
    }
    let staged = staging_path(&dir, fingerprint);
    if std::fs::write(&staged, &text).is_ok() {
        let _ = std::fs::rename(&staged, dir.join(fingerprint));
        std::fs::remove_file(&staged).ok();
    }
}

fn collect_store_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_store_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn link_wrappers_into(roots: &[PathBuf], global: &Path) {
    let mut files = Vec::new();
    collect_store_files(global, &mut files);
    let pairs: Vec<(PathBuf, PathBuf)> = files.iter()
        .filter_map(|source| source.strip_prefix(global).ok().map(|relative| (source.clone(), relative.to_path_buf())))
        .collect();
    for root in roots {
        let jobs: Vec<(PathBuf, PathBuf)> = pairs.iter()
            .map(|(source, relative)| (source.clone(), root.join(relative)))
            .collect();
        let _ = parallel_map_chunks(&jobs, files.len() >= 16, |(source, target)| {
            let _ = std::fs::remove_file(target);
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            #[cfg(unix)]
            let linked = std::os::unix::fs::symlink(source, target).is_ok();
            #[cfg(windows)]
            let linked = std::os::windows::fs::symlink_file(source, target).is_ok();
            #[cfg(not(any(unix, windows)))]
            let linked = false;
            if !linked {
                let _ = std::fs::copy(source, target);
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub fn ensure_layout(
    root: &Path,
    key: &str,
    surface_digests: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    inputs: &BridgeInputs,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    dropped_by_module: &BTreeMap<String, Vec<crate::rustdep::docs::DroppedItem>>,
) -> Result<String, Diagnostic> {
    let externals = inputs.opaque_paths_by_module();
    let constructors = inputs.opaque_constructors_by_module();
    let methods = inputs.opaque_methods_by_module();
    let media_modules = rustdoc::declared_media_modules(&inputs.requests);
    let module_crates: BTreeMap<String, String> = inputs
        .requests
        .iter()
        .map(|request| (request.name.clone(), request.cargo_name.replace('-', "_")))
        .collect();
    let (digest, _) = ensure_layout_inner(
        root,
        key,
        surface_digests,
        monomorphs,
        inputs,
        items,
        traits,
        dropped_by_module,
        "full",
        || {
            rustdoc::lower_bridge_workspace(
                items,
                traits,
                monomorphs,
                inputs.async_promise(),
                inputs.native_trace_enabled(),
                inputs.main_class(),
                &externals,
                &constructors,
                &methods,
                &media_modules,
                &module_crates,
                inputs.effective_jobs(),
            )
        },
    )?;
    Ok(digest)
}

#[allow(clippy::too_many_arguments)]
pub fn ensure_layout_with_lowering(
    root: &Path,
    key: &str,
    surface_digests: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    inputs: &BridgeInputs,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    dropped_by_module: &BTreeMap<String, Vec<crate::rustdep::docs::DroppedItem>>,
    lowering: rustdoc::BridgeLowering,
) -> Result<String, Diagnostic> {
    ensure_layout_with_lowering_full(
        root,
        key,
        surface_digests,
        monomorphs,
        inputs,
        items,
        traits,
        dropped_by_module,
        "full",
        lowering,
    )
    .map(|(digest, _)| digest)
}

/// Like `ensure_layout_with_lowering`, but also returns the wrapper digest
/// so callers can index the finished layout (the artifact fast-path cache
/// restores wrapper links from it on a hit).
#[allow(clippy::too_many_arguments)]
pub fn ensure_layout_with_lowering_full(
    root: &Path,
    key: &str,
    surface_digests: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    inputs: &BridgeInputs,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    dropped_by_module: &BTreeMap<String, Vec<crate::rustdep::docs::DroppedItem>>,
    filter_salt: &str,
    lowering: rustdoc::BridgeLowering,
) -> Result<(String, String), Diagnostic> {
    ensure_layout_inner(
        root,
        key,
        surface_digests,
        monomorphs,
        inputs,
        items,
        traits,
        dropped_by_module,
        filter_salt,
        || lowering,
    )
}

/// `ensure_layout` with a caller-supplied lowering. The closure runs only
/// on a layout cache miss, so warm hits never pay for a lowering the
/// caller already computed for other stages (rejected-items, c-exports).
#[allow(clippy::too_many_arguments)]
pub fn ensure_layout_with_lowering_fn<F>(
    root: &Path,
    key: &str,
    surface_digests: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    inputs: &BridgeInputs,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    dropped_by_module: &BTreeMap<String, Vec<crate::rustdep::docs::DroppedItem>>,
    filter_salt: &str,
    make_lowering: F,
) -> Result<(String, String), Diagnostic>
where
    F: FnOnce() -> rustdoc::BridgeLowering,
{
    ensure_layout_inner(
        root,
        key,
        surface_digests,
        monomorphs,
        inputs,
        items,
        traits,
        dropped_by_module,
        filter_salt,
        make_lowering,
    )
}

#[allow(clippy::too_many_arguments)]
fn ensure_layout_inner<F>(
    root: &Path,
    key: &str,
    surface_digests: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    inputs: &BridgeInputs,
    items: &BTreeMap<String, Vec<RustItem>>,
    traits: &BTreeMap<String, Vec<TraitDef>>,
    dropped_by_module: &BTreeMap<String, Vec<crate::rustdep::docs::DroppedItem>>,
    filter_salt: &str,
    make_lowering: F,
) -> Result<(String, String), Diagnostic>
where
    F: FnOnce() -> rustdoc::BridgeLowering,
{
    let externals = inputs.opaque_paths_by_module();
    let constructors = inputs.opaque_constructors_by_module();
    let methods = inputs.opaque_methods_by_module();
    let module_crates: BTreeMap<String, String> = inputs
        .requests
        .iter()
        .map(|request| {
            (
                request.name.clone(),
                request.cargo_name.replace('-', "_"),
            )
        })
        .collect();
    let media_modules = rustdoc::declared_media_modules(&inputs.requests);
    let fingerprint_started = std::time::Instant::now();
    let fingerprint = wrapper_fingerprint(surface_digests, filter_salt, monomorphs, inputs, items, traits, &externals, &constructors, &methods, &media_modules, &module_crates);
    layout_timing_point(&format!("layout ensure wrapper-fingerprint fp={fingerprint}"), fingerprint_started);
    let used_started = std::time::Instant::now();
    let used = layout_used_paths(root, items, inputs.requests.iter().map(|request| request.name.as_str()));
    layout_timing_point(&format!("layout ensure used-paths used={}", used.len()), used_started);
    if let Some((cached_digest, cached_preserved)) = read_wrapper_index(&fingerprint)
        && rustdoc::wrappers_root().join(&cached_digest).join("_manifest.tsv").is_file()
    {
        let digest = build_digest(&cached_digest, surface_digests, monomorphs, &used, &cached_preserved, inputs);
        if builds_root().join(&digest).is_dir() {
            write_build_generation_stamp(&builds_root().join(&digest))?;
            layout_timing_point(&format!("layout ensure warm-hit digest={digest}"), fingerprint_started);
            let global = rustdoc::wrappers_root().join(&cached_digest);
            let local_dir = crate::rustdep::bridge::bridge_dir(root, key).join("wrappers");
            link_wrappers_into(&[local_dir, rustdoc::stable_wrappers_dir(root)], &global);
            let marker = crate::rustdep::bridge::bridge_dir(root, key).join("wrapper-layout");
            if let Some(parent) = marker.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    Diagnostic::new(Code::E108, format!("cannot create bridge cache directory: {e}"))
                })?;
            }
            std::fs::write(&marker, &digest).map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot write wrapper layout marker: {e}"))
            })?;
            crate::cache_gc::lease_keys(&[cached_digest.clone(), digest.clone()]);
            return Ok((digest, cached_digest));
        }
    }
    let wrappers_started = std::time::Instant::now();
    let lowering = make_lowering();
    crate::rustdep::abi::set_type_identities((*lowering.snapshot.type_identities).clone());
    crate::rustdep::abi::set_seeded_bitflags((*lowering.snapshot.seeded_bitflags).clone());
    let (_, wrapper_digest, preserved) =
        rustdoc::generate_wrappers_with_lowering(root, key, lowering, inputs.native_trace_enabled())?;
    crate::cache_gc::lease_key(&wrapper_digest);
    layout_timing_point(&format!("layout ensure wrappers-generate digest={wrapper_digest}"), wrappers_started);
    if !dropped_by_module.is_empty() {
        let wrappers_dir = rustdoc::wrappers_root().join(&wrapper_digest);
        for (module, dropped) in dropped_by_module {
            if dropped.is_empty() {
                continue;
            }
            let path = wrappers_dir.join(format!("{module}.unsupported.md"));
            let mut text = String::from("Exported Rust items that rnx cannot wrap yet:\n\n");
            if let Ok(existing) = std::fs::read_to_string(&path) {
                text.push_str(&existing);
            }
            for record in dropped {
                text.push_str(&format!("- {module}::{}: {}\n", record.name, record.reason));
            }
            let _ = std::fs::write(&path, text);
        }
    }
    let digest_started = std::time::Instant::now();
    let digest = build_digest(&wrapper_digest, surface_digests, monomorphs, &used, &preserved, inputs);
    crate::cache_gc::lease_key(&digest);
    layout_timing_point(&format!("layout ensure build-digest digest={digest} exists={}", builds_root().join(&digest).is_dir()), digest_started);
    let build_started = std::time::Instant::now();
    generate_build_layout(&rustdoc::wrappers_root().join(&wrapper_digest), &digest, Some(&used), &preserved)?;
    layout_timing_point("layout ensure generate_build_layout", build_started);
    let marker = crate::rustdep::bridge::bridge_dir(root, key).join("wrapper-layout");
    std::fs::write(marker, &digest).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write wrapper layout marker: {e}"))
    })?;
    write_wrapper_index(&fingerprint, &wrapper_digest, &preserved);
    Ok((digest, wrapper_digest))
}

/// Re-links an existing global wrapper store into this project's bridge
/// and stable wrapper directories. Used by the artifact fast-path cache,
/// which restores a previously built layout without re-lowering.
pub(crate) fn restore_wrapper_links(root: &Path, key: &str, wrapper_digest: &str) -> bool {
    let global = rustdoc::wrappers_root().join(wrapper_digest);
    if !global.join("_manifest.tsv").is_file() {
        return false;
    }
    let local_dir = crate::rustdep::bridge::bridge_dir(root, key).join("wrappers");
    link_wrappers_into(&[local_dir, rustdoc::stable_wrappers_dir(root)], &global);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_decl_arities_tolerates_multibyte_char_at_window_edge() {
        let mut body = String::from("export class Foo { static fn wrap(a: Int, b: Int): Int ");
        while body.len() < 4016 {
            body.push('a');
        }
        body.push('\u{2192}');
        body.push_str(" }");
        let arities = wrap_decl_arities(&body);
        assert_eq!(arities.get("Foo"), Some(&2), "{arities:?}");
    }

    #[test]
    fn declared_rust_dependencies_are_layout_used_even_without_imports() {
        let root = crate::scratch::dir("layout-used-declared");
        std::fs::write(root.join("main.rnx"), "export fn main(): Int { return 0 }\n").unwrap();
        let items: BTreeMap<String, Vec<crate::rustdep::docs::RustItem>> = BTreeMap::new();
        let used = layout_used_paths(&root, &items, ["probe".to_string()].iter().map(String::as_str));
        assert!(used.contains("probe"), "declared dependency must get a shim: {used:?}");
    }

    #[test]
    fn cascading_alias_renames_do_not_rewrite_each_other() {
        let renames = BTreeMap::from([
            ("rustBufferSlice".to_string(), "rustBufferSliceBuffer".to_string()),
            ("rustBufferSliceBuffer".to_string(), "rustBufferSliceBufferBuffer".to_string()),
        ]);
        let body = "rustBufferSlice(this, a, b)\nrustBufferSliceBuffer(this)\nrnx_wgpu_Buffer_destroy(this)\n";
        let replaced = replace_call_aliases(body.to_string(), &renames);
        assert_eq!(
            replaced,
            "rustBufferSliceBuffer(this, a, b)\nrustBufferSliceBufferBuffer(this)\nrnx_wgpu_Buffer_destroy(this)\n"
        );
    }

    #[test]
    fn layout_digest_ignores_profile_and_lto() {
        use crate::rustdep::bridge::{BridgeProfile, LtoMode};
        let inputs = |profile, lto| BridgeInputs {
            requests: Vec::new(),
            rustc_version: "rustc-test".to_string(),
            llvm_version: "llvm-test".to_string(),
            host: "host-test".to_string(),
            profile,
            lto,
            used_symbols: Vec::new(),
            native_trace: false,
            jobs: 0,
        };
        let surfaces = BTreeMap::new();
        let monomorphs = BTreeMap::new();
        let used = BTreeSet::new();
        let preserved = BTreeSet::new();
        let dev_inputs = inputs(BridgeProfile::Dev, LtoMode::Off);
        let dev = build_digest("wrapper", &surfaces, &monomorphs, &used, &preserved, &dev_inputs);
        let release = build_digest("wrapper", &surfaces, &monomorphs, &used, &preserved, &inputs(BridgeProfile::Release, LtoMode::Fat));
        assert_eq!(dev, release);
        let preserved = BTreeSet::from(["Token".to_string()]);
        let preserved_digest = build_digest("wrapper", &surfaces, &monomorphs, &used, &preserved, &dev_inputs);
        assert_ne!(dev, preserved_digest);
        let used = BTreeSet::from(["probe".to_string()]);
        let used_digest = build_digest("wrapper", &surfaces, &monomorphs, &used, &BTreeSet::new(), &dev_inputs);
        assert_ne!(dev, used_digest);
    }

    #[test]
    fn staging_paths_are_unique_within_a_process() {
        let root = Path::new("staging");
        let first = staging_path(root, "probe");
        let second = staging_path(root, "probe");
        assert_ne!(first, second);
        assert!(first.starts_with(root));
    }

    #[test]
    fn free_function_renames_skip_parameters_and_fields() {
        let source = "fn origin(x: Int): Int {\n    return x\n}\nfn make(origin: Int): Int {\n    return origin\n}\nexport { make }\n";
        let fn_map = BTreeMap::from([("origin".to_string(), "Wgpuorigin".to_string())]);
        let out = rename_identifiers(source, &BTreeMap::new(), &fn_map, &BTreeSet::new(), &BTreeSet::new());
        assert!(out.contains("fn Wgpuorigin("), "{out}");
        assert!(out.contains("fn make(origin: Int)"), "{out}");
        assert!(out.contains("return origin"), "{out}");
    }

    #[test]
    fn dedupe_merges_struct_fields_into_same_name_class() {
        let body = "pub struct Recording {\n    let commands: Int\n}\n\nexport class Recording {\n    let handle: Int\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert!(out.contains("pub struct Recording"), "{out}");
        assert!(out.contains("export class Recording"), "{out}");
        assert!(out.contains("let handle: Int"), "{out}");
        assert!(out.contains("let commands: Int"), "{out}");
    }

    #[test]
    fn dedupe_merges_struct_twin_fields_into_opaque_class_twin() {
        let structure = "export struct Caps {\n    let formats: Array<Int>\n    let format_capabilities: Array<Int>\n}\n";
        let opaque = "export class Caps {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Caps { return new Caps(handle) }\n    fn colorSpaces(format: Int): Int { return 0 }\n}\n";
        let body = format!("{structure}{opaque}");
        let (out, dropped) = dedupe_named_declarations(&body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(out.matches("class Caps").count(), 1, "{out}");
        assert!(out.contains("let formats: Array<Int>"), "{out}");
        assert!(out.contains("let format_capabilities: Array<Int>"), "{out}");
        assert!(out.contains("let handle: Int"), "{out}");
        assert!(out.contains("fn colorSpaces(format: Int): Int"), "{out}");
    }

    #[test]
    fn dedupe_merge_carries_struct_default_member_across_twins() {
        let plain = "pub struct Features {\n    let features_wgpu: Int\n    let features_webgpu: Int\n}\n";
        let with_default = "pub struct Features {\n    let features_wgpu: Int\n    let features_webgpu: Int\n    static fn default_(): Features {\n        let out_slots = ByteBuffer.allocate(16)\n        unsafe { rustFeaturesDefault(out_slots.handle) }\n        return Features(out_slots.readInt64LE(0), out_slots.readInt64LE(8))\n    }\n}\n";
        let body = format!("{plain}{with_default}");
        let (out, dropped) = dedupe_named_declarations(&body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(out.matches("pub struct Features").count(), 1, "{out}");
        assert_eq!(out.matches("static fn default_(): Features").count(), 1, "{out}");
        assert!(out.contains("let features_wgpu: Int"), "{out}");
        assert!(out.contains("let features_webgpu: Int"), "{out}");
    }

    #[test]
    fn dedupe_class_twin_default_wins_over_struct_twin_default() {
        let loser = "export class FontContext {\n    let handle: Int;\n    static fn default_(): FontContext {\n        let result = 0\n        unsafe { result = rustFontContextDefault() }\n        return FontContext.wrap(result)\n    }\n}\n";
        let winner = "export class FontContext {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): FontContext { return new FontContext(handle) }\n    static fn default_(): FontContext {\n        let result = 0\n        unsafe { result = rustFontContextCreate() }\n        return FontContext.wrap(result)\n    }\n    fn collectionName(): Int { return 0 }\n}\n";
        let body = format!("{loser}{winner}");
        let (out, dropped) = dedupe_named_declarations(&body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(out.matches("class FontContext {").count(), 1, "{out}");
        assert_eq!(out.matches("static fn default_(): FontContext").count(), 1, "{out}");
        assert!(out.contains("rustFontContextCreate"), "{out}");
        assert!(!out.contains("rustFontContextDefault"), "{out}");
    }

    #[test]
    fn layout_canonicalizes_single_symbol_alias_across_import_and_decl_only_chunks() {
        let base = crate::scratch::dir("layout-alias-canonical");
        let wrapper_dir = base.join("wrappers");
        let decl = "pub struct Descriptor {\n    let width: Int\n    static fn default_(): Descriptor {\n        let out_slots = ByteBuffer.allocate(8)\n        unsafe { rustParleyDescriptorDefault(out_slots.handle) }\n        return Descriptor(out_slots.readInt64LE(0))\n    }\n}\n";
        let import_block = "import {\n    fn rnx_parley_style_Descriptor_default(out_slots: Int): Void as rustParleyDescriptorDefault,\n} from native \"rnx_rust_bridge\"\n\n";
        std::fs::create_dir_all(wrapper_dir.join("style")).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "wgpu\twgpu\tDescriptor\nstyle/Descriptor\tparley\tDescriptor\nother\tother\tDescriptor\n",
        ).unwrap();
        std::fs::write(wrapper_dir.join("wgpu.rnx"), format!("{import_block}{decl}")).unwrap();
        let style_block = "import {\n    fn rnx_parley_style_other(out_slots: Int): Void as rustParleyOther,\n    fn rnx_parley_style_Descriptor_default(out_slots: Int): Void as rustParleyDescriptorDefault\n} from native \"rnx_rust_bridge\"\n\n";
        std::fs::write(wrapper_dir.join("style/Descriptor.rnx"), format!("{style_block}{decl}")).unwrap();
        std::fs::write(wrapper_dir.join("other.rnx"), decl).unwrap();
        let digest = format!("alias-canonical-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert_eq!(bridge.matches("as rustParleyDescriptorDefaultStyleDescriptor").count(), 1, "{bridge}");
        assert!(bridge.contains("as rustParleyDescriptorDefaultStyleDescriptor"), "{bridge}");
        assert!(bridge.contains("rustParleyDescriptorDefaultStyleDescriptor(out_slots.handle)"), "{bridge}");
        assert!(!bridge.contains("rustParleyDescriptorDefault("), "{bridge}");
        assert!(!bridge.contains("rustParleyDescriptorDefaultWgpu("), "{bridge}");
        assert!(!bridge.contains("rustParleyDescriptorDefaultOther("), "{bridge}");
    }

    #[test]
    fn layout_renames_borrowed_type_refs_by_dominant_symbol_prefix() {
        let base = crate::scratch::dir("layout-borrowed-ref-canonical");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "wgpu\twgpu\tComputePipeline\nvello\tvello\tComputePipeline\nnokhwa\tnokhwa\tComputePass\n",
        ).unwrap();
        let pipeline_decl = "export class ComputePipeline {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n}\n";
        std::fs::write(wrapper_dir.join("wgpu.rnx"), pipeline_decl).unwrap();
        std::fs::write(wrapper_dir.join("vello.rnx"), pipeline_decl).unwrap();
        let pass_block = "export class ComputePass {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    fn setPipeline(pipeline: ComputePipeline): Void {\n    unsafe { rustComputePassSetPipelineWgpu(this.handle, pipeline.handle) }\n    return this\n    }\n}\n";
        std::fs::write(wrapper_dir.join("nokhwa.rnx"), pass_block).unwrap();
        let digest = format!("borrowed-ref-canonical-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert!(bridge.contains("pipeline: WgpuComputePipeline"), "{bridge}");
        assert!(!bridge.contains("pipeline: ComputePipeline"), "{bridge}");
    }

    #[test]
    fn dedupe_merges_class_twins_fields_and_methods() {
        let field_twin = "export class Caps {\n    let handle: Int;\n    let formats: Array<Int>\n    init(handle: Int) { this.handle = handle }\n}\n";
        let method_twin = "export class Caps {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Caps { return new Caps(handle) }\n    fn colorSpaces(format: Int): Int {\n        return 0\n    }\n}\n";
        let body = format!("{field_twin}{method_twin}");
        let (out, dropped) = dedupe_named_declarations(&body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(out.matches("export class Caps").count(), 1, "{out}");
        assert!(out.contains("let formats: Array<Int>"), "{out}");
        assert!(out.contains("static fn wrap(handle: Int): Caps"), "{out}");
        assert!(out.contains("fn colorSpaces(format: Int): Int"), "{out}");
    }

    #[test]
    fn dedupe_rewrites_single_arg_ctor_call_for_class_only_twin() {
        let body = "export class Caps {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Caps { return new Caps(handle) }\n}\n\nfn make(slot: Int): Caps {\n    return Caps(slot)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert!(out.contains("return Caps.wrap(slot)"), "{out}");
        assert!(out.contains("return new Caps(handle)"), "{out}");
    }

    #[test]
    fn dedupe_does_not_rewrite_enum_variant_declaration_as_ctor_call() {
        let body = "export class WgpuCreateSurfaceError {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): WgpuCreateSurfaceError { return new WgpuCreateSurfaceError(handle) }\n}\n\nexport class VelloCreateSurfaceError {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): VelloCreateSurfaceError { return new VelloCreateSurfaceError(handle) }\n}\n\npub enum VelloError {\n    WgpuCreateSurfaceError(VelloCreateSurfaceError),\n    Unsupported,\n}\n\nfn make(slot: Int): WgpuCreateSurfaceError {\n    return WgpuCreateSurfaceError(slot)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert!(out.contains("    WgpuCreateSurfaceError(VelloCreateSurfaceError),"), "{out}");
        assert!(out.contains("return WgpuCreateSurfaceError.wrap(slot)"), "{out}");
    }

    #[test]
    fn dedupe_keeps_ctor_call_when_struct_twin_exists() {
        let body = "pub struct Caps {\n    let value: Int\n}\n\nexport class Caps {\n    let handle: Int;\n}\n\nfn make(slot: Int): Caps {\n    return Caps(slot)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert!(out.contains("return Caps(slot)"), "{out}");
        assert!(!out.contains("Caps.wrap(slot)"), "{out}");
    }

    #[test]
    fn dedupe_keeps_struct_twin_when_ctor_calls_use_it() {
        let body = "pub struct ExperimentalFeatures {\n    let features_wgpu: Int\n    let features_webgpu: Int\n    static fn default_(): ExperimentalFeatures {\n        return ExperimentalFeatures(0, 0)\n    }\n}\n\nexport class ExperimentalFeatures {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): ExperimentalFeatures { return new ExperimentalFeatures(handle) }\n}\n\nfn decode(slot: Int): ExperimentalFeatures {\n    return ExperimentalFeatures(slot, slot)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(out.contains("pub struct ExperimentalFeatures"), "{out}");
        assert!(!out.contains("export class ExperimentalFeatures"), "{out} dropped={dropped:?}");
        assert!(out.contains("return ExperimentalFeatures(slot, slot)"), "{out}");
    }

    #[test]
    fn dedupe_drops_methodless_class_twin_when_struct_ctor_calls_use_it() {
        let body = "pub struct Pair {\n    let width: Int\n    let height: Int\n}\n\nexport class Pair {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Pair { return new Pair(handle) }\n    let width: Int\n    let height: Int\n}\n\nfn make(): Pair {\n    return Pair(1, 2)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.contains(&"class:Pair".to_string()), "{dropped:?}");
        assert!(out.contains("pub struct Pair"), "{out}");
        assert!(!out.contains("export class Pair"), "{out}");
        assert!(out.contains("return Pair(1, 2)"), "{out}");
    }

    #[test]
    fn dedupe_keeps_class_twin_with_methods_despite_struct_ctor_calls() {
        let body = "pub struct Pair {\n    let width: Int\n    let height: Int\n}\n\nexport class Pair {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Pair { return new Pair(handle) }\n    fn area(): Int { return 0 }\n}\n\nfn make(): Pair {\n    return Pair(1, 2)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(!dropped.contains(&"class:Pair".to_string()), "{dropped:?}");
        assert!(out.contains("export class Pair"), "{out}");
        assert!(out.contains("fn area(): Int"), "{out}");
    }

    #[test]
    fn dedupe_repairs_twin_struct_ctor_calls_via_wrap_block() {
        let body = "pub struct Pair {\n    let width: Int\n    let height: Int\n    static fn default_(): Pair {\n        return Pair(3, 4)\n    }\n}\n\nexport class Pair {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Pair { return new Pair(handle) }\n    fn area(): Int { return 0 }\n}\n\nfn make(): Pair {\n    return Pair(1, 2)\n}\n";
        let (out, _) = dedupe_named_declarations(body);
        assert!(!out.contains("return Pair(1, 2)"), "{out}");
        assert!(!out.contains("return Pair(3, 4)"), "{out}");
        assert!(out.contains("return Pair.__rnx_from_fields(1, 2)"), "{out}");
        assert!(out.contains("return Pair.__rnx_from_fields(3, 4)"), "{out}");
        assert!(out.contains("static fn __rnx_from_fields(width: Int, height: Int): Pair"), "{out}");
        assert!(out.contains("let __v = Pair.wrap(0)"), "{out}");
        assert!(out.contains("__v.width = width"), "{out}");
        assert!(out.contains("__v.height = height"), "{out}");
        assert!(!out.contains("__rnx_twin_"), "{out}");
        assert!(out.contains("export class Pair"), "{out}");
        assert!(out.contains("pub struct Pair"), "{out}");
    }

    #[test]
    fn dedupe_repairs_twin_ctor_calls_to_new_when_init_matches_fields() {
        let body = "pub struct Rect {\n    let x0: Float\n    let y0: Float\n    let x1: Float\n    let y1: Float\n    static fn default_(): Rect {\n        return Rect(0.0, 0.0, 1.0, 1.0)\n    }\n}\n\nexport class Rect {\n    let handle: Int;\n    init(x0: Float, y0: Float, x1: Float, y1: Float) { this.handle = 0 }\n    static fn wrap(handle: Int): Rect { return new Rect(0.0, 0.0, 0.0, 0.0) }\n    fn area(): Float { return 0.0 }\n}\n\nfn make(): Rect {\n    return Rect(1.0, 2.0, 3.0, 4.0)\n}\n";
        let (out, _) = dedupe_named_declarations(body);
        assert!(out.contains("return new Rect(1.0, 2.0, 3.0, 4.0)"), "{out}");
        assert!(out.contains("return new Rect(0.0, 0.0, 1.0, 1.0)"), "{out}");
        assert!(!out.contains("return Rect(1.0, 2.0, 3.0, 4.0)"), "{out}");
        assert!(!out.contains("__rnx_twin_"), "{out}");
    }

    #[test]
    fn dedupe_merges_enum_twins_by_variant_union() {
        let body = "pub enum DeviceType {\n    Speaker,\n    Microphone,\n    Headphones,\n    Headset,\n    Earpiece,\n    Handset,\n    HearingAid,\n    Dock,\n    Tuner,\n    Virtual,\n    Unknown,\n}\n\npub enum DeviceType {\n    Other,\n    IntegratedGpu,\n    DiscreteGpu,\n    VirtualGpu,\n    Cpu,\n}\n\nfn make(): DeviceType {\n    return DeviceType.Other\n}\n\nfn hear(): DeviceType {\n    return DeviceType.Speaker\n}\n";
        let (out, _) = dedupe_named_declarations(body);
        assert_eq!(out.matches("pub enum DeviceType").count(), 1, "{out}");
        assert!(out.contains("    Speaker,"), "{out}");
        assert!(out.contains("    Other,"), "{out}");
        assert!(out.contains("    IntegratedGpu,"), "{out}");
        assert!(out.contains("    Cpu,"), "{out}");
    }

    #[test]
    fn dedupe_prefers_typed_array_member_over_int_fallback() {
        let untyped = "export class Cluster {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Cluster { return new Cluster(handle) }\n    fn glyphs(): Array<Int> {\n    let out: Array<Int> = []\n    return out\n    }\n    fn baseline(): Float { return 0.0 }\n}\n";
        let typed = "export class Cluster {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Cluster { return new Cluster(handle) }\n    fn glyphs(): Array<Glyph> {\n    let out: Array<Glyph> = []\n    return out\n    }\n}\n";
        let body = format!("{untyped}{typed}");
        let (out, _) = dedupe_named_declarations(&body);
        assert_eq!(out.matches("export class Cluster").count(), 1, "{out}");
        assert!(out.contains("fn glyphs(): Array<Glyph>"), "{out}");
        assert!(!out.contains("fn glyphs(): Array<Int>"), "{out}");
        assert!(out.contains("fn baseline(): Float"), "{out}");
    }

    #[test]
    fn dedupe_orders_struct_twin_before_class_twin() {
        let body = "export class Pair {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Pair { return new Pair(handle) }\n    fn area(): Int { return 0 }\n}\n\npub struct Pair {\n    let width: Int\n    let height: Int\n}\n\nfn make(): Pair {\n    return Pair(1, 2)\n}\n";
        let (out, _) = dedupe_named_declarations(body);
        let struct_at = out.find("pub struct Pair").expect("struct twin kept");
        let class_at = out.find("export class Pair").expect("class twin kept");
        assert!(struct_at < class_at, "{out}");
        assert!(out.contains("return Pair.__rnx_from_fields(1, 2)"), "{out}");
    }

    #[test]
    fn dedupe_picks_enum_twin_when_variant_uses_dominate() {
        let body = "pub struct Size {\n    let width: Int\n    let height: Int\n    let depth: Int\n    let extra: Int\n    static fn default_(): Size {\n        return Size(0, 0, 0, 0)\n    }\n}\n\npub enum Size {\n    Physical(Int),\n    Logical(Float),\n}\n\nfn make(): Size {\n    return Size.Physical(3)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(out.contains("pub enum Size"), "{out}");
        assert!(!out.contains("pub struct Size"), "{out}");
        assert!(dropped.contains(&"type:Size".to_string()), "{dropped:?}");
    }

    #[test]
    fn dedupe_picks_struct_twin_when_ctor_uses_dominate() {
        let body = "pub struct Size {\n    let width: Int\n    let height: Int\n}\n\npub enum Size {\n    Physical(Int),\n    Logical(Float),\n    Other(Int),\n    More(Int),\n    EvenMore(Int),\n    Extra(Int),\n}\n\nfn make(): Size {\n    return Size(1, 2)\n}\n";
        let (out, _) = dedupe_named_declarations(body);
        assert!(out.contains("pub struct Size"), "{out}");
        assert!(!out.contains("pub enum Size"), "{out}");
    }

    #[test]
    fn dedupe_merge_skips_loser_with_malformed_member() {
        let winner = "export class Caps {\n    let handle: Int;\n    fn a(): Int { return 1 }\n    fn b(): Int { return 2 }\n    fn c(): Int { return 3 }\n}\n";
        let loser = "export class Caps {\n    let formats: Array<Int>\n    somethingElse()\n}\n";
        let body = format!("{winner}{loser}");
        let (out, dropped) = dedupe_named_declarations(&body);
        assert!(dropped.contains(&"class:Caps".to_string()), "{dropped:?}");
        assert_eq!(out.matches("export class Caps").count(), 1, "{out}");
        assert!(!out.contains("let formats: Array<Int>"), "{out}");
        assert!(!out.contains("somethingElse"), "{out}");
    }

    #[test]
    fn dedupe_drops_class_twin_when_variant_constructions_use_the_enum() {
        let body = "export class Handle {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Handle { return new Handle(handle) }\n}\n\npub enum Handle {\n    UiKit(Int),\n    AppKit(Int),\n}\n\nfn make(slot: Int): Handle {\n    return Handle.UiKit(slot)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.contains(&"class:Handle".to_string()), "{dropped:?}");
        assert_eq!(out.matches("pub enum Handle").count(), 1, "{out}");
        assert!(!out.contains("export class Handle"), "{out}");
        assert!(out.contains("return Handle.UiKit(slot)"), "{out}");
    }

    #[test]
    fn dedupe_drops_enum_twin_when_wrap_calls_use_the_class() {
        let body = "export class Handle {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Handle { return new Handle(handle) }\n}\n\npub enum Handle {\n    UiKit(Int),\n    AppKit(Int),\n}\n\nfn make(slot: Int): Handle {\n    return Handle.wrap(slot)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.contains(&"type:Handle".to_string()), "{dropped:?}");
        assert_eq!(out.matches("export class Handle").count(), 1, "{out}");
        assert!(!out.contains("pub enum Handle"), "{out}");
        assert!(out.contains("return Handle.wrap(slot)"), "{out}");
    }

    #[test]
    fn dedupe_merge_reports_conflicting_field_types_loudly() {
        let body = "export class Caps {\n    let formats: Int\n    fn a(): Int { return 1 }\n    fn b(): Int { return 2 }\n    fn c(): Int { return 3 }\n}\n\nexport class Caps {\n    let formats: String\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.contains(&"class:Caps".to_string()), "{dropped:?}");
        assert_eq!(out.matches("export class Caps").count(), 1, "{out}");
        assert!(out.contains("let formats: Int"), "{out}");
        assert!(!out.contains("let formats: String"), "{out}");
    }

    #[test]
    fn merge_repairs_wrap_arity_to_the_winning_declaration() {
        let facade = "export class DisplayHandle {\n    let handle: Int;\n    let tag: Int;\n    init(handle: Int, tag: Int) { this.handle = handle; this.tag = tag }\n    static fn wrap(handle: Int, tag: Int): DisplayHandle { return new DisplayHandle(handle, tag) }\n    fn asRaw(): Int { return this.handle }\n}\n";
        let concrete = "export class DisplayHandle {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): DisplayHandle { return new DisplayHandle(handle) }\n    static fn android(): DisplayHandle {\n    let result = 0\n    unsafe { result = rustDisplayHandleAndroid() }\n    return DisplayHandle.wrap(result, 0)\n    }\n    fn asRaw(): Int { return this.handle }\n}\n";
        let caller = "fn displayHandle(): DisplayHandle {\n    let out_slots = ByteBuffer.allocate(8) // \u{00b2} test\n    return DisplayHandle.wrap(out_slots.readInt64LE(0), 0)\n}\n";
        let combined = format!("{facade}{concrete}{caller}");
        let (deduped, dropped) = dedupe_named_declarations(&combined);
        assert_eq!(dropped, vec!["class:DisplayHandle".to_string()], "{dropped:?}");
        let merged = repair_wrap_arity(&deduped);
        assert_eq!(merged.matches("export class DisplayHandle").count(), 1, "{merged}");
        assert!(merged.contains("static fn wrap(handle: Int): DisplayHandle"), "{merged}");
        assert!(merged.contains("DisplayHandle.wrap(result)"), "{merged}");
        assert!(merged.contains("DisplayHandle.wrap(out_slots.readInt64LE(0))"), "{merged}");
        assert!(!merged.contains("DisplayHandle.wrap(result, 0)"), "{merged}");
        assert!(!merged.contains("DisplayHandle.wrap(out_slots.readInt64LE(0), 0)"), "{merged}");
    }

    #[test]
    fn dedupe_keeps_the_larger_duplicate_class() {
        let body = "export class WindowHandle {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): WindowHandle { return new WindowHandle(handle) }\n}\n\nexport class WindowHandle {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): WindowHandle { return new WindowHandle(handle) }\n    fn asRaw(): Int {\n        return this.handle\n    }\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(out.matches("export class WindowHandle").count(), 1, "{out}");
        assert!(out.contains("fn asRaw()"), "{out}");
    }

    #[test]
    fn qualified_enum_renames_declaration_fallback_and_annotation_together() {
        let body = "pub enum FfmpegContext {\n    Input(Int),\n}\n\nfn make(value: FfmpegContext?): FfmpegContext {\n    return (value ?? FfmpegContext.Input(0))\n}\n";
        let rename = BTreeMap::from([(
            "FfmpegContext".to_string(),
            "FfmpegContextEnum".to_string(),
        )]);
        let out = rename_identifiers(body, &rename, &BTreeMap::new(), &BTreeSet::new(), &BTreeSet::new());
        assert!(out.contains("pub enum FfmpegContextEnum {"), "{out}");
        assert!(out.contains("value: FfmpegContextEnum?"), "{out}");
        assert!(out.contains("FfmpegContextEnum.Input(0)"), "{out}");
    }

    #[test]
    fn exported_fn_names_excludes_class_methods() {
        let source = "export fn free(): Int {\n    return 1\n}\nexport class Holder {\n    static fn wrap(): Holder {\n        return new Holder()\n    }\n}\n";
        let names = exported_fn_names(source);
        assert!(names.contains("free"), "{names:?}");
        assert!(!names.contains("wrap"), "{names:?}");
    }

    #[test]
    fn shims_export_names_present_in_the_bridge() {
        let base = crate::scratch::dir("layout-shim-symmetry");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "wgpu\twgpu\t\n",
        ).unwrap();
        std::fs::write(
            wrapper_dir.join("wgpu.rnx"),
            "export fn isBrowserWebgpuSupported(): Bool {\n    return true\n}\nfn newInstanceWithWebgpuDetection(): Int {\n    return 1\n}\nexport { newInstanceWithWebgpuDetection }\n",
        ).unwrap();
        let digest = format!("shim-symmetry-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        let shim = std::fs::read_to_string(dir.join("wgpu.rnx")).unwrap();
        assert!(bridge.contains("export fn WgpuisBrowserWebgpuSupported(): Bool"), "{bridge}");
        assert!(shim.contains("export { WgpuisBrowserWebgpuSupported as isBrowserWebgpuSupported }"), "{shim}");
        assert!(shim.contains("export { WgpunewInstanceWithWebgpuDetection as newInstanceWithWebgpuDetection }"), "{shim}");
        for line in shim.lines().filter(|line| line.starts_with("export {")) {
            let name = line
                .split("export { ")
                .nth(1)
                .and_then(|rest| rest.split(" as ").next())
                .unwrap_or("");
            assert!(bridge.contains(&format!("fn {name}(")) || bridge.contains(&format!("class {name} ")), "missing {name} in bridge: {bridge}");
        }
    }

    #[test]
    fn layout_shim_exports_routed_local_alias() {
        let base = crate::scratch::dir("layout-routed-local-alias");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "vello_cpu\tvello_cpu\tKurboAffine,Affine=KurboAffine\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("vello_cpu.rnx"),
            "pub struct KurboAffine {\n    let a: Float\n    let b: Float\n    let c: Float\n    let d: Float\n    let e: Float\n    let f: Float\n}\n",
        )
        .unwrap();
        let digest = format!("routed-local-alias-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert!(bridge.contains("pub struct VelloCpuKurboAffine {"), "{bridge}");
        let shim = std::fs::read_to_string(dir.join("vello_cpu.rnx")).unwrap();
        assert!(shim.contains("export { VelloCpuKurboAffine as KurboAffine }"), "{shim}");
        assert!(shim.contains("export { VelloCpuKurboAffine as Affine }"), "{shim}");
    }

    #[test]
    fn layout_shim_alias_collision_is_loud_and_keeps_canonical() {
        let base = crate::scratch::dir("layout-routed-alias-collision");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "vello_cpu\tvello_cpu\tKurboAffine,Affine,Affine=KurboAffine\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("vello_cpu.rnx"),
            "pub struct KurboAffine {\n    let a: Float\n}\n\npub struct Affine {\n    let x: Float\n}\n",
        )
        .unwrap();
        let digest = format!("routed-alias-collision-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let shim = std::fs::read_to_string(dir.join("vello_cpu.rnx")).unwrap();
        assert!(shim.contains("export { VelloCpuAffine as Affine }"), "{shim}");
        assert!(!shim.contains("export { VelloCpuKurboAffine as Affine }"), "{shim}");
        assert!(shim.contains("export { VelloCpuKurboAffine as KurboAffine }"), "{shim}");
        let report = std::fs::read_to_string(dir.join("dedupe.unsupported.md")).unwrap_or_default();
        assert!(report.contains("alias-collision:vello_cpu::Affine"), "{report}");
    }

    #[test]
    fn layout_same_local_name_distinct_types_keep_defined_shim_exports() {
        let base = crate::scratch::dir("layout-distinct-local-names");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "alpha\talpha\tImageFormat\nbeta\tbeta\tImageFormat\ngamma\tgamma\tImageFormat\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("alpha.rnx"),
            "pub enum ImageFormat {\n    Rgba8,\n}\n\nfn makeAlpha(): ImageFormat {\n    return ImageFormat.Rgba8\n}\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("beta.rnx"),
            "export class ImageFormat {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): ImageFormat { return new ImageFormat(handle) }\n}\n\nexport fn allBits(): Int {\n    return 1\n}\n\nexport { allBits as all }\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("gamma.rnx"),
            "pub struct ImageFormat {\n    let width: Int\n}\n\nfn makeGamma(): ImageFormat {\n    return ImageFormat(1)\n}\n",
        )
        .unwrap();
        let digest = format!("distinct-local-names-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert!(bridge.contains("pub enum AlphaImageFormat {"), "{bridge}");
        assert!(bridge.contains("export class BetaImageFormat {"), "{bridge}");
        assert!(bridge.contains("pub struct GammaImageFormat {"), "{bridge}");
        let mut defined = declared_type_names(&bridge);
        defined.extend(exported_fn_names(&bridge));
        for module in ["alpha", "beta", "gamma"] {
            let shim = std::fs::read_to_string(dir.join(format!("{module}.rnx"))).unwrap();
            assert!(shim.contains("as ImageFormat }"), "{module} shim: {shim}");
            for line in shim.lines().filter(|line| line.starts_with("export {")) {
                let name = line
                    .split("export { ")
                    .nth(1)
                    .and_then(|rest| rest.split(" as ").next())
                    .unwrap_or("");
                assert!(defined.contains(name), "shim export {name} has no defining declaration in bridge: {bridge}");
            }
        }
        let beta_shim = std::fs::read_to_string(dir.join("beta.rnx")).unwrap();
        assert!(!beta_shim.contains("export { all as all }"), "{beta_shim}");
    }

    #[test]
    fn layout_retargets_twin_ctor_calls_by_declared_shape() {
        let base = crate::scratch::dir("layout-twin-ctor-retarget");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "alpha\talpha\tLimits,Holder\nbeta\tbeta\tLimits,Holder\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("alpha.rnx"),
            "pub struct Limits {\n    let a: Int\n    let b: Int\n    let c: Int\n}\n\npub struct Holder {\n    let lim: Limits\n    static fn default_(): Holder {\n        return Holder(Limits(1, 2, 3))\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("beta.rnx"),
            "pub struct Limits {\n    let bytes: Int\n}\n\npub struct Holder {\n    let lim: Limits?\n    static fn default_(): Holder {\n        let held: Limits? = null\n        held = Limits(1, 2, 3)\n        return Holder(held)\n    }\n}\n",
        )
        .unwrap();
        let digest = format!("twin-ctor-retarget-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert!(bridge.contains("pub struct AlphaLimits {"), "{bridge}");
        assert!(bridge.contains("pub struct BetaLimits {"), "{bridge}");
        let beta_holder = bridge.split("pub struct BetaHolder {").nth(1).unwrap_or("");
        let beta_holder = beta_holder.split("\n}\n").next().unwrap_or("");
        assert!(beta_holder.contains("let lim: AlphaLimits?"), "{beta_holder}");
        assert!(beta_holder.contains("let held: AlphaLimits? = null"), "{beta_holder}");
        assert!(beta_holder.contains("held = AlphaLimits(1, 2, 3)"), "{beta_holder}");
        assert!(!bridge.contains("BetaLimits(1, 2, 3)"), "{bridge}");
        let alpha_holder = bridge.split("pub struct AlphaHolder {").nth(1).unwrap_or("");
        let alpha_holder = alpha_holder.split("\n}\n").next().unwrap_or("");
        assert!(alpha_holder.contains("let lim: AlphaLimits"), "{alpha_holder}");
        assert!(alpha_holder.contains("AlphaLimits(1, 2, 3)"), "{alpha_holder}");
    }

    #[test]
    fn layout_collapses_class_twin_to_the_canonical_enum_of_the_same_local_name() {
        let base = crate::scratch::dir("layout-enum-collapse");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "alpha\talpha\tBlendFactor\ngamma\tgamma\tZero\nbeta\tbeta\tBlendFactor\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("alpha.rnx"),
            "pub enum BlendFactor {\n    Zero,\n    One,\n}\n\nfn makeAlpha(): BlendFactor {\n    return BlendFactor.One\n}\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("beta.rnx"),
            "export class BlendFactor {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): BlendFactor { return new BlendFactor(handle) }\n}\n\npub struct Holder {\n    let factor: BlendFactor\n}\n\nfn readBeta(): BlendFactor {\n    return BlendFactor.Zero\n}\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("gamma.rnx"),
            "pub struct Zero {\n    let value: Int\n}\n",
        )
        .unwrap();
        let digest = format!("enum-collapse-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert_eq!(bridge.matches("pub enum AlphaBlendFactor").count(), 1, "{bridge}");
        assert!(!bridge.contains("class AlphaBlendFactor"), "{bridge}");
        assert!(!bridge.contains("BetaBlendFactor"), "{bridge}");
        assert!(bridge.contains("return AlphaBlendFactor.Zero"), "{bridge}");
        assert!(bridge.contains("return AlphaBlendFactor.One"), "{bridge}");
        assert!(bridge.contains("let factor: AlphaBlendFactor"), "{bridge}");
        assert!(!bridge.contains("AlphaBlendFactor.GammaZero"), "{bridge}");
    }

    #[test]
    fn layout_keeps_class_twin_when_class_use_reaches_the_type_outside_its_decl() {
        let base = crate::scratch::dir("layout-enum-collapse-guard");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "alpha\talpha\tThing\nbeta\tbeta\tThing\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("alpha.rnx"),
            "pub enum Thing {\n    A,\n    B,\n}\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("beta.rnx"),
            "export class Thing {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Thing { return new Thing(handle) }\n}\n\nfn make(): Thing {\n    return Thing.wrap(1)\n}\n\nfn read(): Thing {\n    return Thing.A\n}\n",
        )
        .unwrap();
        let digest = format!("enum-collapse-guard-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert!(bridge.contains("pub enum AlphaThing"), "{bridge}");
        assert!(bridge.contains("export class BetaThing"), "{bridge}");
        assert!(bridge.contains("return BetaThing.wrap(1)"), "{bridge}");
        assert!(bridge.contains("return AlphaThing.A"), "{bridge}");
    }

    #[test]
    fn layout_retargets_variant_blocks_when_the_local_name_collides_with_a_class() {
        let base = crate::scratch::dir("layout-enum-blocked");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "alpha\talpha\tBuffer\nbeta\tbeta\tBuffer,Binding,Holder\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("alpha.rnx"),
            "pub enum Buffer {\n    Default,\n    Fixed(Int),\n}\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("beta.rnx"),
            "export class Buffer {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Buffer { return new Buffer(handle) }\n}\n\nexport class Binding {\n    let size: Buffer\n    fn get(): Buffer { return Buffer.wrap(1) }\n}\n\npub struct Holder {\n    let buffer: Buffer\n    static fn make(): Holder {\n        let value = Buffer.Default\n        return Holder(value)\n    }\n}\n",
        )
        .unwrap();
        let digest = format!("enum-blocked-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert!(bridge.contains("pub enum AlphaBuffer"), "{bridge}");
        assert!(bridge.contains("export class BetaBuffer"), "{bridge}");
        assert!(bridge.contains("let size: BetaBuffer"), "{bridge}");
        assert!(bridge.contains("return BetaBuffer.wrap(1)"), "{bridge}");
        assert!(bridge.contains("let buffer: AlphaBuffer"), "{bridge}");
        assert!(bridge.contains("let value = AlphaBuffer.Default"), "{bridge}");
        assert!(!bridge.contains("let value = BetaBuffer.Default"), "{bridge}");
    }

    #[test]
    fn layout_keeps_owner_canonical_class_refs_from_a_same_named_enum_chunk() {
        let base = crate::scratch::dir("layout-owner-canonical-opaque");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "ffmpeg\tffmpeg\tLevel,RenderSettings\nvello_cpu\tvello_cpu\tLevel,RenderSettings\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("ffmpeg.rnx"),
            "pub enum Level {\n    Quiet,\n    Trace,\n}\n\npub struct RenderSettings {\n    let level: VelloCpuLevel\n    let num_threads: Int\n    static fn default_(): RenderSettings {\n        let out_slots = ByteBuffer.allocate(16)\n        return RenderSettings(VelloCpuLevel.wrap(out_slots.readInt64LE(0)), out_slots.readInt64LE(8))\n    }\n}\n\nfn current(): Level {\n    return Level.Trace\n}\n",
        )
        .unwrap();
        std::fs::write(
            wrapper_dir.join("vello_cpu.rnx"),
            "export class Level {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Level { return new Level(handle) }\n}\n",
        )
        .unwrap();
        let digest = format!("owner-canonical-opaque-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        assert!(bridge.contains("pub enum FfmpegLevel {"), "{bridge}");
        assert!(bridge.contains("export class VelloCpuLevel {"), "{bridge}");
        assert!(bridge.contains("let level: VelloCpuLevel"), "{bridge}");
        assert!(
            bridge.contains("return FfmpegRenderSettings(VelloCpuLevel.wrap(out_slots.readInt64LE(0)), out_slots.readInt64LE(8))"),
            "{bridge}"
        );
        assert!(bridge.contains("return FfmpegLevel.Trace"), "{bridge}");
        assert!(!bridge.contains("FfmpegLevel.wrap("), "{bridge}");
        assert!(!bridge.contains("FfmpegLevel(out_slots"), "{bridge}");
    }

    #[test]
    fn publish_dir_replaces_only_missing_targets() {
        let base = crate::scratch::dir("layout-publish");
        let staged = staging_path(&base, "stage");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("bridge.rnx"), "one").unwrap();
        let target = base.join("target");
        publish_dir(&staged, &target).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("bridge.rnx")).unwrap(), "one");

        let staged_again = staging_path(&base, "stage");
        std::fs::create_dir_all(&staged_again).unwrap();
        std::fs::write(staged_again.join("bridge.rnx"), "two").unwrap();
        publish_dir(&staged_again, &target).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("bridge.rnx")).unwrap(), "one");
        assert!(!staged_again.exists());
    }

    #[test]
    fn parallel_map_weighted_keeps_index_order_for_few_large_items() {
        let items: Vec<String> = (0..3).map(|i| format!("item{i}-{}", "x".repeat(50_000))).collect();
        let expected: Vec<String> = items.iter().map(|item| item.to_uppercase()).collect();
        let parallel = parallel_map_weighted(&items, String::len, 1024, true, |item| item.to_uppercase());
        assert_eq!(parallel, expected);
        let small = parallel_map_weighted(&["a".to_string()], String::len, 1024, true, |item| item.to_uppercase());
        assert_eq!(small, vec!["A".to_string()]);
    }

    #[test]
    fn parallel_dedupe_matches_serial_on_large_body() {
        if std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) < 2 {
            return;
        }
        let mut body = String::new();
        for i in 0..4000 {
            body.push_str(&format!(
                "export class Solo{i} {{\n    let handle: Int;\n    init(handle: Int) {{ this.handle = handle }}\n    static fn wrap(handle: Int): Solo{i} {{ return new Solo{i}(handle) }}\n    fn value{i}(): Int {{ return {i} }}\n}}\n"
            ));
            body.push_str("export class Shared {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n}\n");
            body.push_str("pub struct Twin {\n    let width: Int\n    let height: Int\n}\n\nexport class Twin {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Twin { return new Twin(handle) }\n}\n\nfn useTwin(): Twin {\n    return Twin(1, 2)\n}\n");
            body.push_str("pub enum Mode {\n    On,\n    Off,\n}\n\nexport class Mode {\n    let handle: Int;\n    init(handle: Int) { this.handle = handle }\n    static fn wrap(handle: Int): Mode { return new Mode(handle) }\n}\n\nfn readMode(): Mode {\n    return Mode.On\n}\n");
        }
        assert!(body.lines().count() >= 100_000, "lines={}", body.lines().count());
        let (serial_out, serial_dropped) = dedupe_named_declarations_parallel(&body, false);
        let (parallel_out, parallel_dropped) = dedupe_named_declarations_parallel(&body, true);
        assert_eq!(parallel_out, serial_out);
        assert_eq!(parallel_dropped, serial_dropped);
        assert!(parallel_out.contains("pub struct Twin"), "struct twin kept");
        assert!(!parallel_out.contains("export class Twin"), "class twin dropped for struct ctor calls");
        assert_eq!(parallel_out.matches("export class Shared").count(), 1);
        assert!(!parallel_out.contains("export class Mode"), "class twin dropped for variant use");
    }

    #[test]
    fn repair_twin_ctor_calls_retargets_on_large_body() {
        if std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) < 2 {
            return;
        }
        let mut body = String::from(
            "pub struct AlphaLimits {\n    let a: Int\n    let b: Int\n    let c: Int\n}\n\npub struct BetaLimits {\n    let bytes: Int\n}\n\npub struct BetaHolder {\n    let lim: BetaLimits?\n    static fn default_(): BetaHolder {\n        let held: BetaLimits? = null\n        held = BetaLimits(1, 2, 3)\n        return BetaHolder(held)\n    }\n}\n",
        );
        for i in 0..34_000 {
            body.push_str(&format!("pub struct Filler{i} {{\n    let value: Int\n}}\n"));
        }
        assert!(body.lines().count() >= 100_000, "lines={}", body.lines().count());
        let local_by_canonical = BTreeMap::from([
            ("AlphaLimits".to_string(), BTreeSet::from(["Limits".to_string()])),
            ("BetaLimits".to_string(), BTreeSet::from(["Limits".to_string()])),
        ]);
        let repaired = repair_twin_ctor_calls(&body, &local_by_canonical);
        assert!(repaired.contains("held = AlphaLimits(1, 2, 3)"), "retargeted call missing");
        assert!(!repaired.contains("BetaLimits(1, 2, 3)"), "old call kept");
    }

    #[test]
    fn link_wrappers_into_materializes_every_file_in_both_roots() {
        let base = crate::scratch::dir("layout-link-wrappers");
        let global = base.join("global");
        for i in 0..20 {
            let dir = global.join(format!("sub{}", i % 3));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("file{i}.rnx")), format!("content {i}\n")).unwrap();
        }
        let root_a = base.join("a");
        let root_b = base.join("b");
        std::fs::create_dir_all(root_a.join("sub0")).unwrap();
        std::fs::write(root_a.join("sub0/file0.rnx"), "stale\n").unwrap();
        link_wrappers_into(&[root_a.clone(), root_b.clone()], &global);
        for i in 0..20 {
            let relative = format!("sub{}/file{i}.rnx", i % 3);
            for root in [&root_a, &root_b] {
                assert_eq!(
                    std::fs::read_to_string(root.join(&relative)).unwrap(),
                    format!("content {i}\n"),
                    "{relative} in {}",
                    root.display()
                );
            }
        }
        #[cfg(unix)]
        assert!(
            std::fs::symlink_metadata(root_a.join("sub0/file0.rnx")).unwrap().file_type().is_symlink(),
            "warm-hit linking should symlink on unix"
        );
    }

    #[test]
    fn layout_three_large_files_keep_canonical_names_and_shims() {
        let base = crate::scratch::dir("layout-three-large-files");
        let wrapper_dir = base.join("wrappers");
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(
            wrapper_dir.join("_manifest.tsv"),
            "alpha\talpha\t\nbeta\tbeta\t\ngamma\tgamma\t\n",
        )
        .unwrap();
        for module in ["alpha", "beta", "gamma"] {
            let mut source = String::new();
            for i in 0..300 {
                source.push_str(&format!(
                    "pub struct Item{i} {{\n    let value: Int\n}}\n\nfn make{i}(): Item{i} {{\n    return Item{i}(0)\n}}\n"
                ));
            }
            std::fs::write(wrapper_dir.join(format!("{module}.rnx")), source).unwrap();
        }
        let digest = format!("three-large-files-{}", std::process::id());
        let dir = generate_build_layout(&wrapper_dir, &digest, None, &BTreeSet::new()).unwrap();
        let bridge = std::fs::read_to_string(dir.join("bridge.rnx")).unwrap();
        for prefix in ["Alpha", "Beta", "Gamma"] {
            assert!(bridge.contains(&format!("pub struct {prefix}Item0 {{")), "{prefix} first decl missing");
            assert!(bridge.contains(&format!("pub struct {prefix}Item299 {{")), "{prefix} last decl missing");
        }
        let mut defined = declared_type_names(&bridge);
        defined.extend(exported_fn_names(&bridge));
        for module in ["alpha", "beta", "gamma"] {
            let shim = std::fs::read_to_string(dir.join(format!("{module}.rnx"))).unwrap();
            assert!(shim.contains("as Item299 }"), "{module} shim: {shim}");
            for line in shim.lines().filter(|line| line.starts_with("export {")) {
                let name = line
                    .split("export { ")
                    .nth(1)
                    .and_then(|rest| rest.split(" as ").next())
                    .unwrap_or("");
                assert!(defined.contains(name), "shim export {name} has no defining declaration in bridge");
            }
        }
    }

}
