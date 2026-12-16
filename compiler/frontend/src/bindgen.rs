use crate::checksum::Sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const TITLE: &str = "bindgen.rnx";
pub const KIND: &str = "bindings";
pub const ROLE: &str = "bindgen";

pub fn generator_string() -> String {
    format!("rnx-bindgen {}", env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone)]
pub struct BindgenOptions {
    pub headers: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    pub native_lib: String,
    pub pkg_name: String,
    pub target: String,
    pub prefixes: Vec<String>,
    pub skips: Vec<String>,
    pub case: CaseMode,
    pub renames: Vec<(String, String)>,
    pub upstream_name: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaseMode {
    #[default]
    Keep,
    Camel,
    Pascal,
}

impl CaseMode {
    pub fn parse(s: &str) -> Result<CaseMode, String> {
        match s {
            "keep" => Ok(CaseMode::Keep),
            "camel" => Ok(CaseMode::Camel),
            "pascal" => Ok(CaseMode::Pascal),
            _ => Err(format!(
                "bad case mode `{s}` (expected `keep`, `camel`, or `pascal`)"
            )),
        }
    }
}

pub fn parse_rename(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((old, new)) if !old.is_empty() && !new.is_empty() => {
            if !is_ident_legal(new) {
                return Err(format!(
                    "bad rename target `{new}` (expected an ASCII identifier)"
                ));
            }
            Ok((old.to_string(), new.to_string()))
        }
        _ => Err(format!(
            "bad rename `{s}` (expected `old=new` with a C name and an ASCII identifier)"
        )),
    }
}

fn is_ident_legal(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn convert_case(mode: CaseMode, name: &str) -> String {
    let clean = sanitize_ident(name);
    match mode {
        CaseMode::Keep => clean,
        CaseMode::Camel => to_camel_case(&clean),
        CaseMode::Pascal => to_pascal_case(&clean),
    }
}

fn to_camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper_next = false;
    for c in name.chars() {
        if c == '_' {
            if !out.is_empty() {
                upper_next = true;
            }
            continue;
        }
        if out.is_empty() {
            out.push(c.to_ascii_lowercase());
        } else if upper_next {
            out.push(c.to_ascii_uppercase());
            upper_next = false;
        } else {
            out.push(c);
        }
    }
    if out.is_empty() {
        out.push_str("arg");
    }
    out
}

fn to_pascal_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper_next = true;
    for c in name.chars() {
        if c == '_' {
            if !out.is_empty() {
                upper_next = true;
            }
            continue;
        }
        if upper_next {
            out.push(c.to_ascii_uppercase());
            upper_next = false;
        } else {
            out.push(c);
        }
    }
    if out.is_empty() {
        out.push_str("Arg");
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassTally {
    pub proxyable: usize,
    pub marshalable: usize,
    pub handletable: usize,
    pub not_proxyable: usize,
}

#[derive(Debug, Clone)]
pub struct BindgenOutput {
    pub rnx: String,
    pub oci_json: String,
    pub annotations: BTreeMap<String, String>,
    pub tally: ClassTally,
    pub emitted: usize,
    pub consts: usize,
    pub skipped: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Class {
    Proxyable,
    Marshalable,
    Handletable,
    NotProxyable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cty {
    Void,
    Bool,
    Byte,
    Int,
    Float,
    Ptr(Box<Cty>),
    Rec(String),
    Union(String),
    EnumTy(String),
    Fun,
    VaList,
    Named(String),
    Unknown(String),
}

#[derive(Debug, Clone)]
struct CFunc {
    name: String,
    ret: Cty,
    params: Vec<(String, Cty)>,
    variadic: bool,
    docs: String,
}

#[derive(Debug, Clone)]
struct ConstVal {
    name: String,
    value: ConstLit,
    docs: String,
}

#[derive(Debug, Clone)]
enum ConstLit {
    Int(i64),
    Str(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ctok {
    Ident(String),
    Num(String),
    Str(String),
    Chr(String),
    Punct(String),
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn lex_c(text: &str) -> Vec<Ctok> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'"' {
            let mut s = String::new();
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    s.push(bytes[i] as char);
                    s.push(bytes[i + 1] as char);
                    i += 2;
                } else {
                    s.push(bytes[i] as char);
                    i += 1;
                }
            }
            i = (i + 1).min(bytes.len());
            out.push(Ctok::Str(s));
            continue;
        }
        if b == b'\'' {
            let mut s = String::new();
            i += 1;
            while i < bytes.len() && bytes[i] != b'\'' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    s.push(bytes[i] as char);
                    s.push(bytes[i + 1] as char);
                    i += 2;
                } else {
                    s.push(bytes[i] as char);
                    i += 1;
                }
            }
            i = (i + 1).min(bytes.len());
            out.push(Ctok::Chr(s));
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            out.push(Ctok::Ident(text[start..i].to_string()));
            continue;
        }
        if b.is_ascii_digit()
            || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'.'
                    || bytes[i] == b'_'
                    || bytes[i] == b'\'')
            {
                i += 1;
            }
            out.push(Ctok::Num(text[start..i].to_string()));
            continue;
        }
        let three = if i + 3 <= bytes.len() { Some(&text[i..i + 3]) } else { None };
        let two = if i + 2 <= bytes.len() { Some(&text[i..i + 2]) } else { None };
        if three == Some("...") || three == Some("<<=") || three == Some(">>=") {
            out.push(Ctok::Punct(three.unwrap().to_string()));
            i += 3;
            continue;
        }
        if matches!(
            two,
            Some("->") | Some("==") | Some("!=") | Some("<=") | Some(">=") | Some("&&")
                | Some("||") | Some("<<") | Some(">>") | Some("+=") | Some("-=")
                | Some("*=") | Some("/=") | Some("%=") | Some("&=") | Some("|=")
                | Some("^=") | Some("##")
        ) {
            out.push(Ctok::Punct(two.unwrap().to_string()));
            i += 2;
            continue;
        }
        out.push(Ctok::Punct((b as char).to_string()));
        i += 1;
    }
    out
}

struct ScannedComment {
    body: String,
    line_style: bool,
    leading: bool,
}

struct ScannedLine {
    comments: Vec<ScannedComment>,
    in_block: bool,
}

fn scan_c_lines(text: &str) -> Vec<ScannedLine> {
    let bytes = text.as_bytes();
    let mut lines: Vec<ScannedLine> = Vec::new();
    let mut comments: Vec<ScannedComment> = Vec::new();
    let mut line_in_block = false;
    let mut seen_code = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            lines.push(ScannedLine {
                comments: std::mem::take(&mut comments),
                in_block: line_in_block,
            });
            line_in_block = false;
            seen_code = false;
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            seen_code = true;
            let q = b;
            i += 1;
            while i < bytes.len() && bytes[i] != q && bytes[i] != b'\n' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            if i < bytes.len() && bytes[i] == q {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            comments.push(ScannedComment {
                body: String::from_utf8_lossy(&bytes[i + 2..j]).into_owned(),
                line_style: true,
                leading: !seen_code,
            });
            i = j;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let leading = !seen_code;
            line_in_block = true;
            let inner = i + 2;
            let mut j = inner;
            while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                if bytes[j] == b'\n' {
                    lines.push(ScannedLine {
                        comments: std::mem::take(&mut comments),
                        in_block: true,
                    });
                    seen_code = false;
                }
                j += 1;
            }
            let end = j.min(bytes.len());
            if leading {
                comments.push(ScannedComment {
                    body: String::from_utf8_lossy(&bytes[inner..end]).into_owned(),
                    line_style: false,
                    leading: true,
                });
            }
            i = (j + 2).min(bytes.len());
            continue;
        }
        if !b.is_ascii_whitespace() {
            seen_code = true;
        }
        i += 1;
    }
    lines.push(ScannedLine {
        comments,
        in_block: line_in_block,
    });
    lines
}

fn clean_c_doc(body: &str, line_style: bool) -> Option<String> {
    let mut kept: Vec<String> = Vec::new();
    if line_style {
        let mut t = body;
        if t.starts_with('/') || t.starts_with('!') {
            t = &t[1..];
        }
        if let Some(s) = t.strip_prefix(' ') {
            t = s;
        }
        kept.push(t.trim_end().to_string());
    } else {
        for raw in body.split('\n') {
            let s = raw.trim_end().trim_start();
            let s = s.trim_start_matches('*');
            kept.push(s.strip_prefix(' ').unwrap_or(s).to_string());
        }
    }
    while kept.first().is_some_and(|l| l.is_empty()) {
        kept.remove(0);
    }
    while kept.last().is_some_and(|l| l.is_empty()) {
        kept.pop();
    }
    if kept.iter().all(|l| l.is_empty()) {
        return None;
    }
    let mut text = kept.join("\n");
    while text.contains("*/") {
        text = text.replace("*/", "* /");
    }
    if text.trim().is_empty() {
        return None;
    }
    Some(text)
}

