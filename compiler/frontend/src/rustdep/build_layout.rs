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

const LAYOUT_VERSION: u32 = 2;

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
    let chars: Vec<char> = line.chars().collect();
    let mut state = if *in_block_comment { 2u8 } else { 0u8 };
    let mut delta = 0i64;
    let mut i = 0;
    while i < chars.len() {
        match state {
            0 => match chars[i] {
                '/' if chars.get(i + 1) == Some(&'/') => {
                    state = 1;
                    i += 2;
                }
                '/' if chars.get(i + 1) == Some(&'*') => {
                    state = 2;
                    i += 2;
                }
                '"' => {
                    state = 3;
                    i += 1;
                }
                '\'' => {
                    state = 4;
                    i += 1;
                }
                '{' => {
                    delta += 1;
                    i += 1;
                }
                '}' => {
                    delta -= 1;
                    i += 1;
                }
                _ => i += 1,
            },
            1 => i = chars.len(),
            2 => {
                if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    state = 0;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            3 => {
                if chars[i] == '\\' {
                    i += 2;
                } else if chars[i] == '"' {
                    state = 0;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            _ => {
                if chars[i] == '\\' {
                    i += 2;
                } else if chars[i] == '\'' {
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

fn flush_pending(out: &mut String, pending: &mut Vec<String>) {
    for line in pending.drain(..) {
        out.push_str(&line);
        out.push('\n');
    }
}

fn dedupe_named_declarations(body: &str, emitted: &mut BTreeSet<String>) -> String {
    let mut out = String::new();
    let mut pending: Vec<String> = Vec::new();
    let mut current: Option<(String, String, Vec<String>, i64)> = None;
    let mut in_block_comment = false;
    for line in body.lines() {
        if let Some((_, _, lines, depth)) = current.as_mut() {
            lines.push(line.to_string());
            *depth += brace_delta(line, &mut in_block_comment);
            if *depth <= 0 {
                let (kind, name, lines, _) = current.take().expect("active declaration");
                if emitted.insert(format!("{kind}:{name}")) {
                    flush_pending(&mut out, &mut pending);
                    for block_line in lines {
                        out.push_str(&block_line);
                        out.push('\n');
                    }
                } else {
                    pending.clear();
                }
            }
            continue;
        }
        if let Some((kind, name)) = declaration_kind_and_name(line) {
            let depth = brace_delta(line, &mut in_block_comment);
            if depth <= 0 {
                if emitted.insert(format!("{kind}:{name}")) {
                    flush_pending(&mut out, &mut pending);
                    out.push_str(line);
                    out.push('\n');
                } else {
                    pending.clear();
                }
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
            flush_pending(&mut out, &mut pending);
        }
    }
    if let Some((kind, name, lines, _)) = current.take()
        && emitted.insert(format!("{kind}:{name}"))
    {
        flush_pending(&mut out, &mut pending);
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
    }
    flush_pending(&mut out, &mut pending);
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
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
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
    while i < chars.len() {
        let c = chars[i];
        match state {
            State::Normal => {
                if c == '/' && chars.get(i + 1) == Some(&'/') {
                    out.push_str("//");
                    i += 2;
                    state = State::LineComment;
                    continue;
                }
                if c == '/' && chars.get(i + 1) == Some(&'*') {
                    out.push_str("/*");
                    i += 2;
                    state = State::BlockComment;
                    continue;
                }
                if c == '"' {
                    out.push(c);
                    i += 1;
                    state = State::Str;
                    continue;
                }
                if c == '\'' {
                    out.push(c);
                    i += 1;
                    state = State::Char;
                    continue;
                }
                if c.is_ascii_alphanumeric() || c == '_' {
                    let start = i;
                    while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                        i += 1;
                    }
                    let token: String = chars[start..i].iter().collect();
                    let next_nonspace = chars[i..].iter().find(|ch| !ch.is_whitespace()).copied();
                    let is_call = next_nonspace == Some('(');
                    let in_enum_variant = in_enum
                        && brace_depth == enum_brace + 1
                        && paren_depth == 0
                        && expect_variant;
                    let renamed = if preserved.contains(&token) {
                        token.clone()
                    } else if in_enum_variant || (after_dot && enum_variants.contains(&token)) {
                        token.clone()
                    } else if after_dot {
                        if last_was_renamed {
                            map.get(&token).cloned().unwrap_or_else(|| token.clone())
                        } else {
                            token.clone()
                        }
                    } else if let Some(value) = map.get(&token) {
                        value.clone()
                    } else if (is_call || in_export_list)
                        && let Some(value) = fn_map.get(&token)
                    {
                        value.clone()
                    } else {
                        token.clone()
                    };
                    last_was_renamed = renamed != token;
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
                if c == '{' {
                    if enum_pending {
                        in_enum = true;
                        enum_brace = brace_depth;
                        enum_pending = false;
                        expect_variant = true;
                    }
                    brace_depth += 1;
                } else if c == '}' {
                    brace_depth = brace_depth.saturating_sub(1);
                    in_export_list = false;
                    if in_enum && brace_depth == enum_brace {
                        in_enum = false;
                        expect_variant = false;
                    }
                } else if in_enum && brace_depth == enum_brace + 1 {
                    if c == '(' {
                        paren_depth += 1;
                    } else if c == ')' {
                        paren_depth = paren_depth.saturating_sub(1);
                    } else if c == ',' && paren_depth == 0 {
                        expect_variant = true;
                    }
                }
                after_dot = c == '.';
                out.push(c);
                i += 1;
            }
            State::LineComment => {
                out.push(c);
                i += 1;
                if c == '\n' {
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                out.push(c);
                i += 1;
                if c == '*' && chars.get(i) == Some(&'/') {
                    out.push('/');
                    i += 1;
                    state = State::Normal;
                }
            }
            State::Str | State::Char => {
                out.push(c);
                i += 1;
                if c == '\\' && i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                } else if (state == State::Str && c == '"') || (state == State::Char && c == '\'') {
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
    let all_sources = read_sources(&files);
    let mut global_names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ((module, _), source) in files.iter().zip(all_sources.iter()) {
        let Some(source) = source else { continue };
        let owner = manifest.get(module)
            .map(|(owner, _)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string());
        let mut names = declared_type_names(&source);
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
            global_names.entry(name).or_default().insert(canonical);
        }
    }
    if let Some(used) = used {
        if !used.is_empty() {
            let owner_of = |module: &String| {
                manifest.get(module)
                    .map(|(owner, _)| owner.clone())
                    .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string())
            };
            let used_owners: BTreeSet<String> = used.iter().map(owner_of).collect();
            files.retain(|(module, _)| used_owners.contains(&owner_of(module)));
        }
    }
    let source_by_path: BTreeMap<PathBuf, String> = files.iter()
        .zip(all_sources.iter())
        .filter_map(|((_, path), source)| source.clone().map(|text| (path.clone(), text)))
        .collect();
    let mut sources: Vec<(String, String)> = Vec::new();
    for (module, path) in &files {
        let Some(source) = source_by_path.get(path) else {
            return Err(Diagnostic::new(Code::E108, format!("cannot read generated wrapper: {}", path.display())));
        };
        sources.push((module.clone(), source.clone()));
    }
    let owner_of = |module: &String| {
        manifest.get(module)
            .map(|(owner, _)| owner.clone())
            .unwrap_or_else(|| module.split('/').next().unwrap_or(module).to_string())
    };
    let alias_parts: Vec<BTreeMap<String, BTreeSet<String>>> = if parallel_layout {
        use rayon::prelude::*;
        sources.par_iter().map(|(module, source)| {
            let mut part: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            let (module_imports, _) = split_imports(source);
            for block in module_imports {
                for line in block {
                    if let Some(alias) = import_alias_line(&line) {
                        part.entry(alias).or_default().insert(module.clone());
                    }
                }
            }
            part
        }).collect()
    } else {
        sources.iter().map(|(module, source)| {
            let mut part: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            let (module_imports, _) = split_imports(source);
            for block in module_imports {
                for line in block {
                    if let Some(alias) = import_alias_line(&line) {
                        part.entry(alias).or_default().insert(module.clone());
                    }
                }
            }
            part
        }).collect()
    };
    let mut alias_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for part in alias_parts {
        for (alias, owners) in part {
            alias_owners.entry(alias).or_default().extend(owners);
        }
    }
    let mut imports: Vec<String> = Vec::new();
    let mut seen_imports: BTreeSet<String> = BTreeSet::new();
    let mut bodies: Vec<(String, String, bool)> = Vec::new();
    let mut emitted_types: BTreeSet<String> = BTreeSet::new();
    let mut shims: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (module, source) in &sources {
        let (mut module_imports, mut body) = split_imports(source);
        let mut alias_renames: BTreeMap<String, String> = BTreeMap::new();
        for block in &mut module_imports {
            for line in block.iter_mut() {
                if let Some(alias) = import_alias_line(line)
                    && alias_owners.get(&alias).is_some_and(|owners| owners.len() > 1)
                {
                    let renamed = format!("{alias}{}", tag(module));
                    alias_renames.insert(alias.clone(), renamed.clone());
                    *line = line.replacen(&format!(" as {alias}"), &format!(" as {renamed}"), 1);
                }
            }
        }
        body = replace_call_aliases(body, &alias_renames);
        for block in module_imports {
            let key = block.join("\n");
            if seen_imports.insert(key) {
                imports.extend(block);
            }
        }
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
        let enum_variants = enum_variant_names(source);
        let renamed = rename_identifiers(&body, &rename, &fn_rename, &enum_variants, preserved);
        let renamed = replace_doubled_classes_with_structs(&renamed);
        let has_facade = renamed.contains("export class ") && renamed.contains("let tag: Int;");
        let mut shim_names: BTreeSet<String> = exported_names(&renamed);
        bodies.push((module.clone(), renamed, has_facade));
        if let Some((_, types)) = manifest.get(module) {
            for name in types {
                shim_names.insert(rename.get(name).cloned().unwrap_or_else(|| name.clone()));
            }
        }
        for name in shim_names {
            let original = reverse.get(&name).cloned().unwrap_or_else(|| name.clone());
            shims.entry(module.clone()).or_default().push((name.clone(), original.clone()));
            if preserved.contains(&name) && original != name {
                shims.entry(module.clone()).or_default().push((name.clone(), name));
            }
        }
    }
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
    for (_, body, _) in bodies {
        let deduped = dedupe_named_declarations(&body, &mut emitted_types);
        bridge.push_str(&deduped);
        bridge.push('\n');
    }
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
    Ok(dir)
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
    let (_, wrapper_digest, preserved) = rustdoc::generate_wrappers_with_digest_promise_methods_jobs(root, key, items, traits, monomorphs, inputs.async_promise(), inputs.native_trace_enabled(), inputs.main_class(), &externals, &constructors, &methods, &rustdoc::declared_media_modules(&inputs.requests), &module_crates, inputs.effective_jobs())?;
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
    let used = layout_used_paths(root, items, inputs.requests.iter().map(|request| request.name.as_str()));
    let digest = build_digest(&wrapper_digest, surface_digests, monomorphs, &used, inputs);
    generate_build_layout(&rustdoc::wrappers_root().join(&wrapper_digest), &digest, Some(&used), &preserved)?;
    let marker = crate::rustdep::bridge::bridge_dir(root, key).join("wrapper-layout");
    std::fs::write(marker, &digest).map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot write wrapper layout marker: {e}"))
    })?;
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
    fn dedupe_keeps_struct_and_class_of_the_same_name() {
        let body = "pub struct Recording {\n    let commands: Int\n}\n\nexport class Recording {\n    let handle: Int\n}\n";
        let mut emitted = BTreeSet::new();
        let out = dedupe_named_declarations(body, &mut emitted);
        assert!(out.contains("pub struct Recording"), "{out}");
        assert!(out.contains("export class Recording"), "{out}");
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
