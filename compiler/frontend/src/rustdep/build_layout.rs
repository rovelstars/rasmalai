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
    if parallel && items.len() >= 4 {
        use rayon::prelude::*;
        items.par_iter().map(|item| f(item)).collect()
    } else {
        items.iter().map(|item| f(item)).collect()
    }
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

const LAYOUT_VERSION: u32 = 5;

pub fn build_digest(
    wrapper_digest: &str,
    surfaces: &BTreeMap<String, String>,
    monomorphs: &BTreeMap<String, Vec<Vec<String>>>,
    used: &BTreeSet<String>,
    inputs: &BridgeInputs,
) -> String {
    let mut material = format!("layout:{LAYOUT_VERSION}\nwrapper:{wrapper_digest}\n");
    material.push_str(&format!("abi:{}\n", crate::rustdep::graph::BRIDGE_ABI_VERSION));
    material.push_str(&format!("rnx:{}\n", env!("CARGO_PKG_VERSION")));
    material.push_str(&format!("rustc:{}\nllvm:{}\nhost:{}\n", inputs.rustc_version, inputs.llvm_version, inputs.host));
    material.push_str(&format!("profile:{:?}\nlto:{:?}\n", inputs.profile, inputs.lto));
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

fn read_manifest(wrapper_dir: &Path) -> BTreeMap<String, (String, Vec<String>)> {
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
            let types = fields.next().unwrap_or("")
                .split(',').filter(|name| !name.is_empty()).map(str::to_string).collect();
            manifest.insert(module.to_string(), (owner.to_string(), types));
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
    let mut conflict = false;
    let mut appended: Vec<Vec<String>> = Vec::new();
    for loser_lines in losers {
        let Some((_, loser_members, _)) = split_decl_members(loser_lines) else { continue };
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
                Some(_) => conflict = true,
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
    let results = parallel_map_chunks(&ranges, true, |(start, end)| {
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
    by_name: BTreeMap<String, (bool, bool)>,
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
) -> (BTreeSet<usize>, BTreeSet<usize>) {
    let mut variant_hits: BTreeSet<usize> = BTreeSet::new();
    let mut class_hits: BTreeSet<usize> = BTreeSet::new();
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
                    if prev_ok {
                        class_hits.insert(candidate);
                    }
                    if cursor >= 4 && &bytes[cursor - 4..cursor] == b"new " {
                        class_hits.insert(candidate);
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
    (variant_hits, class_hits)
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
    let hits = parallel_map_chunks(&chunk_indices, parallel, |&index| {
        let lines = match &chunks[index] {
            Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
        };
        scan_twin_lines(lines, &trie_children, &trie_terminal, &variants)
    });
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
    for (index, (variant_hits, class_hits)) in hits.iter().enumerate() {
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
    }
    let mut by_name: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for (index, name) in names.iter().enumerate() {
        by_name.insert(name.clone(), (variant_use[index], class_use[index]));
    }
    Some(TwinProbeFacts { by_name, names, variants, trie_children, trie_terminal })
}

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
        winners.insert(key.clone(), winner);
        for &index in indices {
            if index != winner {
                keep[index] = false;
            }
        }
        if indices.len() > 1 && !mergeable_decl(key) {
            if !dropped.contains(key) {
                dropped.push(key.clone());
            }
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
        if (conflict || other_kind) && !dropped.contains(key) {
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
                if let Some((snapshot_variant, _)) = facts_hit {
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
                if let Some((_, snapshot_class)) = facts_hit {
                    snapshot_class || appended_class_names.contains(&name)
                } else {
                let wrap_needle = format!("{name}.wrap(");
                let new_needle = format!("new {name}(");
                let needle = format!("{name}(");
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
                        let bytes = probe_line.as_bytes();
                        let mut search = 0usize;
                        while let Some(rel) = probe_line[search..].find(&needle) {
                            let start = search + rel;
                            if probe_line_ok(bytes, start) {
                                found = true;
                                break 'class_probe;
                            }
                            search = start + 1;
                        }
                    }
                }
                found
                }
            };
            if variant_use && !class_use {
                for &index in &class_indices {
                    keep[index] = false;
                }
                if !dropped.contains(&class_key) {
                    dropped.push(class_key);
                }
            } else if class_use && !variant_use {
                for &index in &struct_indices {
                    keep[index] = false;
                }
                if !dropped.contains(&struct_key) {
                    dropped.push(struct_key);
                }
            } else if !dropped.contains(&struct_key) {
                dropped.push(struct_key);
            }
            continue;
        }
        let drop_class_twin = {
            let class_indices: Vec<usize> = groups.get(&class_key).cloned().unwrap_or_default();
            let class_has_methods = match &chunks[class_winner] {
                Chunk::Decl(_, lines) => split_decl_members(lines).is_some_and(|(_, members, _)| {
                    members.iter().any(|member| {
                        let key = member_key(member);
                        key.starts_with("fn:") && key != "fn:wrap"
                    })
                }),
                Chunk::Plain(_) => false,
            };
            let struct_field_count = match &chunks[winners[&struct_key]] {
                Chunk::Decl(_, lines) => split_decl_members(lines)
                    .map(|(_, members, _)| members.iter().filter(|member| member_key(member).starts_with("let:")).count())
                    .unwrap_or(0),
                Chunk::Plain(_) => 0,
            };
            let mut struct_ctor_use = false;
            let mut class_handle_use = false;
            if struct_field_count >= 2 && !class_has_methods {
                let twin: BTreeSet<usize> = class_indices.iter().copied().chain(struct_indices.iter().copied()).collect();
                let wrap_needle = format!("{name}.wrap(");
                let new_needle = format!("new {name}(");
                'ctor_probe: for (index, chunk) in chunks.iter().enumerate() {
                    if twin.contains(&index) {
                        continue;
                    }
                    let lines = match chunk {
                        Chunk::Plain(lines) | Chunk::Decl(_, lines) => lines,
                    };
                    for line in lines {
                        if line.contains(&wrap_needle) || line.contains(&new_needle) {
                            class_handle_use = true;
                        }
                        let bytes = line.as_bytes();
                        let mut search = 0usize;
                        while let Some(rel) = line[search..].find(name.as_str()) {
                            let start = search + rel;
                            let end = start + name.len();
                            search = end;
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
                if !dropped.contains(&class_key) {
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
                let (variant_hits, class_hits) = scan_twin_lines(member, &facts.trie_children, &facts.trie_terminal, &facts.variants);
                for candidate in variant_hits {
                    appended_variant_names.insert(facts.names[candidate].clone());
                }
                for candidate in class_hits {
                    appended_class_names.insert(facts.names[candidate].clone());
                }
            }
        }
        if conflict && !dropped.contains(&struct_key) {
            dropped.push(struct_key);
        }
    }
    layout_timing_point("layout dedupe twin-probes+merge", twin_started);
    let output_started = std::time::Instant::now();
    let mut out = String::new();
    for (index, chunk) in chunks.iter().enumerate() {
        if !keep[index] {
            continue;
        }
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
    if targets.is_empty() {
        return body.to_string();
    }
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut idx = 0usize;
    let mut copied = 0usize;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if !(byte.is_ascii_alphabetic() || byte == b'_') {
            idx += 1;
            continue;
        }
        let start = idx;
        while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
            idx += 1;
        }
        let token = &body[start..idx];
        if !targets.contains(token) {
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
        let mut commas = 0usize;
        while end < bytes.len() && depth > 0 {
            match bytes[end] {
                b'(' | b'[' | b'<' => depth += 1,
                b')' | b']' | b'>' => depth -= 1,
                b',' if depth == 1 => commas += 1,
                _ => {}
            }
            end += 1;
        }
        if depth != 0 || commas > 0 {
            continue;
        }
        out.push_str(&body[copied..idx]);
        out.push_str(".wrap");
        copied = idx;
    }
    out.push_str(&body[copied..]);
    out
}

fn struct_block(source: &str, name: &str) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    let start = lines.iter().position(|line| {
        let trimmed = line.trim_start();
        trimmed == format!("pub struct {name} {{")
    })?;
    let mut out = String::new();
    for line in &lines[start..] {
        out.push_str(line);
        out.push('\n');
        if line.trim() == "}" {
            break;
        }
    }
    Some(out)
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
        let window_end = (block_start + 4000).min(body.len());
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

fn replace_doubled_classes_with_structs(body: &str) -> String {
    let structs: BTreeSet<String> = body.lines()
        .filter_map(|line| {
            let trimmed = line.trim_start().strip_prefix("pub struct ")?;
            let name = trimmed.trim_end_matches(" {").trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect();
    let classes: BTreeSet<String> = body.lines()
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
    let mut out = String::new();
    let mut lines = body.lines().peekable();
    while let Some(line) = lines.next() {
        let class_name = line.trim_start().strip_prefix("export class ")
            .and_then(|rest| rest.strip_suffix(" {"))
            .map(str::trim);
        if let Some(class_name) = class_name
            && let Some(base) = pairs.get(class_name)
            && let Some(block) = struct_block(body, base)
        {
            let block = block.replacen(
                &format!("pub struct {base} {{"),
                &format!("pub struct {class_name} {{"),
                1,
            );
            out.push_str(&block);
            let mut depth = 1usize;
            while depth > 0
                && let Some(next) = lines.next()
            {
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

fn source_decls(source: &str) -> BTreeMap<String, Vec<(String, BTreeSet<String>)>> {
    source_decls_and_spans(source).0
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
    let parallel_layout = layout_workers > 1 && files.len() >= 4;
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
    let name_parts = parallel_map_chunks(&name_entries, parallel_layout, |((module, _), source)| {
        let mut part: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let Some(source) = source else { return part };
        let owner = manifest.get(module)
            .map(|(owner, _)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string());
        let mut names = declared_type_names(source);
        if let Some((_, types)) = manifest.get(module) {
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
            .map(|(owner, _)| owner.clone())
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
            .map(|(owner, _)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string())
    };
    let alias_parts = parallel_map_chunks(&sources, parallel_layout, |(module, source)| {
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
    let decl_parts = parallel_map_chunks(&sources, parallel_layout, |(module, source)| {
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
        let probe_parts = parallel_map_chunks(&sources, parallel_layout, |(module, source)| {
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
    let renamed_parts = parallel_map_chunks(&sources, parallel_layout, |(module, source)| {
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
            .map(|(owner, _)| owner.clone())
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
                    canonical.contains(&own).then_some((name.clone(), own))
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
        let mut reverse: BTreeMap<String, String> = rename.iter()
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
        if let Some((_, types)) = manifest.get(module) {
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
        (module.clone(), module_imports, renamed, has_facade, shim_entries)
    });
    let mut imports: Vec<String> = Vec::new();
    let mut seen_imports: BTreeSet<String> = BTreeSet::new();
    let mut seen_import_lines: BTreeSet<String> = BTreeSet::new();
    let mut bodies: Vec<(String, String, bool)> = Vec::new();
    let mut shims: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (module, module_imports, renamed, has_facade, shim_entries) in renamed_parts {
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
    let (deduped, dropped_decls) = dedupe_named_declarations_parallel(&combined, parallel_layout);
    layout_timing_point(&format!("layout build dedupe combined_bytes={}", combined.len()), dedupe_started);
    let write_started = std::time::Instant::now();
    bridge.push_str(&repair_wrap_arity(&deduped));
    bridge.push('\n');
    let available = exported_names(&bridge);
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
    layout_timing_point("layout build write-out+publish", write_started);
    Ok(dir)
}

const WRAPPER_INDEX_VERSION: u32 = 1;

fn wrapper_index_dir() -> PathBuf {
    rustdoc::wrappers_root().join("_index")
}

fn valid_wrapper_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

fn wrapper_fingerprint(
    surface_digests: &BTreeMap<String, String>,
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
        "widx:{WRAPPER_INDEX_VERSION}\nabi:{}\ngen:{}\nrnx:{}\nrustc:{}\nllvm:{}\nhost:{}\nasync:{}\nnative:{}\nmain:{:?}\n",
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
    let parallel = inputs.effective_jobs() > 1 && items.len() >= 4;
    let module_entries: Vec<(&String, &Vec<RustItem>)> = items.iter().collect();
    let subhashes = parallel_map_chunks(&module_entries, parallel, |(module, module_items)| {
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
    for root in roots {
        for source in &files {
            let Ok(relative) = source.strip_prefix(global) else { continue };
            let target = root.join(relative);
            let _ = std::fs::remove_file(&target);
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            #[cfg(unix)]
            let linked = std::os::unix::fs::symlink(source, &target).is_ok();
            #[cfg(windows)]
            let linked = std::os::windows::fs::symlink_file(source, &target).is_ok();
            #[cfg(not(any(unix, windows)))]
            let linked = false;
            if !linked {
                let _ = std::fs::copy(source, &target);
            }
        }
    }
}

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
    let fingerprint = wrapper_fingerprint(surface_digests, monomorphs, inputs, items, traits, &externals, &constructors, &methods, &media_modules, &module_crates);
    layout_timing_point(&format!("layout ensure wrapper-fingerprint fp={fingerprint}"), fingerprint_started);
    let used_started = std::time::Instant::now();
    let used = layout_used_paths(root, items, inputs.requests.iter().map(|request| request.name.as_str()));
    layout_timing_point(&format!("layout ensure used-paths used={}", used.len()), used_started);
    if let Some((cached_digest, _cached_preserved)) = read_wrapper_index(&fingerprint)
        && rustdoc::wrappers_root().join(&cached_digest).join("_manifest.tsv").is_file()
    {
        let digest = build_digest(&cached_digest, surface_digests, monomorphs, &used, inputs);
        if builds_root().join(&digest).is_dir() {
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
            return Ok(digest);
        }
    }
    let wrappers_started = std::time::Instant::now();
    let (_, wrapper_digest, preserved) = rustdoc::generate_wrappers_with_digest_promise_methods_jobs(root, key, items, traits, monomorphs, inputs.async_promise(), inputs.native_trace_enabled(), inputs.main_class(), &externals, &constructors, &methods, &media_modules, &module_crates, inputs.effective_jobs())?;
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
    let digest = build_digest(&wrapper_digest, surface_digests, monomorphs, &used, inputs);
    layout_timing_point(&format!("layout ensure build-digest digest={digest} exists={}", builds_root().join(&digest).is_dir()), digest_started);
    let build_started = std::time::Instant::now();
    generate_build_layout(&rustdoc::wrappers_root().join(&wrapper_digest), &digest, Some(&used), &preserved)?;
    layout_timing_point("layout ensure generate_build_layout", build_started);
    let marker = crate::rustdep::bridge::bridge_dir(root, key).join("wrapper-layout");
    std::fs::write(marker, &digest).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write wrapper layout marker: {e}"))
    })?;
    write_wrapper_index(&fingerprint, &wrapper_digest, &preserved);
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn dedupe_keeps_ctor_call_when_struct_twin_exists() {
        let body = "pub struct Caps {\n    let value: Int\n}\n\nexport class Caps {\n    let handle: Int;\n}\n\nfn make(slot: Int): Caps {\n    return Caps(slot)\n}\n";
        let (out, dropped) = dedupe_named_declarations(body);
        assert!(dropped.is_empty(), "{dropped:?}");
        assert!(out.contains("return Caps(slot)"), "{out}");
        assert!(!out.contains("Caps.wrap(slot)"), "{out}");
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
        let caller = "fn displayHandle(): DisplayHandle {\n    let out_slots = ByteBuffer.allocate(8) // ² test\n    return DisplayHandle.wrap(out_slots.readInt64LE(0), 0)\n}\n";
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
}