fn format_doc_comment(text: &str) -> String {
    if !text.contains('\n') {
        return format!("/** {text} */\n");
    }
    let mut out = String::from("/**\n");
    for line in text.split('\n') {
        if line.is_empty() {
            out.push_str(" *\n");
        } else {
            out.push_str(" * ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(" */\n");
    out
}

fn capi_keyword_title(line: &str) -> Option<String> {
    for kw in ["CAPI3REF:", "CONSTRUCTOR:", "DESTRUCTOR:", "METHOD:"] {
        if let Some(rest) = line.strip_prefix(kw) {
            if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
                return Some(rest.trim().to_string());
            }
        }
    }
    None
}

fn is_bare_taxonomy(line: &str) -> bool {
    for kw in ["CAPI3REF:", "CONSTRUCTOR:", "DESTRUCTOR:", "METHOD:"] {
        if let Some(rest) = line.strip_prefix(kw)
            && (rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t'))
        {
            let tail = rest.trim();
            if !tail.is_empty()
                && tail.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return true;
            }
        }
    }
    false
}

fn strip_capi_markers(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '^' {
            let prev = if i == 0 { None } else { Some(chars[i - 1]) };
            let opens = matches!(prev, None | Some(' ') | Some('\t') | Some('('));
            if chars.get(i + 1) == Some(&'(') && opens {
                i += 2;
                continue;
            }
            if opens {
                i += 1;
                continue;
            }
            out.push('^');
            i += 1;
            continue;
        }
        if chars[i] == ')'
            && chars.get(i + 1) == Some(&'^')
            && chars.get(i + 2).is_none_or(|c| *c == ' ' || *c == '\t')
        {
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn swap_command(line: &str, from: &str, to: &str) -> Option<String> {
    let rest = line.strip_prefix(from)?;
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') || rest.starts_with('[')
    {
        Some(format!("{to}{rest}"))
    } else {
        None
    }
}

fn strip_command(line: &str, cmd: &str) -> Option<String> {
    let rest = line.strip_prefix(cmd)?;
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
        Some(rest.trim().to_string())
    } else {
        None
    }
}

fn convert_dash_param(tail: &str) -> Option<String> {
    if let Some(rest) = tail.strip_prefix("@param") {
        if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
            return None;
        }
        let rest = rest.trim().trim_start_matches(':').trim();
        if rest.is_empty() {
            return None;
        }
        let mut parts = rest.splitn(2, |c: char| c == ' ' || c == '\t');
        let name = parts.next().unwrap_or("").trim_end_matches(':');
        let desc = parts.next().unwrap_or("").trim().trim_start_matches(':').trim();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        if desc.is_empty() {
            return Some(format!("@param {name}"));
        }
        return Some(format!("@param {name} {desc}"));
    }
    let body = tail.strip_prefix('@')?;
    let colon = body.find(':')?;
    let word = body[..colon].trim();
    let desc = body[colon + 1..].trim();
    if word.is_empty()
        || !word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || desc.is_empty()
    {
        return None;
    }
    if word == "return" || word == "returns" {
        Some(format!("@returns {desc}"))
    } else {
        Some(format!("@param {word} {desc}"))
    }
}

fn convert_c_command(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        let is_c = chars[i] == '\\'
            && chars.get(i + 1) == Some(&'c')
            && chars.get(i + 2).is_some_and(|c| *c == ' ' || *c == '\t');
        if !is_c {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let mut j = i + 2;
        while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
            j += 1;
        }
        let start = j;
        while j < chars.len() && chars[j] != ' ' && chars[j] != '\t' {
            j += 1;
        }
        if start == j {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let mut word: String = chars[start..j].iter().collect();
        let mut trail = String::new();
        while let Some(c) = word.chars().next_back() {
            if matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']') {
                trail.insert(0, c);
                word.pop();
            } else {
                break;
            }
        }
        if word.is_empty() {
            out.push_str(&chars[i..j].iter().collect::<String>());
        } else {
            out.push('`');
            out.push_str(&word);
            out.push('`');
            out.push_str(&trail);
        }
        i = j;
    }
    out
}

fn convert_doc_command(line: &str) -> String {
    if let Some(rest) = line.strip_prefix('-') {
        let tail = rest.trim_start();
        if tail.starts_with('@') {
            if let Some(mapped) = convert_dash_param(tail) {
                return mapped;
            }
        }
    }
    if let Some(mapped) = swap_command(line, "\\param", "@param") {
        return convert_c_command(&mapped);
    }
    if let Some(mapped) = swap_command(line, "\\returns", "@returns") {
        return convert_c_command(&mapped);
    }
    if let Some(mapped) = swap_command(line, "\\return", "@returns") {
        return convert_c_command(&mapped);
    }
    if let Some(rest) = strip_command(line, "\\brief") {
        return convert_c_command(&rest);
    }
    if let Some(rest) = strip_command(line, "@brief") {
        return convert_c_command(&rest);
    }
    if line == "\\code" || line == "\\endcode" {
        return String::new();
    }
    if let Some(mapped) = swap_command(line, "@return", "@returns") {
        return convert_c_command(&mapped);
    }
    convert_c_command(line)
}

fn strip_list_item(line: &str) -> Option<String> {
    for tag in ["<li>", "<LI>", "<li/>", "<LI/>"] {
        if let Some(body) = line.strip_prefix(tag) {
            return Some(body.trim_start().to_string());
        }
    }
    None
}

fn is_block_wrapper(line: &str) -> bool {
    matches!(
        line.to_ascii_lowercase().as_str(),
        "<ol>" | "</ol>"
            | "<ul>"
            | "</ul>"
            | "<ol>)"
            | "</ol>)"
            | "<ul>)"
            | "</ul>)"
            | "<p>"
            | "</p>"
            | "<br>"
            | "<br/>"
            | "<br />"
            | "<hr>"
            | "<hr/>"
    )
}

fn strip_c_tags(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '<' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if chars.get(j) == Some(&'/') {
            j += 1;
        }
        let name_start = j;
        while j < chars.len() && chars[j].is_ascii_alphanumeric() {
            j += 1;
        }
        if name_start == j || !chars[name_start].is_ascii_alphabetic() {
            out.push('<');
            i += 1;
            continue;
        }
        while j < chars.len() && chars[j] != '>' && chars[j] != '<' {
            j += 1;
        }
        if j < chars.len() && chars[j] == '>' {
            i = j + 1;
        } else {
            out.push('<');
            i += 1;
        }
    }
    out
}

fn convert_inline_tags(line: &str) -> String {
    let mut text = line.to_string();
    for tag in ["<code>", "</code>", "<tt>", "</tt>"] {
        text = text.replace(tag, "`");
        text = text.replace(&tag.to_ascii_uppercase(), "`");
    }
    for br in ["<br/>", "<br />", "<br>"] {
        text = text.replace(br, " ");
        text = text.replace(&br.to_ascii_uppercase(), " ");
    }
    strip_c_tags(&text)
}

fn bracket_head(inner: &str) -> String {
    let head = inner.split('|').next().unwrap_or(inner).trim();
    if head.is_empty() {
        inner.trim().to_string()
    } else {
        head.to_string()
    }
}

fn convert_brackets(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '[' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let glued = i > 0
            && (chars[i - 1].is_ascii_alphanumeric()
                || chars[i - 1] == '_'
                || chars[i - 1] == ']'
                || chars[i - 1] == ')');
        if glued {
            out.push('[');
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'[') {
            let mut j = i + 2;
            while j + 1 < chars.len() && !(chars[j] == ']' && chars[j + 1] == ']') {
                j += 1;
            }
            if j + 1 < chars.len() {
                let inner: String = chars[i + 2..j].iter().collect();
                out.push_str(&bracket_head(&inner));
                i = j + 2;
            } else {
                out.push('[');
                i += 1;
            }
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && chars[j] != ']' {
            j += 1;
        }
        if j < chars.len() {
            let inner: String = chars[i + 1..j].iter().collect();
            if inner.trim().is_empty() {
                out.push_str("[]");
            } else {
                out.push_str(&bracket_head(&inner));
            }
            i = j + 1;
        } else {
            out.push('[');
            i += 1;
        }
    }
    out
}

fn convert_inline(line: &str) -> String {
    convert_brackets(&convert_inline_tags(line))
}

fn convert_c_line(line: &str) -> String {
    let marked = strip_capi_markers(line.trim());
    let mut text = marked.trim().to_string();
    if text.is_empty() {
        return text;
    }
    if is_bare_taxonomy(&text) {
        return String::new();
    }
    text = convert_doc_command(&text);
    if let Some(body) = strip_list_item(&text) {
        let item = convert_inline(&body).trim().to_string();
        if item.is_empty() {
            return String::new();
        }
        return format!("- {item}");
    }
    if is_block_wrapper(text.trim()) {
        return String::new();
    }
    convert_inline(&text).trim().to_string()
}

fn convert_c_doc(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in raw.split('\n') {
        lines.push(convert_c_line(line));
    }
    if let Some(first) = lines.iter().position(|l| !l.is_empty()) {
        if let Some(title) = capi_keyword_title(&lines[first]) {
            lines[first] = title;
        }
    }
    let mut kept: Vec<String> = Vec::new();
    for line in lines {
        if line.is_empty() {
            if kept.last().is_some_and(|l| l.is_empty()) {
                continue;
            }
            kept.push(String::new());
        } else {
            kept.push(line);
        }
    }
    while kept.first().is_some_and(|l| l.is_empty()) {
        kept.remove(0);
    }
    while kept.last().is_some_and(|l| l.is_empty()) {
        kept.pop();
    }
    let mut text = kept.join("\n");
    while text.contains("*/") {
        text = text.replace("*/", "* /");
    }
    while text.contains("/**") {
        text = text.replace("/**", "/* *");
    }
    text
}

fn capi_anchors(line: &str) -> Vec<String> {
    if !line.trim_start().starts_with("[[") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else {
            break;
        };
        let inner = after[..end].trim();
        let name = inner.split('(').next().unwrap_or("").trim();
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            out.push(name.to_string());
        }
        rest = &after[end + 2..];
    }
    out
}

fn split_capi_sections(raw: &str) -> (String, Vec<(String, Vec<String>)>) {
    let mut lead: Vec<String> = Vec::new();
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for line in raw.split('\n') {
        let anchors = capi_anchors(line);
        if anchors.is_empty() {
            if open.is_empty() {
                lead.push(line.to_string());
            } else {
                for &idx in &open {
                    sections[idx].1.push(line.to_string());
                }
            }
            continue;
        }
        open.clear();
        let mut rest = line.to_string();
        loop {
            let Some(start) = rest.find("[[") else {
                break;
            };
            let after = start + 2;
            let Some(rel) = rest[after..].find("]]") else {
                break;
            };
            rest.replace_range(start..after + rel + 2, " ");
        }
        let rest = rest.trim().to_string();
        for name in anchors {
            sections.push((name, Vec::new()));
            open.push(sections.len() - 1);
        }
        if !rest.is_empty() {
            for &idx in &open {
                sections[idx].1.push(rest.clone());
            }
        }
    }
    (lead.join("\n"), sections)
}

fn anchor_heading_redundant(first: &str, name: &str) -> bool {
    let text = convert_inline(&strip_capi_markers(first.trim())).trim().to_string();
    text == name || text == format!("{name}()")
}

fn push_raw_section(docs: &mut String, body: &str) {
    if body.trim().is_empty() {
        return;
    }
    if docs.trim().is_empty() {
        *docs = body.to_string();
    } else {
        docs.push_str("\n\n");
        docs.push_str(body);
    }
}

fn route_capi_sections(kept: &mut [(CFunc, EmitShape)]) {
    let index: BTreeMap<&str, usize> =
        kept.iter().enumerate().map(|(i, (f, _))| (f.name.as_str(), i)).collect();
    let mut rebuilt: Vec<String> = Vec::with_capacity(kept.len());
    let mut stashed: Vec<(usize, String)> = Vec::new();
    let mut orphaned: Vec<(usize, String)> = Vec::new();
    for (i, (f, _)) in kept.iter().enumerate() {
        let (lead, sections) = split_capi_sections(&f.docs);
        if sections.is_empty() {
            rebuilt.push(f.docs.clone());
            continue;
        }
        let mut own: Vec<String> = Vec::new();
        if !lead.trim().is_empty() {
            own.push(lead);
        }
        for (name, mut lines) in sections {
            if !lines.is_empty() && anchor_heading_redundant(&lines[0], &name) {
                lines.remove(0);
                while lines.first().is_some_and(|l| l.trim().is_empty()) {
                    lines.remove(0);
                }
            }
            let body = lines.join("\n");
            if name == f.name {
                if !body.trim().is_empty() {
                    own.push(body);
                }
            } else if let Some(&t) = index.get(name.as_str()) {
                stashed.push((t, body));
            } else {
                orphaned.push((i, body));
            }
        }
        rebuilt.push(own.join("\n\n"));
    }
    for (i, text) in rebuilt.into_iter().enumerate() {
        kept[i].0.docs = text;
    }
    for (t, body) in stashed {
        push_raw_section(&mut kept[t].0.docs, &body);
    }
    for (o, body) in orphaned {
        push_raw_section(&mut kept[o].0.docs, &body);
    }
}

fn strip_block_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            out.push(b as char);
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\n' {
                    out.push('\n');
                    i += 1;
                } else if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(bytes[i] as char);
                    out.push(bytes[i + 1] as char);
                    i += 2;
                } else {
                    out.push(bytes[i] as char);
                    i += 1;
                }
            }
            if i < bytes.len() {
                out.push('"');
                i += 1;
            }
            continue;
        }
        if b == b'\'' {
            out.push(b as char);
            i += 1;
            while i < bytes.len() && bytes[i] != b'\'' {
                if bytes[i] == b'\n' {
                    out.push('\n');
                    i += 1;
                } else if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(bytes[i] as char);
                    out.push(bytes[i + 1] as char);
                    i += 2;
                } else {
                    out.push(bytes[i] as char);
                    i += 1;
                }
            }
            if i < bytes.len() {
                out.push('\'');
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

fn join_continuations(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'\n') {
            chars.next();
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

struct PpState {
    defines: BTreeMap<String, String>,
    lexed_defines: BTreeMap<String, Vec<Ctok>>,
    fun_like: BTreeMap<String, (Vec<String>, Vec<Ctok>)>,
    primary_defines: BTreeSet<String>,
    active: Vec<bool>,
    taken: Vec<bool>,
}

impl PpState {
    fn is_active(&self) -> bool {
        self.active.iter().all(|a| *a)
    }
}

fn parse_num_value(text: &str) -> Option<i64> {
    let t = text.trim().replace('\'', "");
    let t = t.trim_end_matches(['u', 'U', 'l', 'L', 'z', 'Z']);
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i64::from_str_radix(hex, 16).ok();
    }
    if t.len() > 1 && t.starts_with('0') && t.bytes().all(|b| b.is_ascii_digit()) {
        return i64::from_str_radix(t, 8).ok();
    }
    t.parse::<i64>().ok()
}

struct IfEval<'a> {
    toks: Vec<Ctok>,
    pos: usize,
    defines: &'a BTreeMap<String, String>,
    consts: &'a BTreeMap<String, i64>,
}

fn if_eval(
    text: &str,
    defines: &BTreeMap<String, String>,
    consts: &BTreeMap<String, i64>,
) -> i64 {
    let toks: Vec<Ctok> = lex_c(text);
    let mut e = IfEval { toks, pos: 0, defines, consts };
    e.parse_or()
}

impl IfEval<'_> {
    fn peek(&self) -> Option<&Ctok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Ctok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, p: &str) -> bool {
        if matches!(self.peek(), Some(Ctok::Punct(q)) if q == p) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_or(&mut self) -> i64 {
        let mut v = self.parse_and();
        while self.eat("||") {
            let r = self.parse_and();
            v = i64::from(v != 0 || r != 0);
        }
        v
    }

    fn parse_and(&mut self) -> i64 {
        let mut v = self.parse_bor();
        while self.eat("&&") {
            let r = self.parse_bor();
            v = i64::from(v != 0 && r != 0);
        }
        v
    }

    fn parse_bor(&mut self) -> i64 {
        let mut v = self.parse_bxor();
        while self.eat("|") && !matches!(self.peek(), Some(Ctok::Punct(q)) if q == "|") {
            let r = self.parse_bxor();
            v |= r;
        }
        v
    }

    fn parse_bxor(&mut self) -> i64 {
        let mut v = self.parse_band();
        while self.eat("^") {
            let r = self.parse_band();
            v ^= r;
        }
        v
    }

    fn parse_band(&mut self) -> i64 {
        let mut v = self.parse_eq();
        while self.eat("&") && !matches!(self.peek(), Some(Ctok::Punct(q)) if q == "&") {
            let r = self.parse_eq();
            v &= r;
        }
        v
    }

    fn parse_eq(&mut self) -> i64 {
        let mut v = self.parse_rel();
        loop {
            if self.eat("==") {
                let r = self.parse_rel();
                v = i64::from(v == r);
            } else if self.eat("!=") {
                let r = self.parse_rel();
                v = i64::from(v != r);
            } else {
                break;
            }
        }
        v
    }

    fn parse_rel(&mut self) -> i64 {
        let mut v = self.parse_shift();
        loop {
            if self.eat("<=") {
                let r = self.parse_shift();
                v = i64::from(v <= r);
            } else if self.eat(">=") {
                let r = self.parse_shift();
                v = i64::from(v >= r);
            } else if self.eat("<") {
                let r = self.parse_shift();
                v = i64::from(v < r);
            } else if self.eat(">") {
                let r = self.parse_shift();
                v = i64::from(v > r);
            } else {
                break;
            }
        }
        v
    }

    fn parse_shift(&mut self) -> i64 {
        let mut v = self.parse_add();
        loop {
            if self.eat("<<") {
                let r = self.parse_add();
                v = v.wrapping_shl((r as u32) & 63);
            } else if self.eat(">>") {
                let r = self.parse_add();
                v = v.wrapping_shr((r as u32) & 63);
            } else {
                break;
            }
        }
        v
    }

    fn parse_add(&mut self) -> i64 {
        let mut v = self.parse_mul();
        loop {
            if self.eat("+") {
                let r = self.parse_mul();
                v = v.wrapping_add(r);
            } else if self.eat("-") {
                let r = self.parse_mul();
                v = v.wrapping_sub(r);
            } else {
                break;
            }
        }
        v
    }

    fn parse_mul(&mut self) -> i64 {
        let mut v = self.parse_unary();
        loop {
            if self.eat("*") {
                let r = self.parse_unary();
                v = v.wrapping_mul(r);
            } else if self.eat("/") {
                let r = self.parse_unary();
                v = if r == 0 { 0 } else { v.wrapping_div(r) };
            } else if self.eat("%") {
                let r = self.parse_unary();
                v = if r == 0 { 0 } else { v.wrapping_rem(r) };
            } else {
                break;
            }
        }
        v
    }

    fn parse_unary(&mut self) -> i64 {
        if self.eat("!") {
            return i64::from(self.parse_unary() == 0);
        }
        if self.eat("~") {
            return !self.parse_unary();
        }
        if self.eat("-") {
            return -self.parse_unary();
        }
        if self.eat("+") {
            return self.parse_unary();
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> i64 {
        match self.next() {
            Some(Ctok::Num(n)) => parse_num_value(&n).unwrap_or(0),
            Some(Ctok::Chr(c)) => char_lit_value(&c).unwrap_or(0),
            Some(Ctok::Ident(name)) => {
                if name == "defined" {
                    let in_paren = self.eat("(");
                    let target = match self.next() {
                        Some(Ctok::Ident(id)) => id,
                        _ => String::new(),
                    };
                    if in_paren {
                        self.eat(")");
                    }
                    return i64::from(self.defines.contains_key(&target));
                }
                if let Some(v) = self.consts.get(&name) {
                    return *v;
                }
                if let Some(body) = self.defines.get(&name).cloned() {
                    let body = body.trim().to_string();
                    if body.is_empty() {
                        return 0;
                    }
                    return if_eval(&body, self.defines, self.consts);
                }
                0
            }
            Some(Ctok::Punct(p)) if p == "(" => {
                let v = self.parse_or();
                self.eat(")");
                v
            }
            _ => 0,
        }
    }
}

fn char_lit_value(text: &str) -> Option<i64> {
    let mut chars = text.chars();
    let first = chars.next()?;
    if first == '\\' {
        return match chars.next()? {
            'n' => Some(10),
            't' => Some(9),
            'r' => Some(13),
            '0' => Some(0),
            '\'' => Some(39),
            '\\' => Some(92),
            _ => None,
        };
    }
    if chars.next().is_none() {
        return Some(first as i64);
    }
    None
}

fn const_expr_value(
    text: &str,
    defines: &BTreeMap<String, String>,
    consts: &BTreeMap<String, i64>,
) -> Option<i64> {
    let t = text.trim();
    if t.is_empty() || t.starts_with('"') {
        return None;
    }
    if (t.starts_with('(') && t.ends_with(')'))
        || t.contains(['+', '-', '*', '/', '%', '<', '>', '|', '&', '^', '~', '(', '\''])
    {
        return Some(if_eval(t, defines, consts));
    }
    if let Some(v) = parse_num_value(t) {
        return Some(v);
    }
    if let Some(v) = consts.get(t) {
        return Some(*v);
    }
    if let Some(body) = defines.get(t) {
        let body = body.trim().to_string();
        if body.is_empty() || body == t {
            return None;
        }
        return const_expr_value(&body, defines, consts);
    }
    None
}

fn predefines(target: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    out.insert("__STDC__".to_string(), "1".to_string());
    match target {
        "x86_64-unknown-linux-gnu" => {
            for m in ["__x86_64__", "__linux__", "__unix__", "__LP64__", "__ELF__"] {
                out.insert(m.to_string(), "1".to_string());
            }
        }
        "aarch64-unknown-linux-gnu" => {
            for m in ["__aarch64__", "__linux__", "__unix__", "__LP64__", "__ELF__"] {
                out.insert(m.to_string(), "1".to_string());
            }
        }
        "x86_64-pc-windows-msvc" => {
            for m in ["_WIN32", "_WIN64", "__x86_64__"] {
                out.insert(m.to_string(), "1".to_string());
            }
            out.insert("_MSC_VER".to_string(), "1930".to_string());
        }
        "aarch64-apple-darwin" => {
            for m in ["__aarch64__", "__APPLE__", "__LP64__", "__MACH__"] {
                out.insert(m.to_string(), "1".to_string());
            }
        }
        "wasm32-unknown-unknown" => {
            out.insert("__wasm32__".to_string(), "1".to_string());
        }
        _ => {
            return Err(format!(
                "unsupported bindgen target `{target}` (expected x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu, x86_64-pc-windows-msvc, aarch64-apple-darwin, or wasm32-unknown-unknown)"
            ));
        }
    }
    Ok(out)
}

struct Pp<'a> {
    include_dirs: &'a [PathBuf],
    primary: bool,
    toks: Vec<(Ctok, bool)>,
    doc_marks: Vec<(usize, String)>,
    define_docs: BTreeMap<String, String>,
    state: PpState,
    consts: BTreeMap<String, i64>,
    visited: BTreeSet<PathBuf>,
}

fn process_file(path: &Path, pp: &mut Pp, depth: usize) -> Result<(), String> {
    if depth > 16 {
        return Err(format!("include nesting too deep at `{}`", path.display()));
    }
    let canon = path
        .canonicalize()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.display().to_string());
    if !pp.visited.insert(PathBuf::from(&canon)) {
        return Ok(());
    }
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    process_text(&text, path, pp, depth)
}

fn process_text(
    text: &str,
    path: &Path,
    pp: &mut Pp,
    depth: usize,
) -> Result<(), String> {
    let joined_raw = join_continuations(text);
    let scanned = scan_c_lines(&joined_raw);
    let joined = strip_block_comments(&joined_raw);
    let primary = pp.primary;
    let mut pending: Vec<String> = Vec::new();
    for (idx, raw) in joined.lines().enumerate() {
        if primary {
            if let Some(sl) = scanned.get(idx) {
                for c in &sl.comments {
                    if !c.leading {
                        continue;
                    }
                    if let Some(t) = clean_c_doc(&c.body, c.line_style) {
                        pending.push(t);
                    }
                }
            }
        }
        let line = raw.trim_start();
        if !line.starts_with('#') {
            let blank = raw.trim().is_empty()
                && !scanned.get(idx).is_some_and(|sl| sl.in_block);
            if blank {
                pending.clear();
                continue;
            }
            if !pp.state.is_active() {
                pending.clear();
                continue;
            }
            let lexed = lex_c(raw);
            let lexed_empty = lexed.is_empty();
            let needs_expand = lexed.iter().any(|t| {
                matches!(t, Ctok::Ident(n) if pp.state.lexed_defines.contains_key(n) || pp.state.fun_like.contains_key(n))
            });
            let expanded = if needs_expand {
                let expanded = expand_defines(&lexed, &pp.state.lexed_defines);
                expand_fun_like(&expanded, &pp.state.fun_like)
            } else {
                lexed
            };
            if primary && !pending.is_empty() && !lexed_empty {
                pp.doc_marks.push((pp.toks.len(), pending.join("\n\n")));
                pending.clear();
            }
            pp.toks.extend(expanded.into_iter().map(|t| (t, primary)));
            continue;
        }
        let body = line[1..].trim_start();
        let (word, rest) = match body.find(|c: char| c.is_whitespace()) {
            Some(i) => (body[..i].to_string(), body[i..].trim_start().to_string()),
            None => (body.to_string(), String::new()),
        };
        match word.as_str() {
            "define" => {
                if !pp.state.is_active() {
                    continue;
                }
                let mut it = rest.splitn(2, |c: char| c.is_whitespace() || c == '(');
                let name = it.next().unwrap_or("").to_string();
                if name.is_empty() {
                    continue;
                }
                let after = rest[name.len()..].to_string();
                if after.starts_with('(') {
                    let inner = after[1..].to_string();
                    if let Some(end) = inner.find(')') {
                        let params = inner[..end]
                            .split(',')
                            .map(|p| p.trim().to_string())
                            .filter(|p| !p.is_empty())
                            .collect::<Vec<_>>();
                        let body = inner[end + 1..].trim_start().to_string();
                        if !params.iter().any(|p| p == "...") && !body.contains('#') {
                            let lexed_body = lex_c(&body);
                            pp.state.fun_like.insert(name, (params, lexed_body));
                        }
                    }
                    pending.clear();
                    continue;
                }
                if pp.primary && !pending.is_empty() {
                    pp.define_docs.entry(name.clone()).or_insert(pending.join("\n\n"));
                }
                pending.clear();
                let value = after.trim_start().to_string();
                if pp.primary {
                    pp.state.primary_defines.insert(name.clone());
                }
                pp.state.defines.insert(name.clone(), value.clone());
                pp.state.lexed_defines.insert(name.clone(), lex_c(&value));
                if !value.is_empty()
                    && !value.starts_with('"')
                    && let Some(v) = const_expr_value(&value, &pp.state.defines, &pp.consts)
                {
                    pp.consts.insert(name, v);
                }
            }
            "undef" => {
                if pp.state.is_active() {
                    let name = rest.split_whitespace().next().unwrap_or("").to_string();
                    pp.state.defines.remove(&name);
                    pp.state.lexed_defines.remove(&name);
                    pp.state.primary_defines.remove(&name);
                    pp.consts.remove(&name);
                }
            }
            "ifdef" => {
                let parent = pp.state.is_active();
                let name = rest.split_whitespace().next().unwrap_or("");
                let cond = pp.state.defines.contains_key(name);
                pp.state.active.push(parent && cond);
                pp.state.taken.push(parent && cond);
            }
            "ifndef" => {
                let parent = pp.state.is_active();
                let name = rest.split_whitespace().next().unwrap_or("");
                let cond = !pp.state.defines.contains_key(name);
                pp.state.active.push(parent && cond);
                pp.state.taken.push(parent && cond);
            }
            "if" => {
                let parent = pp.state.is_active();
                let cond = parent && if_eval(&rest, &pp.state.defines, &pp.consts) != 0;
                pp.state.active.push(cond);
                pp.state.taken.push(cond);
            }
            "elif" => {
                if pp.state.active.pop().is_none() {
                    return Err(format!("stray `#elif` in `{}`", path.display()));
                }
                let parent = pp.state.active.iter().all(|a| *a);
                let taken = pp.state.taken.pop().unwrap_or(false);
                let cond =
                    parent && !taken && if_eval(&rest, &pp.state.defines, &pp.consts) != 0;
                pp.state.active.push(cond);
                pp.state.taken.push(taken || cond);
            }
            "else" => {
                if pp.state.active.pop().is_none() {
                    return Err(format!("stray `#else` in `{}`", path.display()));
                }
                let parent = pp.state.active.iter().all(|a| *a);
                let taken = pp.state.taken.pop().unwrap_or(false);
                let cond = parent && !taken;
                pp.state.active.push(cond);
                pp.state.taken.push(true);
            }
            "endif" => {
                if pp.state.active.pop().is_none() {
                    return Err(format!("stray `#endif` in `{}`", path.display()));
                }
                pp.state.taken.pop();
            }
            "include" => {
                if !pp.state.is_active() {
                    continue;
                }
                let arg = rest.trim();
                if let Some(quoted) = arg.strip_prefix('"') {
                    if let Some(end) = quoted.find('"') {
                        let name = &quoted[..end];
                        let mut cand =
                            path.parent().unwrap_or(Path::new(".")).join(name);
                        if !cand.is_file() {
                            cand = pp
                                .include_dirs
                                .iter()
                                .map(|d| d.join(name))
                                .find(|p| p.is_file())
                                .unwrap_or(cand);
                        }
                        if cand.is_file() {
                            let was = pp.primary;
                            pp.primary = false;
                            let r = process_file(&cand, pp, depth + 1);
                            pp.primary = was;
                            r?;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

struct DeclParser {
    toks: Vec<(Ctok, bool)>,
    pos: usize,
    doc_marks: Vec<(usize, String)>,
    mark_cursor: usize,
    fun_like: BTreeMap<String, (Vec<String>, Vec<Ctok>)>,
    typedefs: BTreeMap<String, Cty>,
    defined_recs: BTreeSet<String>,
    unions: BTreeSet<String>,
    funcs: Vec<CFunc>,
    consts: Vec<(String, ConstLit)>,
    const_docs: BTreeMap<String, String>,
    int_consts: BTreeMap<String, i64>,
    warnings: Vec<String>,
    defines: BTreeMap<String, String>,
}

fn tok_is(t: &Ctok, p: &str) -> bool {
    matches!(t, Ctok::Punct(q) if q == p)
}

impl DeclParser {
    fn peek(&self) -> Option<&Ctok> {
        self.toks.get(self.pos).map(|(t, _)| t)
    }

    fn at_primary(&self) -> bool {
        self.toks.get(self.pos).map(|(_, p)| *p).unwrap_or(false)
    }

    fn take_doc(&mut self, start: usize) -> String {
        let mut out = String::new();
        while self.mark_cursor < self.doc_marks.len()
            && self.doc_marks[self.mark_cursor].0 <= start
        {
            out = self.doc_marks[self.mark_cursor].1.clone();
            self.mark_cursor += 1;
        }
        out
    }

    fn next(&mut self) -> Option<Ctok> {
        let t = self.toks.get(self.pos).map(|(t, _)| t.clone());
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, p: &str) -> bool {
        if matches!(self.peek(), Some(t) if tok_is(t, p)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_balanced(&mut self) {
        let mut depth = 0usize;
        while let Some(t) = self.next() {
            match &t {
                Ctok::Punct(p) if p == "(" => depth += 1,
                Ctok::Punct(p) if p == ")" => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
    }

    fn skip_braces(&mut self) {
        let mut depth = 1usize;
        while let Some(t) = self.next() {
            match &t {
                Ctok::Punct(p) if p == "{" => depth += 1,
                Ctok::Punct(p) if p == "}" => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    }

    fn skip_to_semi(&mut self) {
        let mut pdepth = 0usize;
        let mut bdepth = 0usize;
        while let Some(t) = self.next() {
            match &t {
                Ctok::Punct(p) if p == "(" => pdepth += 1,
                Ctok::Punct(p) if p == ")" => pdepth = pdepth.saturating_sub(1),
                Ctok::Punct(p) if p == "{" => bdepth += 1,
                Ctok::Punct(p) if p == "}" => {
                    if bdepth == 0 {
                        break;
                    }
                    bdepth -= 1;
                }
                Ctok::Punct(p) if p == ";" && pdepth == 0 && bdepth == 0 => break,
                _ => {}
            }
        }
    }

    fn warn(&mut self, msg: String) {
        if self.at_primary() {
            self.warnings.push(msg);
        }
    }

    fn parse_unit(&mut self) {
        while self.pos < self.toks.len() {
            if self.eat(";") {
                continue;
            }
            if !self.parse_decl() {
                self.skip_to_semi();
            }
        }
    }

    fn parse_decl(&mut self) -> bool {
        if matches!(self.peek(), Some(Ctok::Punct(p)) if p == "}") {
            return false;
        }
        if matches!(self.peek(), Some(Ctok::Ident(s)) if s == "extern") {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(Ctok::Str(_))) {
                self.pos += 1;
            }
            if self.eat("{") {
                while self.pos < self.toks.len() {
                    if self.eat("}") {
                        return true;
                    }
                    if !self.parse_decl() {
                        self.skip_to_semi();
                    }
                }
                return true;
            }
            self.pos = save;
        }
        let primary = self.at_primary();
        let save = self.pos;
        let Some(specs) = self.parse_decl_specs() else {
            self.pos = save;
            return false;
        };
        if specs.is_typedef {
            self.parse_typedef_decl(specs);
            return true;
        }
        let Some(base) = specs.base.clone() else {
            self.pos = save;
            return false;
        };
        if self.eat(";") {
            return true;
        }
        let mut decl = self.parse_declarator();
        let macros = self.skip_fun_like_apps();
        if decl.name.is_none() {
            if self.eat("{") {
                self.skip_braces();
                self.eat(";");
                return true;
            }
            self.skip_to_semi();
            return true;
        }
        if !decl.is_fun && matches!(self.peek(), Some(Ctok::Punct(p)) if p == "(") {
            self.pos += 1;
            decl.is_fun = true;
            decl.fun_params = self.parse_raw_params();
            if !self.eat(")") {
                self.skip_to_semi();
                return true;
            }
        }
        if macros > 0 && !decl.is_fun {
            self.warn("skipping declarator wrapped in a function-like macro".to_string());
            self.skip_to_semi();
            return true;
        }
        if decl.is_fun {
            self.skip_fun_like_apps();
            let name = decl.name.clone().unwrap_or_default();
            let (params, variadic) = self.fun_param_types(decl.fun_params);
            if self.eat("{") {
                self.skip_braces();
            } else if !self.eat(";") {
                self.skip_to_semi();
            }
            if decl.is_funptr {
                return true;
            }
            if !name.is_empty() && primary {
                let mut ret = base;
                for _ in 0..decl.ptr_depth {
                    ret = Cty::Ptr(Box::new(ret));
                }
                let docs = self.take_doc(save);
                self.funcs.push(CFunc { name, ret, params, variadic, docs });
            }
            return true;
        }
        if self.eat("{") {
            self.skip_braces();
            self.eat(";");
            return true;
        }
        self.skip_to_semi();
        true
    }

    fn skip_fun_like_apps(&mut self) -> usize {
        let mut skipped = 0;
        loop {
            let name = match self.peek().cloned() {
                Some(Ctok::Ident(n)) if self.fun_like.contains_key(&n) => n,
                _ => break,
            };
            let after = self.toks.get(self.pos + 1).map(|(t, _)| t.clone());
            if !matches!(after, Some(Ctok::Punct(p)) if p == "(") {
                break;
            }
            let _ = name;
            self.pos += 2;
            let mut depth = 1usize;
            while let Some(t) = self.next() {
                match &t {
                    Ctok::Punct(p) if p == "(" => depth += 1,
                    Ctok::Punct(p) if p == ")" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            skipped += 1;
        }
        skipped
    }

    fn fun_param_types(&mut self, pre: Vec<RawParam>) -> (Vec<(String, Cty)>, bool) {
        let mut out = Vec::new();
        let mut variadic = false;
        if pre.len() == 1 && pre[0].is_void_alone {
            return (out, false);
        }
        for p in pre {
            if p.is_ellipsis {
                variadic = true;
                continue;
            }
            out.push((p.name, p.ty));
        }
        (out, variadic)
    }

    fn parse_typedef_decl(&mut self, specs: DeclSpecs) {
        loop {
            let save = self.pos;
            let decl = self.parse_declarator();
            let Some(name) = decl.name.clone() else {
                self.pos = save;
                self.skip_to_semi();
                return;
            };
            let mut ty = specs.base.clone().unwrap_or(Cty::Unknown(name.clone()));
            if decl.is_funptr || decl.is_fun {
                ty = Cty::Fun;
            } else {
                for _ in 0..decl.ptr_depth {
                    ty = Cty::Ptr(Box::new(ty));
                }
            }
            self.typedefs.insert(name, ty);
            if !self.eat(",") {
                break;
            }
        }
        if self.eat("{") {
            self.skip_braces();
        }
        self.eat(";");
    }

    fn parse_decl_specs(&mut self) -> Option<DeclSpecs> {
        let mut specs = DeclSpecs::default();
        let mut seen_type = false;
        let mut unsigned = false;
        let mut short = false;
        let mut long_count = 0usize;
        let mut kind: Option<String> = None;
        loop {
            let t = self.peek()?.clone();
            match &t {
                Ctok::Ident(s) if s == "typedef" => {
                    specs.is_typedef = true;
                    self.pos += 1;
                }
                Ctok::Ident(s)
                    if s == "extern" || s == "static" || s == "auto" || s == "register" =>
                {
                    self.pos += 1;
                }
                Ctok::Ident(s) if s == "const" || s == "volatile" || s == "restrict" => {
                    self.pos += 1;
                }
                Ctok::Ident(s) if s == "inline" || s == "__inline" || s == "__inline__" => {
                    self.pos += 1;
                }
                Ctok::Ident(s)
                    if s == "__cdecl" || s == "__stdcall" || s == "__fastcall"
                        || s == "__thiscall" || s == "SQLITE_CDECL"
                        || s == "SQLITE_STDCALL" =>
                {
                    self.pos += 1;
                }
                Ctok::Ident(s) if s == "__attribute__" => {
                    self.pos += 1;
                    if self.eat("(") {
                        self.skip_balanced();
                    }
                }
                Ctok::Ident(s) if s == "__declspec" => {
                    self.pos += 1;
                    if self.eat("(") {
                        self.skip_balanced();
                    }
                }
                Ctok::Ident(s)
                    if s == "void" || s == "char" || s == "short" || s == "int"
                        || s == "long" || s == "float" || s == "double"
                        || s == "signed" || s == "unsigned" || s == "_Bool" =>
                {
                    self.pos += 1;
                    seen_type = true;
                    match s.as_str() {
                        "unsigned" => unsigned = true,
                        "short" => short = true,
                        "long" => long_count += 1,
                        _ => kind = Some(s.clone()),
                    }
                }
                Ctok::Ident(s) if s == "struct" || s == "union" || s == "enum" => {
                    self.pos += 1;
                    let is_union = s == "union";
                    let is_enum = s == "enum";
                    let name = match self.peek().cloned() {
                        Some(Ctok::Ident(n)) => {
                            self.pos += 1;
                            Some(n)
                        }
                        _ => None,
                    };
                    if self.eat("{") {
                        if is_enum {
                            self.parse_enum_body();
                        } else {
                            self.skip_braces();
                        }
                        if let Some(n) = &name {
                            if is_union {
                                self.unions.insert(n.clone());
                            } else {
                                self.defined_recs.insert(n.clone());
                            }
                        }
                        specs.base = Some(if is_enum {
                            Cty::EnumTy(name.clone().unwrap_or_default())
                        } else if is_union {
                            Cty::Union(name.clone().unwrap_or_default())
                        } else {
                            Cty::Rec(name.clone().unwrap_or_default())
                        });
                        seen_type = true;
                    } else if let Some(n) = name {
                        specs.base = Some(if is_enum {
                            Cty::EnumTy(n)
                        } else if is_union {
                            Cty::Union(n)
                        } else {
                            Cty::Rec(n)
                        });
                        seen_type = true;
                    } else {
                        return None;
                    }
                }
                Ctok::Ident(s) if s == "_Complex" || s == "_Imaginary" => {
                    self.pos += 1;
                    kind = Some("double".to_string());
                    seen_type = true;
                }
                Ctok::Ident(s) => {
                    if seen_type {
                        break;
                    }
                    if self.typedefs.contains_key(s) || Self::is_known_type_name(s) {
                        self.pos += 1;
                        specs.base = Some(Cty::Named(s.clone()));
                        seen_type = true;
                    } else if self.peek_ahead_is_type_start() {
                        self.pos += 1;
                    } else {
                        self.pos += 1;
                        specs.base = Some(Cty::Named(s.clone()));
                        seen_type = true;
                    }
                }
                _ => break,
            }
        }
        if !seen_type && specs.base.is_none() {
            return None;
        }
        if specs.base.is_none() {
            specs.base = Some(combine_specs(kind.as_deref(), unsigned, short, long_count));
        }
        Some(specs)
    }

    fn is_known_type_name(s: &str) -> bool {
        matches!(
            s,
            "bool" | "size_t" | "ssize_t" | "ptrdiff_t" | "intptr_t" | "uintptr_t"
                | "wchar_t" | "char16_t" | "char32_t" | "int8_t" | "uint8_t"
                | "int16_t" | "uint16_t" | "int32_t" | "uint32_t" | "int64_t"
                | "uint64_t" | "int_least8_t" | "int_least16_t" | "int_least32_t"
                | "int_least64_t" | "uint_least8_t" | "uint_least16_t"
                | "uint_least32_t" | "uint_least64_t" | "int_fast8_t"
                | "int_fast16_t" | "int_fast32_t" | "int_fast64_t"
                | "uint_fast8_t" | "uint_fast16_t" | "uint_fast32_t"
                | "uint_fast64_t" | "intmax_t" | "uintmax_t" | "off_t"
                | "time_t" | "FILE" | "va_list" | "fpos_t" | "div_t" | "ldiv_t"
        )
    }

    fn peek_ahead_is_type_start(&self) -> bool {
        match self.toks.get(self.pos + 1).map(|(t, _)| t.clone()) {
            Some(Ctok::Ident(s)) => {
                matches!(
                    s.as_str(),
                    "void" | "char" | "short" | "int" | "long" | "float" | "double"
                        | "signed" | "unsigned" | "const" | "volatile" | "restrict"
                        | "struct" | "union" | "enum" | "bool" | "size_t"
                ) || self.typedefs.contains_key(&s)
                    || Self::is_known_type_name(&s)
            }
            Some(Ctok::Punct(p)) => p == "*" || p == "(",
            _ => false,
        }
    }

    fn parse_declarator(&mut self) -> Declarator {
        let mut d = Declarator::default();
        while self.eat("*") {
            d.ptr_depth += 1;
            while matches!(self.peek(), Some(Ctok::Ident(s)) if s == "const" || s == "volatile" || s == "restrict")
            {
                self.pos += 1;
            }
        }
        self.parse_direct_declarator(d)
    }

    fn parse_direct_declarator(&mut self, mut d: Declarator) -> Declarator {
        match self.peek().cloned() {
            Some(Ctok::Ident(name)) => {
                self.pos += 1;
                if d.name.is_none() {
                    d.name = Some(name);
                }
                self.parse_suffixes(d)
            }
            Some(Ctok::Punct(p)) if p == "(" => {
                self.pos += 1;
                let inner = self.parse_declarator();
                if !self.eat(")") {
                    return d;
                }
                if inner.ptr_depth > 0 || inner.name.is_some() {
                    d.name = inner.name;
                    d.ptr_depth += inner.ptr_depth;
                    d = self.parse_suffixes(d);
                    if d.is_fun {
                        d.is_funptr = true;
                    }
                } else {
                    d = self.parse_suffixes(d);
                }
                d
            }
            _ => d,
        }
    }

    fn parse_suffixes(&mut self, mut d: Declarator) -> Declarator {
        loop {
            if self.eat("[") {
                let mut pdepth = 0usize;
                while let Some(t) = self.next() {
                    match &t {
                        Ctok::Punct(p) if p == "[" => pdepth += 1,
                        Ctok::Punct(p) if p == "]" => {
                            if pdepth == 0 {
                                break;
                            }
                            pdepth -= 1;
                        }
                        _ => {}
                    }
                }
                d.ptr_depth += 1;
            } else if matches!(self.peek(), Some(t) if tok_is(t, "(")) {
                self.pos += 1;
                d.is_fun = true;
                d.fun_params = self.parse_raw_params();
                if !self.eat(")") {
                    return d;
                }
            } else {
                break;
            }
        }
        d
    }

    fn parse_raw_params(&mut self) -> Vec<RawParam> {
        let mut out = Vec::new();
        if self.eat(")") {
            self.pos -= 1;
            return out;
        }
        if matches!(self.peek(), Some(Ctok::Ident(s)) if s == "void") {
            let after = self.toks.get(self.pos + 1).map(|(t, _)| t.clone());
            if matches!(after, Some(Ctok::Punct(p)) if p == ")") {
                self.pos += 1;
                out.push(RawParam {
                    ty: Cty::Void,
                    name: String::new(),
                    is_ellipsis: false,
                    is_void_alone: true,
                });
                return out;
            }
        }
        loop {
            if self.eat("...") {
                out.push(RawParam {
                    ty: Cty::Void,
                    name: String::new(),
                    is_ellipsis: true,
                    is_void_alone: false,
                });
                break;
            }
            let save = self.pos;
            let Some(specs) = self.parse_decl_specs() else {
                self.pos = save;
                break;
            };
            let base = specs.base.clone().unwrap_or(Cty::Unknown("?".to_string()));
            let decl = self.parse_declarator();
            let pname = decl.name.clone().unwrap_or_default();
            let mut ty = base;
            if decl.is_funptr || decl.is_fun {
                ty = Cty::Fun;
            } else {
                for _ in 0..decl.ptr_depth {
                    ty = Cty::Ptr(Box::new(ty));
                }
            }
            out.push(RawParam { ty, name: pname, is_ellipsis: false, is_void_alone: false });
            if !self.eat(",") {
                break;
            }
            if self.eat("...") {
                out.push(RawParam {
                    ty: Cty::Void,
                    name: String::new(),
                    is_ellipsis: true,
                    is_void_alone: false,
                });
                break;
            }
        }
        out
    }

    fn parse_enum_body(&mut self) {
        let mut value: i64 = -1;
        loop {
            if self.eat("}") {
                break;
            }
            let estart = self.pos;
            let enumerator = match self.next() {
                Some(Ctok::Ident(n)) => n,
                _ => {
                    self.skip_to_brace_or_comma();
                    continue;
                }
            };
            if self.eat("=") {
                let mut expr = String::new();
                let mut pdepth = 0usize;
                while let Some(t) = self.peek().cloned() {
                    match &t {
                        Ctok::Punct(p) if (p == "," || p == "}") && pdepth == 0 => break,
                        Ctok::Punct(p) if p == "(" => {
                            pdepth += 1;
                            expr.push('(');
                            self.pos += 1;
                        }
                        Ctok::Punct(p) if p == ")" => {
                            pdepth = pdepth.saturating_sub(1);
                            expr.push(')');
                            self.pos += 1;
                        }
                        Ctok::Ident(s) => {
                            expr.push_str(s);
                            expr.push(' ');
                            self.pos += 1;
                        }
                        Ctok::Num(n) => {
                            expr.push_str(n);
                            expr.push(' ');
                            self.pos += 1;
                        }
                        Ctok::Chr(c) => {
                            expr.push('\'');
                            expr.push_str(c);
                            expr.push('\'');
                            self.pos += 1;
                        }
                        _ => {
                            self.pos += 1;
                        }
                    }
                }
                value = if_eval(&expr, &self.defines, &self.int_consts);
            } else {
                value = value.wrapping_add(1);
            }
            if self.at_primary() {
                self.consts.push((enumerator.clone(), ConstLit::Int(value)));
                let docs = self.take_doc(estart);
                if !docs.is_empty() {
                    self.const_docs.entry(enumerator.clone()).or_insert(docs);
                }
            }
            self.int_consts.insert(enumerator, value);
            if !self.eat(",") {
                self.eat("}");
                break;
            }
        }
    }

    fn skip_to_brace_or_comma(&mut self) {
        while let Some(t) = self.peek().cloned() {
            if matches!(t, Ctok::Punct(p) if p == "," || p == "}") {
                break;
            }
            self.pos += 1;
        }
    }
}

#[derive(Debug, Clone, Default)]
struct DeclSpecs {
    is_typedef: bool,
    base: Option<Cty>,
}

#[derive(Debug, Clone)]
struct RawParam {
    ty: Cty,
    name: String,
    is_ellipsis: bool,
    is_void_alone: bool,
}

#[derive(Debug, Clone, Default)]
struct Declarator {
    name: Option<String>,
    ptr_depth: usize,
    is_funptr: bool,
    is_fun: bool,
    fun_params: Vec<RawParam>,
}

fn combine_specs(kind: Option<&str>, unsigned: bool, short: bool, long_count: usize) -> Cty {
    match kind {
        Some("void") => Cty::Void,
        Some("_Bool") => Cty::Bool,
        Some("float") | Some("double") => Cty::Float,
        Some("char") => Cty::Byte,
        Some("short") | Some("int") | Some("signed") | None => Cty::Int,
        _ if long_count > 0 || short || unsigned => Cty::Int,
        _ => Cty::Int,
    }
}

fn resolve_named(ty: &Cty, typedefs: &BTreeMap<String, Cty>) -> Cty {
    let mut cur = ty.clone();
    let mut seen = BTreeSet::new();
    loop {
        match cur {
            Cty::Named(n) => {
                if !seen.insert(n.clone()) {
                    return Cty::Unknown(n);
                }
                match typedefs.get(&n) {
                    Some(t) => cur = t.clone(),
                    None => {
                        let mapped = map_known_name(&n);
                        if matches!(mapped, Cty::Named(_)) {
                            return mapped;
                        }
                        cur = mapped;
                    }
                }
            }
            Cty::Ptr(inner) => {
                let r = resolve_named(&inner, typedefs);
                return Cty::Ptr(Box::new(r));
            }
            _ => return cur,
        }
    }
}

fn map_known_name(n: &str) -> Cty {
    match n {
        "bool" => Cty::Bool,
        "va_list" | "__builtin_va_list" | "__gnuc_va_list" => Cty::VaList,
        "FILE" | "fpos_t" => Cty::Rec(n.to_string()),
        "size_t" | "ssize_t" | "ptrdiff_t" | "intptr_t" | "uintptr_t" | "wchar_t"
        | "char16_t" | "char32_t" | "int16_t" | "uint16_t" | "int32_t"
        | "uint32_t" | "int64_t" | "uint64_t" | "int_least16_t" | "int_least32_t"
        | "int_least64_t" | "uint_least16_t" | "uint_least32_t" | "uint_least64_t"
        | "int_fast16_t" | "int_fast32_t" | "int_fast64_t" | "uint_fast16_t"
        | "uint_fast32_t" | "uint_fast64_t" | "intmax_t" | "uintmax_t" | "off_t"
        | "time_t" => Cty::Int,
        "int8_t" | "uint8_t" => Cty::Byte,
        _ => Cty::Named(n.to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cat {
    Scalar,
    Str,
    PodPtr,
    ByValue,
    Opaque,
    VoidPtr,
    Callback,
    Complex,
}

fn categorize(ty: &Cty, typedefs: &BTreeMap<String, Cty>, defined: &BTreeSet<String>) -> Cat {
    let r = resolve_named(ty, typedefs);
    match r {
        Cty::Void => Cat::Scalar,
        Cty::Bool | Cty::Byte | Cty::Int | Cty::Float => Cat::Scalar,
        Cty::VaList => Cat::PodPtr,
        Cty::EnumTy(_) => Cat::Scalar,
        Cty::Fun => Cat::Callback,
        Cty::Rec(_) | Cty::Union(_) => Cat::ByValue,
        Cty::Unknown(_) | Cty::Named(_) => Cat::Complex,
        Cty::Ptr(inner) => categorize_ptr(&inner, typedefs, defined),
    }
}

fn categorize_ptr(
    inner: &Cty,
    typedefs: &BTreeMap<String, Cty>,
    defined: &BTreeSet<String>,
) -> Cat {
    let r = resolve_named(inner, typedefs);
    match r {
        Cty::Void => Cat::VoidPtr,
        Cty::Fun => Cat::Callback,
        Cty::VaList => Cat::Complex,
        Cty::Bool | Cty::Int | Cty::Float | Cty::EnumTy(_) => Cat::PodPtr,
        Cty::Byte => Cat::Str,
        Cty::Rec(n) => {
            if defined.contains(&n) {
                Cat::PodPtr
            } else {
                Cat::Opaque
            }
        }
        Cty::Union(_) => Cat::Opaque,
        Cty::Ptr(_) => Cat::Complex,
        Cty::Unknown(_) | Cty::Named(_) => Cat::Complex,
    }
}

#[cfg(test)]
fn cat_name(c: &Cat) -> &'static str {
    match c {
        Cat::Scalar => "scalar",
        Cat::Str => "string",
        Cat::PodPtr => "podptr",
        Cat::ByValue => "byvalue",
        Cat::Opaque => "opaque",
        Cat::VoidPtr => "voidptr",
        Cat::Callback => "callback",
        Cat::Complex => "complex",
    }
}

#[cfg(test)]
pub(crate) fn debug_class(
    f: &CFunc,
    typedefs: &BTreeMap<String, Cty>,
    defined: &BTreeSet<String>,
) -> String {
    let class = classify_func(f, typedefs, defined);
    match class {
        Class::Proxyable => "proxyable/scalars-only".to_string(),
        Class::Marshalable => {
            let mut cats = vec![categorize(&f.ret, typedefs, defined)];
            for (_, p) in &f.params {
                cats.push(categorize(p, typedefs, defined));
            }
            let mut kinds: BTreeSet<&str> = BTreeSet::new();
            for c in &cats {
                if *c != Cat::Scalar {
                    kinds.insert(cat_name(c));
                }
            }
            let v: Vec<&str> = kinds.into_iter().collect();
            format!("marshalable/{}", v.join("+"))
        }
        Class::Handletable => "handletable/opaque-handles-as-ids".to_string(),
        Class::NotProxyable(r) => format!("not-proxyable/{r}"),
    }
}

fn classify_func(f: &CFunc, typedefs: &BTreeMap<String, Cty>, defined: &BTreeSet<String>) -> Class {
    if f.variadic {
        return Class::NotProxyable("variadic".to_string());
    }
    let mut cats = vec![categorize(&f.ret, typedefs, defined)];
    for (_, p) in &f.params {
        cats.push(categorize(p, typedefs, defined));
    }
    if cats.contains(&Cat::Callback) {
        return Class::NotProxyable("callback".to_string());
    }
    if cats.iter().all(|c| {
        matches!(c, Cat::Scalar | Cat::Str | Cat::PodPtr | Cat::ByValue | Cat::Opaque)
    }) && cats.contains(&Cat::Opaque)
    {
        return Class::Handletable;
    }
    if cats.contains(&Cat::Opaque) || cats.contains(&Cat::VoidPtr) || cats.contains(&Cat::Complex)
    {
        let hit = cats
            .iter()
            .find(|c| matches!(c, Cat::Opaque | Cat::VoidPtr | Cat::Complex))
            .unwrap();
        let reason = match hit {
            Cat::Opaque => "opaque",
            Cat::VoidPtr => "voidptr",
            _ => "complex",
        };
        return Class::NotProxyable(reason.to_string());
    }
    if cats.iter().any(|c| matches!(c, Cat::Str | Cat::PodPtr | Cat::ByValue)) {
        return Class::Marshalable;
    }
    Class::Proxyable
}

fn rnx_scalar(ty: &Cty) -> Option<&'static str> {
    match ty {
        Cty::Bool => Some("Bool"),
        Cty::Byte => Some("Byte"),
        Cty::Int | Cty::EnumTy(_) => Some("Int"),
        Cty::Float => Some("Float"),
        _ => None,
    }
}

fn map_type(
    ty: &Cty,
    typedefs: &BTreeMap<String, Cty>,
    defined: &BTreeSet<String>,
) -> Result<Option<String>, String> {
    let r = resolve_named(ty, typedefs);
    match &r {
        Cty::Void | Cty::Fun | Cty::Rec(_) | Cty::Union(_) | Cty::VaList => Ok(None),
        Cty::Bool | Cty::Byte | Cty::Int | Cty::Float | Cty::EnumTy(_) => {
            Ok(Some(rnx_scalar(&r).unwrap().to_string()))
        }
        Cty::Ptr(inner) => {
            let d = resolve_named(inner, typedefs);
            match &d {
                Cty::Void | Cty::Fun | Cty::VaList => Ok(None),
                Cty::Rec(_) | Cty::Union(_) => Ok(Some("Pointer<Byte>".to_string())),
                Cty::Bool | Cty::Byte | Cty::Int | Cty::Float | Cty::EnumTy(_) => {
                    if matches!(&d, Cty::Byte) {
                        Ok(Some("Pointer<Byte>".to_string()))
                    } else {
                        Ok(Some(format!("Pointer<{}>", rnx_scalar(&d).unwrap())))
                    }
                }
                Cty::Ptr(deep) => {
                    let dd = resolve_named(deep, typedefs);
                    match &dd {
                        Cty::Rec(n) if !defined.contains(n) => {
                            Ok(Some("Pointer<Byte>".to_string()))
                        }
                        _ => Ok(None),
                    }
                }
                Cty::Unknown(n) | Cty::Named(n) => {
                    Err(format!("unknown C type `{n}` (add a typedef or skip the function)"))
                }
            }
        }
        Cty::Unknown(n) | Cty::Named(n) => {
            Err(format!("unknown C type `{n}` (add a typedef or skip the function)"))
        }
    }
}

fn expand_fun_like(
    toks: &[Ctok],
    fun_like: &BTreeMap<String, (Vec<String>, Vec<Ctok>)>,
) -> Vec<Ctok> {
    let mut out: Vec<Ctok> = Vec::with_capacity(toks.len());
    let mut i = 0;
    let mut expansions = 0usize;
    while i < toks.len() {
        let t = &toks[i];
        let entry = match t {
            Ctok::Ident(n) => fun_like.get(n),
            _ => None,
        };
        let Some((params, body)) = entry else {
            out.push(t.clone());
            i += 1;
            continue;
        };
        if expansions > 10_000 {
            out.push(t.clone());
            i += 1;
            continue;
        }
        let next_is_paren = matches!(toks.get(i + 1), Some(Ctok::Punct(p)) if p == "(");
        if !next_is_paren {
            out.push(t.clone());
            i += 1;
            continue;
        }
        let mut depth = 0usize;
        let mut args: Vec<Vec<Ctok>> = vec![Vec::new()];
        let mut j = i + 1;
        let mut ok = true;
        while j < toks.len() {
            match &toks[j] {
                Ctok::Punct(p) if p == "(" => {
                    depth += 1;
                    if depth > 1 {
                        args.last_mut().unwrap().push(toks[j].clone());
                    }
                    j += 1;
                }
                Ctok::Punct(p) if p == ")" => {
                    if depth == 0 {
                        ok = false;
                        break;
                    }
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                    args.last_mut().unwrap().push(toks[j].clone());
                    j += 1;
                }
                Ctok::Punct(p) if p == "," && depth == 1 => {
                    args.push(Vec::new());
                    j += 1;
                }
                _ => {
                    args.last_mut().unwrap().push(toks[j].clone());
                    j += 1;
                }
            }
        }
        if !ok || depth != 0 {
            out.push(t.clone());
            i += 1;
            continue;
        }
        if args.len() != params.len() || (args.len() == 1 && params.is_empty() && !args[0].is_empty())
        {
            out.push(t.clone());
            i += 1;
            continue;
        }
        if params.is_empty() && args.len() == 1 && args[0].is_empty() {
            args.clear();
        }
        for b in body {
            match b {
                Ctok::Ident(p) => {
                    if let Some(idx) = params.iter().position(|q| q == p) {
                        for a in &args[idx] {
                            out.push(a.clone());
                        }
                    } else {
                        out.push(b.clone());
                    }
                }
                _ => out.push(b.clone()),
            }
        }
        expansions += 1;
        i = j;
    }
    out
}

fn expand_defines(toks: &[Ctok], obj: &BTreeMap<String, Vec<Ctok>>) -> Vec<Ctok> {
    let mut cur: std::borrow::Cow<[Ctok]> = std::borrow::Cow::Borrowed(toks);
    for _ in 0..8 {
        let Some(next) = expand_once(&cur, obj) else {
            break;
        };
        let unchanged = next == &*cur;
        cur = std::borrow::Cow::Owned(next);
        if unchanged {
            break;
        }
    }
    cur.into_owned()
}

fn expand_once(toks: &[Ctok], obj: &BTreeMap<String, Vec<Ctok>>) -> Option<Vec<Ctok>> {
    if !toks
        .iter()
        .any(|t| matches!(t, Ctok::Ident(n) if obj.contains_key(n)))
    {
        return None;
    }
    let mut out = Vec::with_capacity(toks.len());
    for t in toks {
        match t {
            Ctok::Ident(n) => {
                if let Some(rep) = obj.get(n) {
                    for r in rep {
                        out.push(r.clone());
                    }
                } else {
                    out.push(t.clone());
                }
            }
            _ => out.push(t.clone()),
        }
    }
    Some(out)
}

fn sanitize_ident(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if out.is_empty() {
        out.push_str("arg");
    }
    out
}

fn is_rnx_keyword(name: &str) -> bool {
    matches!(
        name,
        "fn" | "let" | "const" | "class" | "struct" | "enum" | "record" | "trait"
            | "interface" | "return" | "if" | "else" | "for" | "while" | "do"
            | "switch" | "break" | "continue" | "new" | "this" | "super"
            | "import" | "export" | "from" | "as" | "unsafe" | "async"
            | "await" | "try" | "catch" | "throw" | "defer" | "init"
            | "deinit" | "true" | "false" | "null" | "is" | "in"
    )
}

fn param_name(raw: &str, idx: usize, mode: CaseMode, taken: &mut BTreeSet<String>) -> String {
    let raw_base = if raw.is_empty() {
        format!("arg{idx}")
    } else {
        sanitize_ident(raw)
    };
    let base = convert_case(mode, &raw_base);
    let guarded = if is_rnx_keyword(&base) {
        format!("{base}_")
    } else {
        base
    };
    let mut cand = guarded.clone();
    let mut n = 2u32;
    while !taken.insert(cand.clone()) {
        cand = format!("{guarded}{n}");
        n += 1;
    }
    cand
}

fn escape_str(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn annotation_set(
    target: &str,
    generator: &str,
    upstream: &str,
    title: &str,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    out.insert("run.rasmalai.kind".to_string(), KIND.to_string());
    out.insert("run.rasmalai.role".to_string(), ROLE.to_string());
    out.insert("run.rasmalai.target".to_string(), target.to_string());
    out.insert("run.rasmalai.generator".to_string(), generator.to_string());
    out.insert("run.rasmalai.upstream".to_string(), upstream.to_string());
    out.insert("org.opencontainers.image.title".to_string(), title.to_string());
    out
}

pub fn verify_annotations(ann: &BTreeMap<String, String>) -> Result<(), String> {
    let get = |k: &str| ann.get(k).map(|s| s.as_str()).unwrap_or("");
    if get("run.rasmalai.kind") != KIND {
        return Err(format!(
            "bad run.rasmalai.kind `{}` (expected `{KIND}`)",
            get("run.rasmalai.kind")
        ));
    }
    if get("run.rasmalai.role") != ROLE {
        return Err(format!(
            "bad run.rasmalai.role `{}` (expected `{ROLE}`)",
            get("run.rasmalai.role")
        ));
    }
    if !crate::oci::valid_target(get("run.rasmalai.target")) {
        return Err(format!(
            "bad run.rasmalai.target `{}` (expected an arch-vendor-os-env triple)",
            get("run.rasmalai.target")
        ));
    }
    if !crate::oci::valid_generator(get("run.rasmalai.generator")) {
        return Err(format!(
            "bad run.rasmalai.generator `{}` (expected `<name> <semver>`)",
            get("run.rasmalai.generator")
        ));
    }
    if !crate::oci::valid_upstream(get("run.rasmalai.upstream")) {
        return Err(format!(
            "bad run.rasmalai.upstream `{}` (expected `<name>@sha256:<hex>`)",
            get("run.rasmalai.upstream")
        ));
    }
    if !crate::oci::valid_title(get("org.opencontainers.image.title")) {
        return Err(format!(
            "bad org.opencontainers.image.title `{}` (expected a plain filename)",
            get("org.opencontainers.image.title")
        ));
    }
    Ok(())
}

fn render_oci_json(
    annotations: &BTreeMap<String, String>,
    digest: &str,
    tally: &ClassTally,
    skipped: &[(String, String)],
) -> String {
    let mut out = String::from("{\n");
    out.push_str(&format!("  \"digest\": \"{digest}\",\n"));
    out.push_str("  \"annotations\": {\n");
    let mut first = true;
    for (k, v) in annotations {
        if !first {
            out.push_str(",\n");
        }
        first = false;
        out.push_str(&format!("    \"{k}\": \"{v}\""));
    }
    out.push_str("\n  },\n");
    out.push_str(&format!(
        "  \"profile\": {{\"proxyable\": {}, \"marshalable\": {}, \"handletable\": {}, \"not_proxyable\": {}, \"skipped\": [",
        tally.proxyable, tally.marshalable, tally.handletable, tally.not_proxyable
    ));
    for (i, (name, reason)) in skipped.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!("{{\"name\": \"{name}\", \"reason\": \"{reason}\"}}"));
    }
    out.push_str("]}\n}\n");
    out
}

pub fn generate(opts: &BindgenOptions) -> Result<BindgenOutput, String> {
    if opts.headers.is_empty() {
        return Err("no --header given".to_string());
    }
    if opts.native_lib.is_empty() {
        return Err("no --native-lib given".to_string());
    }
    if opts.native_lib.contains('"') || opts.native_lib.contains('\n') {
        return Err("bad --native-lib (must not contain quotes)".to_string());
    }
    if opts.pkg_name.is_empty() {
        return Err("no --pkg-name given".to_string());
    }
    let mut sorted_headers = opts.headers.clone();
    sorted_headers.sort();
    let mut upstream_bytes = Vec::new();
    for h in &sorted_headers {
        let bytes =
            std::fs::read(h).map_err(|e| format!("cannot read `{}`: {e}", h.display()))?;
        upstream_bytes.extend_from_slice(&bytes);
    }
    let upstream_hex = Sha256::hexdigest(&upstream_bytes);
    let upstream_name = opts.upstream_name.clone().unwrap_or_else(|| opts.pkg_name.clone());
    if upstream_name.is_empty()
        || !upstream_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return Err(format!(
            "bad upstream name `{upstream_name}` (expected `[A-Za-z0-9._-]+`)"
        ));
    }
    let upstream = format!("{upstream_name}@sha256:{upstream_hex}");
    let header_names: Vec<String> = sorted_headers
        .iter()
        .map(|h| {
            h.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| h.display().to_string())
        })
        .collect();

    let pred = predefines(&opts.target)?;
    let lexed_pred: BTreeMap<String, Vec<Ctok>> =
        pred.iter().map(|(n, b)| (n.clone(), lex_c(b))).collect();
    let mut pp = Pp {
        include_dirs: &opts.include_dirs,
        primary: true,
        toks: Vec::new(),
        doc_marks: Vec::new(),
        define_docs: BTreeMap::new(),
        state: PpState {
            defines: pred,
            lexed_defines: lexed_pred,
            fun_like: BTreeMap::new(),
            primary_defines: BTreeSet::new(),
            active: Vec::new(),
            taken: Vec::new(),
        },
        consts: BTreeMap::new(),
        visited: BTreeSet::new(),
    };
    for h in &sorted_headers {
        process_file(h, &mut pp, 0)?;
    }
    if !pp.state.active.is_empty() {
        return Err("unterminated conditional in headers".to_string());
    }

    let mut parser = DeclParser {
        toks: pp.toks,
        pos: 0,
        doc_marks: pp.doc_marks,
        mark_cursor: 0,
        fun_like: pp.state.fun_like,
        typedefs: BTreeMap::new(),
        defined_recs: BTreeSet::new(),
        unions: BTreeSet::new(),
        funcs: Vec::new(),
        consts: Vec::new(),
        const_docs: BTreeMap::new(),
        int_consts: BTreeMap::new(),
        warnings: Vec::new(),
        defines: pp.state.defines,
    };
    parser.parse_unit();
    let primary_defs = pp.state.primary_defines;

    let mut seen_consts = BTreeSet::new();
    let mut consts: Vec<ConstVal> = Vec::new();
    for (name, lit) in parser.consts {
        if seen_consts.insert(name.clone()) {
            let docs = parser.const_docs.get(&name).cloned().unwrap_or_default();
            consts.push(ConstVal { name, value: lit, docs });
        }
    }
    let mut define_consts: Vec<ConstVal> = Vec::new();
    let mut int_consts = parser.int_consts;
    for name in &primary_defs {
        if seen_consts.contains(name) {
            continue;
        }
        if let Some(body) = parser.defines.get(name).cloned() {
            let body = body.trim().to_string();
            let docs = pp.define_docs.get(name).cloned().unwrap_or_default();
            if body.starts_with('"') && body.ends_with('"') && body.len() >= 2 {
                seen_consts.insert(name.clone());
                define_consts.push(ConstVal {
                    name: name.clone(),
                    value: ConstLit::Str(body[1..body.len() - 1].to_string()),
                    docs,
                });
                continue;
            }
            if !body.is_empty()
                && !body.starts_with('"')
                && let Some(v) = const_expr_value(&body, &parser.defines, &int_consts)
            {
                int_consts.insert(name.clone(), v);
                seen_consts.insert(name.clone());
                define_consts.push(ConstVal {
                    name: name.clone(),
                    value: ConstLit::Int(v),
                    docs,
                });
            }
        }
    }
    for c in define_consts {
        consts.push(c);
    }
    consts.sort_by(|a, b| a.name.cmp(&b.name));

    let mut tally = ClassTally::default();
    let mut kept: Vec<(CFunc, EmitShape)> = Vec::new();
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut warnings = parser.warnings;
    let mut seen_fns = BTreeSet::new();
    for f in &parser.funcs {
        if !seen_fns.insert(f.name.clone()) {
            continue;
        }
        if !opts.prefixes.is_empty() && !opts.prefixes.iter().any(|p| f.name.starts_with(p)) {
            continue;
        }
        if opts.skips.iter().any(|s| s == &f.name) {
            skipped.push((f.name.clone(), "skip".to_string()));
            continue;
        }
        let class = classify_func(&f, &parser.typedefs, &parser.defined_recs);
        match &class {
            Class::Proxyable => tally.proxyable += 1,
            Class::Marshalable => tally.marshalable += 1,
            Class::Handletable => tally.handletable += 1,
            Class::NotProxyable(_) => tally.not_proxyable += 1,
        }
        let has_va_list = {
            let mut all: Vec<&Cty> = vec![&f.ret];
            all.extend(f.params.iter().map(|(_, t)| t));
            all.iter()
                .any(|t| matches!(resolve_named(t, &parser.typedefs), Cty::VaList))
        };
        if has_va_list {
            skipped.push((f.name.clone(), "va_list".to_string()));
            continue;
        }
        let hard_skip = match &class {
            Class::NotProxyable(r) => r == "variadic" || r == "callback" || r == "voidptr",
            _ => false,
        };
        if hard_skip {
            let reason = match class {
                Class::NotProxyable(r) => r,
                _ => "complex".to_string(),
            };
            skipped.push((f.name.clone(), reason));
            continue;
        }
        match emit_shape(&f, &parser.typedefs, &parser.defined_recs, opts.case) {
            Ok(Some(shape)) => {
                skipped.retain(|(n, _)| n != &f.name);
                kept.push((f.clone(), shape));
            }
            Ok(None) => {
                let reason = match class {
                    Class::NotProxyable(r) => r,
                    _ => "complex".to_string(),
                };
                if !skipped.iter().any(|(n, _)| n == &f.name) {
                    skipped.push((f.name.clone(), reason));
                }
            }
            Err(e) => return Err(format!("{}: {e}", f.name)),
        }
    }
    skipped.sort();
    kept.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
    route_capi_sections(&mut kept);
    for (f, _) in kept.iter_mut() {
        f.docs = convert_c_doc(&f.docs);
    }

    let mut filtered_consts: Vec<ConstVal> = Vec::new();
    for c in consts {
        if !opts.prefixes.is_empty() && !opts.prefixes.iter().any(|p| c.name.starts_with(p)) {
            continue;
        }
        if opts.skips.iter().any(|s| s == &c.name) {
            continue;
        }
        filtered_consts.push(c);
    }
    for c in filtered_consts.iter_mut() {
        c.docs = convert_c_doc(&c.docs);
    }

    let mut rename_map: BTreeMap<String, String> = BTreeMap::new();
    for (old, new) in &opts.renames {
        if rename_map.insert(old.clone(), new.clone()).is_some() {
            return Err(format!("duplicate rename for `{old}`"));
        }
    }
    if !rename_map.is_empty() {
        let known: BTreeSet<&str> =
            parser.funcs.iter().map(|f| f.name.as_str()).collect();
        for old in rename_map.keys() {
            if !known.contains(old.as_str()) {
                return Err(format!(
                    "unknown rename source `{old}` (no such function in headers)"
                ));
            }
        }
    }
    let mut taken: BTreeSet<String> =
        filtered_consts.iter().map(|c| c.name.clone()).collect();
    let mut display: Vec<String> = Vec::with_capacity(kept.len());
    for (f, _) in &kept {
        let base = match rename_map.get(&f.name) {
            Some(r) => sanitize_ident(r),
            None => convert_case(opts.case, &f.name),
        };
        let guarded = if is_rnx_keyword(&base) {
            format!("{base}_")
        } else {
            base
        };
        let mut cand = guarded.clone();
        let mut n = 2u32;
        while taken.contains(&cand) {
            cand = format!("{guarded}{n}");
            n += 1;
        }
        taken.insert(cand.clone());
        display.push(cand);
    }

    let mut rnx = String::new();
    rnx.push_str(&format!(
        "// @generated {} target={} upstream={} from={}\n",
        generator_string(),
        opts.target,
        upstream,
        header_names.join(",")
    ));
    rnx.push_str(&format!(
        "//! Generated by {} from {} (upstream={}).\n",
        generator_string(),
        header_names.join(","),
        upstream
    ));
    rnx.push_str("//! Do not edit by hand; regenerate with `rnx bindgen`.\n");
    if !kept.is_empty() {
        rnx.push_str("import {\n");
        for (i, ((f, shape), _)) in kept.iter().zip(display.iter()).enumerate() {
            if i > 0 {
                rnx.push_str(",\n");
            }
            if shape.ret == "Void" {
                rnx.push_str(&format!(
                    "    fn {}({}) as __ffi_{}",
                    f.name,
                    shape.params,
                    sanitize_ident(&f.name)
                ));
            } else {
                rnx.push_str(&format!(
                    "    fn {}({}): {} as __ffi_{}",
                    f.name,
                    shape.params,
                    shape.ret,
                    sanitize_ident(&f.name)
                ));
            }
        }
        rnx.push_str("\n} from native \"");
        rnx.push_str(&opts.native_lib);
        rnx.push_str("\"\n\n");
    }
    for ((f, shape), name) in kept.iter().zip(display.iter()) {
        if !f.docs.is_empty() {
            rnx.push_str(&format_doc_comment(&f.docs));
        }
        let ret_ann = if shape.ret == "Void" { String::new() } else { format!(": {}", shape.ret) };
        rnx.push_str(&format!("unsafe fn {name}({}){ret_ann} {{\n", shape.params));
        if shape.ret == "Void" {
            rnx.push_str(&format!(
                "    __ffi_{}({});\n",
                sanitize_ident(&f.name),
                shape.args
            ));
        } else {
            rnx.push_str(&format!(
                "    return __ffi_{}({});\n",
                sanitize_ident(&f.name),
                shape.args
            ));
        }
        rnx.push_str("}\n");
    }
    if !filtered_consts.is_empty() {
        rnx.push('\n');
        for c in &filtered_consts {
            if !c.docs.is_empty() {
                rnx.push_str(&format_doc_comment(&c.docs));
            }
            let (ty, val) = match &c.value {
                ConstLit::Int(n) => ("Int", n.to_string()),
                ConstLit::Str(s) => ("String", format!("\"{}\"", escape_str(s))),
            };
            rnx.push_str(&format!("export const {}: {ty} = {val}\n", c.name));
        }
    }
    if !kept.is_empty() {
        rnx.push('\n');
        rnx.push_str("export {\n");
        for (i, name) in display.iter().enumerate() {
            if i > 0 {
                rnx.push_str(",\n");
            }
            rnx.push_str(&format!("    {name}"));
        }
        rnx.push_str("\n}\n");
    }

    for (name, reason) in &skipped {
        if reason == "skip" {
            continue;
        }
        warnings.push(format!("{name}: not emitted ({reason})"));
    }
    warnings.sort();
    warnings.dedup();

    let annotations = annotation_set(&opts.target, &generator_string(), &upstream, opts.title.as_deref().unwrap_or(TITLE));
    verify_annotations(&annotations)
        .map_err(|e| format!("generated annotations fail verification: {e}"))?;
    let digest = format!("sha256:{}", Sha256::hexdigest(rnx.as_bytes()));
    let oci_json = render_oci_json(&annotations, &digest, &tally, &skipped);
    let emitted = kept.len();
    let consts_count = filtered_consts.len();
    Ok(BindgenOutput { rnx, oci_json, annotations, tally, emitted, consts: consts_count, skipped, warnings })
}

struct EmitShape {
    params: String,
    args: String,
    ret: String,
}

fn emit_shape(
    f: &CFunc,
    typedefs: &BTreeMap<String, Cty>,
    defined: &BTreeSet<String>,
    mode: CaseMode,
) -> Result<Option<EmitShape>, String> {
    if f.variadic {
        return Ok(None);
    }
    let mut params = Vec::new();
    let mut args = Vec::new();
    let mut taken = BTreeSet::new();
    for (i, (pname, p)) in f.params.iter().enumerate() {
        let t = map_type(p, typedefs, defined)?;
        let Some(t) = t else {
            return Ok(None);
        };
        if t == "Void" {
            return Ok(None);
        }
        let aname = param_name(pname, i, mode, &mut taken);
        params.push(format!("{aname}: {t}"));
        args.push(aname);
    }
    let ret = match &f.ret {
        Cty::Void => "Void".to_string(),
        _ => {
            let t = map_type(&f.ret, typedefs, defined)?;
            match t {
                Some(t) if t != "Void" => t,
                _ => return Ok(None),
            }
        }
    };
    Ok(Some(EmitShape { params: params.join(", "), args: args.join(", "), ret }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_opts() -> BindgenOptions {
        BindgenOptions {
            headers: Vec::new(),
            include_dirs: Vec::new(),
            native_lib: "test".to_string(),
            pkg_name: "test".to_string(),
            target: "x86_64-unknown-linux-gnu".to_string(),
            prefixes: Vec::new(),
            skips: Vec::new(),
            case: CaseMode::Keep,
            renames: Vec::new(),
            upstream_name: None,
            title: None,
        }
    }

    fn gen_src_case(src: &str, case: CaseMode, renames: &[(&str, &str)]) -> Result<BindgenOutput, String> {
        let dir = crate::scratch::dir("bindgen-unit");
        let h = dir.join("t.h");
        std::fs::write(&h, src).unwrap();
        let mut opts = test_opts();
        opts.headers = vec![h];
        opts.case = case;
        opts.renames =
            renames.iter().map(|(o, n)| (o.to_string(), n.to_string())).collect();
        generate(&opts)
    }

    fn gen_src(src: &str) -> Result<BindgenOutput, String> {
        let dir = crate::scratch::dir("bindgen-unit");
        let h = dir.join("t.h");
        std::fs::write(&h, src).unwrap();
        let mut opts = test_opts();
        opts.headers = vec![h];
        generate(&opts)
    }

    #[test]
    fn banner_comment_converts_to_doc_block() {
        let out = gen_src(
            "/*\n** CAPI3REF: Open A Database.\n**\n** Open the file and return a handle.\n*/\nint sqlite3_open(const char *name, int flags);\n",
        )
        .unwrap();
        assert!(
            out.rnx.contains("/**\n * Open A Database.\n *\n * Open the file and return a handle.\n */\nunsafe fn sqlite3_open("),
            "{}",
            out.rnx
        );
    }

    #[test]
    fn capi3ref_intro_converts_markup_to_plain_prose() {
        let out = gen_src(
            "/*\n** CAPI3REF: Open A Database.\n** CONSTRUCTOR: sqlite3\n**\n** Open the file and return a handle.\n** ^Normative sentence with [brackets] and <b>bold</b>.\n** See Also: [Using Things].\n** Pipe link [MINI_OK | MINI_DONE] takes the display text.\n*/\nint sqlite3_open(const char *name, int flags);\n",
        )
        .unwrap();
        assert!(
            out.rnx.contains("/**\n * Open A Database.\n *\n * Open the file and return a handle.\n * Normative sentence with brackets and bold.\n * See Also: Using Things.\n * Pipe link MINI_OK takes the display text.\n */\nunsafe fn sqlite3_open("),
            "{}",
            out.rnx
        );
    }

    #[test]
    fn doxygen_block_converts_to_jsdoc_tags() {
        let out = gen_src(
            "/** @brief Add two numbers.\n * @param a first operand.\n * @param b second operand.\n * @return the sum.\n * Uses <code>add</code> and \\c fast paths.\n */\nint add(int a, int b);\n",
        )
        .unwrap();
        assert!(
            out.rnx.contains("/**\n * Add two numbers.\n * @param a first operand.\n * @param b second operand.\n * @returns the sum.\n * Uses `add` and `fast` paths.\n */\nunsafe fn add("),
            "{}",
            out.rnx
        );
    }

    #[test]
    fn kerneldoc_dash_params_become_tags() {
        let out = gen_src(
            "/**\n * my_func() - do things.\n * - @arg: the thing.\n * - @return: zero on success.\n */\nint my_func(int arg);\n",
        )
        .unwrap();
        assert!(
            out.rnx.contains("/**\n * my_func() - do things.\n * @param arg the thing.\n * @returns zero on success.\n */\nunsafe fn my_func("),
            "{}",
            out.rnx
        );
    }

    #[test]
    fn html_lists_become_bullets_and_carets_stripped() {
        let out = gen_src(
            "/*\n** CAPI3REF: Backup.\n**\n** ^(To copy:\n** <ol>\n** <li><b>init()</b> once,\n** <li><b>step()</b> often.\n** </ol>)^\n** Done.\n*/\nint go(void);\n",
        )
        .unwrap();
        assert!(
            out.rnx.contains("/**\n * Backup.\n *\n * To copy:\n *\n * - init() once,\n * - step() often.\n *\n * Done.\n */\nunsafe fn go("),
            "{}",
            out.rnx
        );
    }

    #[test]
    fn capi_section_anchors_route_to_their_symbols() {
        let out = gen_src(
            "/*\n** CAPI3REF: Thing API.\n**\n** Lead prose.\n**\n** [[foo_init()]] <b>foo_init()</b>\n**\n** ^Init docs with [link].\n**\n** [[foo_step()]] <b>foo_step()</b>\n**\n** Step docs.\n*/\nint foo_init(int x);\nint foo_step(int x);\n",
        )
        .unwrap();
        let init_start = out.rnx.find("unsafe fn foo_init(").unwrap();
        let init_doc = &out.rnx[..init_start];
        assert!(init_doc.contains("Thing API."), "{}", out.rnx);
        assert!(init_doc.contains("Lead prose."), "{}", out.rnx);
        assert!(init_doc.contains("Init docs with link."), "{}", out.rnx);
        assert!(!init_doc.contains("Step docs."), "{}", out.rnx);
        assert!(!init_doc.contains("[["), "{}", out.rnx);
        let step_start = out.rnx.find("unsafe fn foo_step(").unwrap();
        let step_doc = &out.rnx[init_start..step_start];
        assert!(step_doc.contains("Step docs."), "{}", out.rnx);
        assert!(!step_doc.contains("Lead prose."), "{}", out.rnx);
        assert!(!step_doc.contains("Init docs"), "{}", out.rnx);
    }

    #[test]
    fn first_star_slash_terminates_doc_prose() {
        let out = gen_src("/* First. */ trailing /* Second. */\nint frob(int x);\n").unwrap();
        assert!(out.rnx.contains("/** First. */\nunsafe fn frob("), "{}", out.rnx);
        assert!(!out.rnx.contains("Second"), "{}", out.rnx);
    }

    #[test]
    fn empty_doc_comments_never_emit() {
        let out = gen_src("/**/\nint a(int x);\n/** */\nint b(int x);\n/***/\nint c(int x);\n").unwrap();
        assert!(!out.rnx.contains("/**"), "{}", out.rnx);
        assert!(out.rnx.contains("unsafe fn a("), "{}", out.rnx);
        assert!(out.rnx.contains("unsafe fn c("), "{}", out.rnx);
    }

    #[test]
    fn doc_attaches_above_wrapper_with_module_header() {
        let out = gen_src("// Open a database file.\nint sqlite3_open(const char *name);\n").unwrap();
        assert!(out.rnx.contains("//! Generated by rnx-bindgen "), "{}", out.rnx);
        assert!(out.rnx.contains("(upstream="), "{}", out.rnx);
        assert!(
            out.rnx.contains("/** Open a database file. */\nunsafe fn sqlite3_open("),
            "{}",
            out.rnx
        );
        assert!(!out.rnx.contains("/** Open a database file. */\nimport"), "{}", out.rnx);
    }

    #[test]
    fn define_block_documents_const() {
        let out = gen_src(
            "/*\n** KEYWORDS: result codes.\n**\n** Success or failure.\n*/\n#define SQLITE_OK 0\n#define SQLITE_ERROR 1\n",
        )
        .unwrap();
        assert!(
            out.rnx.contains("/**\n * KEYWORDS: result codes.\n *\n * Success or failure.\n */\nexport const SQLITE_OK: Int = 0"),
            "{}",
            out.rnx
        );
        assert!(out.rnx.contains("export const SQLITE_ERROR: Int = 1"), "{}", out.rnx);
    }

    #[test]
    fn stray_comments_do_not_leak_across_blank_lines() {
        let out = gen_src(
            "/* License banner for the whole file. */\n#ifndef GUARD_H\n#define GUARD_H\n#endif\n\nint bare(int x);\nint lonely(int y); /* trailing never leaks forward */\n// Doc for next.\nint next(int z);\n",
        )
        .unwrap();
        assert!(!out.rnx.contains("License banner"), "{}", out.rnx);
        assert!(!out.rnx.contains("trailing never leaks"), "{}", out.rnx);
        assert!(out.rnx.contains("/** Doc for next. */\nunsafe fn next("), "{}", out.rnx);
        let bare_pos = out.rnx.find("unsafe fn bare(").unwrap();
        assert!(!out.rnx[..bare_pos].contains("/**"), "{}", out.rnx);
        let lonely_pos = out.rnx.find("unsafe fn lonely(").unwrap();
        assert!(!out.rnx[bare_pos..lonely_pos].contains("/**"), "{}", out.rnx);
    }

    #[test]
    fn star_slash_inside_line_comment_is_sanitized() {
        let out = gen_src("// see a */ b\nint guarded(int x);\n").unwrap();
        assert!(out.rnx.contains("/** see a * / b */\nunsafe fn guarded("), "{}", out.rnx);
    }
    #[test]
    fn bool_maps_to_bool_not_pointer() {
        let out = gen_src("typedef unsigned char Bool;\n_Bool flag(int x);\n").unwrap();
        assert!(out.rnx.contains("fn flag(x: Int): Bool as __ffi_flag"), "{}", out.rnx);
    }

    #[test]
    fn unknown_type_errors() {
        let err = gen_src("Mystery foo(int x);\n").unwrap_err();
        assert!(err.contains("unknown C type"), "{err}");
    }

    #[test]
    fn callback_voidptr_variadic_warn_not_emit() {
        let out = gen_src(
            "typedef void *Handle;\nint cb(int (*f)(int));\nvoid *alloc(int n);\nint flex(const char *fmt, ...);\nint add(int a, int b);\n",
        )
        .unwrap();
        assert!(out.rnx.contains("unsafe fn add"), "{}", out.rnx);
        assert!(!out.rnx.contains("unsafe fn cb"), "{}", out.rnx);
        assert!(!out.rnx.contains("unsafe fn alloc"), "{}", out.rnx);
        assert!(!out.rnx.contains("unsafe fn flex"), "{}", out.rnx);
        let reasons: BTreeMap<&str, &str> =
            out.skipped.iter().map(|(n, r)| (n.as_str(), r.as_str())).collect();
        assert_eq!(reasons.get("cb"), Some(&"callback"));
        assert_eq!(reasons.get("alloc"), Some(&"voidptr"));
        assert_eq!(reasons.get("flex"), Some(&"variadic"));
    }

    #[test]
    fn empty_prefix_means_everything_and_skip_is_exact() {
        let src = "int foo_one(int x);\nint foo_two(int x);\nint bar_two(int x);\n";
        let dir = crate::scratch::dir("bindgen-prefix");
        let h = dir.join("t.h");
        std::fs::write(&h, src).unwrap();
        let mut opts = test_opts();
        opts.headers = vec![h.clone()];
        opts.prefixes = vec!["foo_".to_string()];
        opts.skips = vec!["foo_two".to_string()];
        let out = generate(&opts).unwrap();
        assert!(out.rnx.contains("unsafe fn foo_one"), "{}", out.rnx);
        assert!(!out.rnx.contains("unsafe fn foo_two"), "{}", out.rnx);
        assert!(!out.rnx.contains("unsafe fn bar_two"), "{}", out.rnx);
        assert!(out.skipped.iter().any(|(n, r)| n == "foo_two" && r == "skip"));
    }

    #[test]
    fn opaque_handle_double_ptr_emits() {
        let out = gen_src("typedef struct sqlite3 sqlite3;\nint open(const char *name, sqlite3 **db);\n").unwrap();
        assert!(out.rnx.contains("unsafe fn open"), "{}", out.rnx);
        assert!(out.rnx.contains("Pointer<Byte>"), "{}", out.rnx);
    }

    #[test]
    fn pointer_return_alias_line_stays_tight() {
        let out = gen_src("char *column_text(const char *name, int col);\n").unwrap();
        assert!(
            out.rnx.contains("fn column_text(name: Pointer<Byte>, col: Int): Pointer<Byte> as __ffi_column_text"),
            "{}",
            out.rnx
        );
    }

    #[test]
    fn golden_small_header() {
        let out = gen_src(
            "#define MAGIC 42\ntypedef unsigned char Byte;\nunsigned long size(int n);\nvoid done(void);\n",
        )
        .unwrap();
        assert!(out.rnx.contains("// @generated rnx-bindgen "), "{}", out.rnx);
        assert!(out.rnx.contains("export const MAGIC: Int = 42"), "{}", out.rnx);
        assert!(out.rnx.contains("unsafe fn size(n: Int): Int"), "{}", out.rnx);
        assert!(out.rnx.contains("unsafe fn done()"), "{}", out.rnx);
        assert!(out.rnx.contains("fn done() as __ffi_done"), "{}", out.rnx);
        verify_annotations(&out.annotations).unwrap();
        assert_eq!(out.annotations.get("run.rasmalai.kind").map(|s| s.as_str()), Some("bindings"));
        assert_eq!(out.annotations.get("run.rasmalai.role").map(|s| s.as_str()), Some("bindgen"));
    }

    #[test]
    fn cached_macro_tables_expand_across_many_lines_and_redefinitions() {
        let mut src = String::from(
            "#define RET void\n#define MY_INT int\n#define CHAINED MY_INT\n#define WRAP(t) t\n",
        );
        for i in 0..120 {
            src.push_str(&format!("WRAP(CHAINED) macro_fn_{i}(MY_INT x);\n"));
        }
        src.push_str("#undef MY_INT\n#define MY_INT long\nRET macro_before(void);\n");
        src.push_str("#undef RET\n#define RET int\nRET macro_after(void);\n");
        src.push_str("CHAINED macro_chained(long y);\n");
        let out = gen_src(&src).unwrap();
        for i in [0, 57, 119] {
            assert!(
                out.rnx.contains(&format!("unsafe fn macro_fn_{i}(x: Int): Int")),
                "{}",
                out.rnx
            );
        }
        assert!(out.rnx.contains("unsafe fn macro_before()"), "{}", out.rnx);
        assert!(
            out.rnx.contains("unsafe fn macro_after(): Int"),
            "{}",
            out.rnx
        );
        assert!(
            out.rnx.contains("unsafe fn macro_chained(y: Int): Int"),
            "{}",
            out.rnx
        );
        assert_eq!(out.emitted, 123);
    }

    #[test]
    fn determinism_same_bytes_twice() {
        let src = "int zeta(int a);\nint alpha(int b);\n#define Z 1\n#define A 2\n";
        let first = gen_src(src).unwrap();
        let second = gen_src(src).unwrap();
        let norm = |s: &str| {
            s.lines()
                .filter(|l| !l.contains("upstream="))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(norm(&first.rnx), norm(&second.rnx));
        let pos_alpha = first.rnx.find("unsafe fn alpha").unwrap();
        let pos_zeta = first.rnx.find("unsafe fn zeta").unwrap();
        assert!(pos_alpha < pos_zeta, "{}", first.rnx);
    }

    #[test]
    fn profile_reports_classifier_refusals_as_advisory() {
        let out = gen_src(
            "typedef void *Handle;\nint cb(int (*f)(int));\nvoid *alloc(int n);\nint flex(const char *fmt, ...);\ntypedef struct sqlite3 sqlite3;\nint open(const char *name, sqlite3 **db);\nint add(int a, int b);\n",
        )
        .unwrap();
        assert!(out.skipped.iter().any(|(n, r)| n == "cb" && r == "callback"));
        assert!(out.skipped.iter().any(|(n, r)| n == "alloc" && r == "voidptr"));
        assert!(out.skipped.iter().any(|(n, r)| n == "flex" && r == "variadic"));
        assert!(out.oci_json.contains("\"profile\""), "{}", out.oci_json);
        assert!(out.oci_json.contains("\"reason\": \"callback\""), "{}", out.oci_json);
    }

    #[test]
    fn case_mode_parses_known_words_only() {
        assert_eq!(CaseMode::parse("keep").unwrap(), CaseMode::Keep);
        assert_eq!(CaseMode::parse("camel").unwrap(), CaseMode::Camel);
        assert_eq!(CaseMode::parse("pascal").unwrap(), CaseMode::Pascal);
        assert!(CaseMode::parse("snake").is_err());
    }

    #[test]
    fn parse_rename_accepts_old_equals_new_only() {
        assert_eq!(
            parse_rename("sqlite3_open=openDb").unwrap(),
            ("sqlite3_open".to_string(), "openDb".to_string())
        );
        assert!(parse_rename("no-equals").is_err());
        assert!(parse_rename("=new").is_err());
        assert!(parse_rename("old=").is_err());
        assert!(parse_rename("old=9bad").is_err());
    }

    #[test]
    fn case_conversion_shapes() {
        assert_eq!(convert_case(CaseMode::Camel, "sqlite3_open"), "sqlite3Open");
        assert_eq!(convert_case(CaseMode::Camel, "prepare_v2"), "prepareV2");
        assert_eq!(convert_case(CaseMode::Camel, "fooBar"), "fooBar");
        assert_eq!(convert_case(CaseMode::Camel, "done"), "done");
        assert_eq!(convert_case(CaseMode::Pascal, "sqlite3_open"), "Sqlite3Open");
        assert_eq!(convert_case(CaseMode::Keep, "sqlite3_open"), "sqlite3_open");
    }

    #[test]
    fn camel_case_renames_wrappers_but_keeps_c_symbols() {
        let out = gen_src_case(
            "int sqlite3_open(const char *path, int flags);\nvoid sqlite3_close(int db);\n",
            CaseMode::Camel,
            &[],
        )
        .unwrap();
        assert!(out.rnx.contains("unsafe fn sqlite3Open("), "{}", out.rnx);
        assert!(out.rnx.contains("unsafe fn sqlite3Close("), "{}", out.rnx);
        assert!(
            out.rnx.contains("fn sqlite3_open(path: Pointer<Byte>, flags: Int): Int as __ffi_sqlite3_open"),
            "{}",
            out.rnx
        );
        assert!(out.rnx.contains("return __ffi_sqlite3_open(path, flags);"), "{}", out.rnx);
        assert!(out.rnx.contains("    __ffi_sqlite3_close(db);"), "{}", out.rnx);
        assert!(out.rnx.contains("    sqlite3Close,\n    sqlite3Open"), "{}", out.rnx);
        assert!(!out.rnx.contains("unsafe fn sqlite3_open"), "{}", out.rnx);
    }

    #[test]
    fn explicit_rename_overrides_case_and_validates() {
        let out = gen_src_case(
            "int sqlite3_open(const char *path);\n",
            CaseMode::Camel,
            &[("sqlite3_open", "openDb")],
        )
        .unwrap();
        assert!(out.rnx.contains("unsafe fn openDb("), "{}", out.rnx);
        assert!(
            out.rnx.contains("fn sqlite3_open(path: Pointer<Byte>): Int as __ffi_sqlite3_open"),
            "{}",
            out.rnx
        );
        assert!(out.rnx.contains("return __ffi_sqlite3_open(path);"), "{}", out.rnx);
        let err = gen_src_case("int a(int x);\n", CaseMode::Keep, &[("missing", "other")])
            .unwrap_err();
        assert!(err.contains("unknown rename source `missing`"), "{err}");
    }

    #[test]
    fn rename_collisions_disambiguate_with_digit_suffixes() {
        let out = gen_src_case(
            "int foo_bar(int x);\nint fooBar(int x);\n",
            CaseMode::Camel,
            &[],
        )
        .unwrap();
        assert!(out.rnx.contains("unsafe fn fooBar("), "{}", out.rnx);
        assert!(out.rnx.contains("unsafe fn fooBar2("), "{}", out.rnx);
        assert!(out.rnx.contains("fn foo_bar(x: Int): Int as __ffi_foo_bar"), "{}", out.rnx);
        assert!(out.rnx.contains("fn fooBar(x: Int): Int as __ffi_fooBar"), "{}", out.rnx);
    }

    #[test]
    fn params_camelcase_and_dedupe_per_function() {
        let out = gen_src_case(
            "int add(int foo_bar, int n);\nint dup(int foo_bar, int fooBar);\n",
            CaseMode::Camel,
            &[],
        )
        .unwrap();
        assert!(out.rnx.contains("fn add(fooBar: Int, n: Int)"), "{}", out.rnx);
        assert!(out.rnx.contains("fn dup(fooBar: Int, fooBar2: Int)"), "{}", out.rnx);
    }

    #[test]
    fn type_param_stays_compiling_identifier() {
        let out = gen_src_case("int f(int type);\n", CaseMode::Camel, &[]).unwrap();
        assert!(out.rnx.contains("fn f(type: Int): Int as __ffi_f"), "{}", out.rnx);
        assert!(out.rnx.contains("unsafe fn f(type: Int): Int"), "{}", out.rnx);
    }

    #[test]
    fn keep_mode_stays_verbatim() {
        let out = gen_src_case(
            "int sqlite3_open(const char *db_path, int flags);\n",
            CaseMode::Keep,
            &[],
        )
        .unwrap();
        assert!(
            out.rnx.contains("unsafe fn sqlite3_open(db_path: Pointer<Byte>, flags: Int)"),
            "{}",
            out.rnx
        );
    }
}
