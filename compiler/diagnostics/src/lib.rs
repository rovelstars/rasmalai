use std::fmt;

pub mod backtrace;
pub mod theme;
pub mod tree_hook;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: u32, end: u32) -> Option<Span> {
        if start <= end {
            Some(Span { start, end })
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Code {
    E005,
    E105,
    E107,
    E108,
    E109,
    E110,
    E111,
    E112,
    E113,
    E114,
    E115,
    E116,
    E117,
    E118,
    E119,
    E120,
    E121,
    E122,
    E123,
    E124,
    E125,
    E201,
    E202,
    E203,
    E204,
    E205,
    E206,
    E302,
    E303,
    E304,
    E305,
    E306,
    E402,
    E501,
    W104,
    W108,
    W109,
    W110,
    W201,
    W202,
    W204,
    W205,
    W206,
    W207,
    W208,
    P101,
    P102,
    P201,
    P202,
    P203,
    S101,
    S102,
    S201,
    S301,
    S401,
    S501,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::E005 => "E005",
            Code::E105 => "E105",
            Code::E107 => "E107",
            Code::E108 => "E108",
            Code::E109 => "E109",
            Code::E110 => "E110",
            Code::E111 => "E111",
            Code::E112 => "E112",
            Code::E113 => "E113",
            Code::E114 => "E114",
            Code::E115 => "E115",
            Code::E116 => "E116",
            Code::E117 => "E117",
            Code::E118 => "E118",
            Code::E119 => "E119",
            Code::E120 => "E120",
            Code::E121 => "E121",
            Code::E122 => "E122",
            Code::E123 => "E123",
            Code::E124 => "E124",
            Code::E125 => "E125",
            Code::E201 => "E201",
            Code::E202 => "E202",
            Code::E203 => "E203",
            Code::E204 => "E204",
            Code::E205 => "E205",
            Code::E206 => "E206",
            Code::E302 => "E302",
            Code::E303 => "E303",
            Code::E304 => "E304",
            Code::E305 => "E305",
            Code::E306 => "E306",
            Code::E402 => "E402",
            Code::E501 => "E501",
            Code::S101 => "S101",
            Code::S102 => "S102",
            Code::S201 => "S201",
            Code::S301 => "S301",
            Code::S401 => "S401",
            Code::S501 => "S501",
            Code::W104 => "W104",
            Code::W108 => "W108",
            Code::W109 => "W109",
            Code::W110 => "W110",
            Code::W201 => "W201",
            Code::W202 => "W202",
            Code::W204 => "W204",
            Code::W205 => "W205",
            Code::W206 => "W206",
            Code::W207 => "W207",
            Code::W208 => "W208",
            Code::P101 => "P101",
            Code::P102 => "P102",
            Code::P201 => "P201",
            Code::P202 => "P202",
            Code::P203 => "P203",
        }
    }

    pub fn is_warning(self) -> bool {
        matches!(self, Code::W104 | Code::W108 | Code::W109 | Code::W110 | Code::W201 | Code::W202 | Code::W204 | Code::W205 | Code::W206 | Code::W207 | Code::W208 | Code::P201 | Code::P202 | Code::P203)
    }

    pub fn is_perf_note(self) -> bool {
        matches!(self, Code::P101 | Code::P102)
    }

    pub fn is_perf_lint(self) -> bool {
        self.is_perf_note() || matches!(self, Code::P201 | Code::P202 | Code::P203)
    }

    pub fn title(self) -> &'static str {
        match self {
            Code::E005 => "removed double-colon syntax",
            Code::E105 => "invalid lambda syntax",
            Code::E107 => "circular module dependency",
            Code::E108 => "general compile error",
            Code::E109 => "await outside async function",
            Code::E110 => "C-style for loop is not supported",
            Code::E111 => "direct poll() invocation",
            Code::E112 => "top-level imperative statement in imported module",
            Code::E113 => "registry unreachable while offline",
            Code::E114 => "engine range mismatch",
            Code::E115 => "floating range with no locked version",
            Code::E116 => "chunk manifest over the entry limit",
            Code::E117 => "comptime fuel exhausted",
            Code::E118 => "comptime call depth exceeded",
            Code::E119 => "macro output node cap exceeded",
            Code::E120 => "macro fixed-point iteration cap exceeded",
            Code::E121 => "macro hygiene collision",
            Code::E122 => "comptime sandbox or file-input violation",
            Code::E123 => "static assertion failed",
            Code::E124 => "target pack unavailable or corrupt",
            Code::E125 => "invalid regex",
            Code::E201 => "call to unsafe function outside unsafe block",
            Code::E202 => "raw pointer use outside unsafe block",
            Code::E203 => "private member accessed outside its class",
            Code::E204 => "class invoked without `new`",
            Code::E205 => "assignment type mismatch",
            Code::E206 => "variable declaration must be initialized with an expression",
            Code::E302 => "intra-procedural ARC cycle",
            Code::E303 => "undefined variable",
            Code::E304 => "return type mismatch",
            Code::E305 => "implicit Float/FastFloat mix",
            Code::E306 => "unsigned integer type or range error",
            Code::E402 => "schema mismatch in typed file import",
            Code::E501 => "missing publisher token",
            Code::S101 => "capability mismatch",
            Code::S102 => "permission ceiling exceeded",
            Code::S201 => "untrusted path mutation",
            Code::S301 => "protected path violation",
            Code::S401 => "unapproved child process execution",
            Code::S501 => "capability analysis timeout",
            Code::W104 => "self-capturing closure",
            Code::W108 => "mutual strong fields",
            Code::W109 => "allowed cycle never cleared",
            Code::W110 => "Rust item cannot be wrapped",
            Code::W201 => "unrecognized manifest section or field",
            Code::W202 => "unneeded unsafe block",
            Code::W204 => "deprecated `pub` visibility",
            Code::W205 => "legacy entries.lib C surface",
            Code::W206 => "implicit C surface fallback",
            Code::W207 => "deprecated API use",
            Code::W208 => "unused must-use result",
            Code::P101 => "compiler-restructured reduction nest",
            Code::P102 => "compiler-versioned bounds checks",
            Code::P201 => "missed reduction restructure",
            Code::P202 => "linear search inside a loop",
            Code::P203 => "quadratic accumulator rebuild in loop",
        }
    }

    pub fn from_str(s: &str) -> Option<Code> {
        Some(match s {
            "E005" => Code::E005,
            "E105" => Code::E105,
            "E107" => Code::E107,
            "E108" => Code::E108,
            "E109" => Code::E109,
            "E110" => Code::E110,
            "E111" => Code::E111,
            "E112" => Code::E112,
            "E113" => Code::E113,
            "E114" => Code::E114,
            "E115" => Code::E115,
            "E116" => Code::E116,
            "E117" => Code::E117,
            "E118" => Code::E118,
            "E119" => Code::E119,
            "E120" => Code::E120,
            "E121" => Code::E121,
            "E122" => Code::E122,
            "E123" => Code::E123,
            "E124" => Code::E124,
            "E125" => Code::E125,
            "E201" => Code::E201,
            "E202" => Code::E202,
            "E203" => Code::E203,
            "E204" => Code::E204,
            "E205" => Code::E205,
            "E206" => Code::E206,
            "E302" => Code::E302,
            "E303" => Code::E303,
            "E304" => Code::E304,
            "E305" => Code::E305,
            "E306" => Code::E306,
            "E402" => Code::E402,
            "E501" => Code::E501,
            "S101" => Code::S101,
            "S102" => Code::S102,
            "S201" => Code::S201,
            "S301" => Code::S301,
            "S401" => Code::S401,
            "S501" => Code::S501,
            "W104" => Code::W104,
            "W108" => Code::W108,
            "W109" => Code::W109,
            "W110" => Code::W110,
            "W201" => Code::W201,
            "W202" => Code::W202,
            "W204" => Code::W204,
            "W205" => Code::W205,
            "W206" => Code::W206,
            "W207" => Code::W207,
            "W208" => Code::W208,
            "P101" => Code::P101,
            "P102" => Code::P102,
            "P201" => Code::P201,
            "P202" => Code::P202,
            "P203" => Code::P203,
            _ => return None,
        })
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub const ALL: &[Code] = &[
    Code::E005,
    Code::E105,
    Code::E107,
    Code::E108,
    Code::E109,
    Code::E110,
    Code::E111,
    Code::E112,
    Code::E113,
    Code::E114,
    Code::E115,
    Code::E116,
    Code::E117,
    Code::E118,
    Code::E119,
    Code::E120,
    Code::E121,
    Code::E122,
    Code::E123,
    Code::E124,
    Code::E125,
    Code::E201,
    Code::E202,
    Code::E203,
    Code::E204,
    Code::E205,
    Code::E206,
    Code::E302,
    Code::E303,
    Code::E304,
    Code::E305,
    Code::E306,
    Code::E402,
    Code::E501,
    Code::S101,
    Code::S102,
    Code::S201,
    Code::S301,
    Code::S401,
    Code::S501,
    Code::W104,
    Code::W108,
    Code::W109,
    Code::W110,
    Code::W201,
    Code::W202,
    Code::W204,
    Code::W205,
    Code::W206,
    Code::W207,
    Code::W208,
    Code::P101,
    Code::P102,
    Code::P201,
    Code::P202,
    Code::P203,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: Code,
    pub message: String,
    pub span: Option<Span>,
    pub hint: Option<String>,
    pub file: Option<std::path::PathBuf>,
}

impl Diagnostic {
    pub fn new(code: Code, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            message: message.into(),
            span: None,
            hint: None,
            file: None,
        }
    }

    pub fn with_span(mut self, span: Span) -> Diagnostic {
        self.span = Some(span);
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Diagnostic {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_file(mut self, file: std::path::PathBuf) -> Diagnostic {
        self.file = Some(file);
        self
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = if self.code.is_perf_note() {
            "note"
        } else if self.code.is_warning() {
            "warning"
        } else {
            "error"
        };
        write!(f, "{}[{}]: {}", kind, self.code, self.message)?;
        if let Some(span) = self.span {
            write!(f, " ({}..{})", span.start, span.end)?;
        }
        if let Some(hint) = &self.hint {
            write!(f, " hint: {}", hint)?;
        }
        Ok(())
    }
}

pub struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(src: &str) -> LineIndex {
        let mut starts = vec![0usize];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        LineIndex { starts }
    }

    pub fn line_col(&self, src: &str, offset: u32) -> (usize, usize) {
        let mut off = (offset as usize).min(src.len());
        while off > 0 && !src.is_char_boundary(off) {
            off -= 1;
        }
        let line = self.starts.partition_point(|&s| s <= off);
        let line = line.max(1);
        let start = self.starts[line - 1];
        (line, off - start + 1)
    }

    pub fn line_at<'a>(&self, src: &'a str, line: usize) -> Option<&'a str> {
        if line == 0 {
            return None;
        }
        let start = *self.starts.get(line - 1)?;
        if start >= src.len() {
            return None;
        }
        let end = self.starts.get(line).map(|s| s - 1).unwrap_or(src.len());
        let text = &src[start..end];
        Some(text.strip_suffix('\r').unwrap_or(text))
    }
}

pub fn line_col(src: &str, offset: u32) -> (usize, usize) {
    LineIndex::new(src).line_col(src, offset)
}

pub type DeclFiles = std::collections::BTreeMap<(u32, u32), std::path::PathBuf>;

pub fn decl_file(files: &DeclFiles, span: Span) -> Option<std::path::PathBuf> {
    files.get(&(span.start, span.end)).cloned()
}

pub fn tag_new(diags: &mut Vec<Diagnostic>, from: usize, file: Option<std::path::PathBuf>) {
    if let Some(f) = file {
        for d in &mut diags[from..] {
            if d.file.is_none() {
                d.file = Some(f.clone());
            }
        }
    }
}

pub fn escape_json_into(out: &mut impl fmt::Write, text: &str) {
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let escaped = matches!(c, '"' | '\\' | '\n' | '\r' | '\t') || (c as u32) < 0x20;
        if !escaped {
            continue;
        }
        if start < i {
            let _ = out.write_str(&text[start..i]);
        }
        match c {
            '"' => {
                let _ = out.write_str("\\\"");
            }
            '\\' => {
                let _ = out.write_str("\\\\");
            }
            '\n' => {
                let _ = out.write_str("\\n");
            }
            '\r' => {
                let _ = out.write_str("\\r");
            }
            '\t' => {
                let _ = out.write_str("\\t");
            }
            _ => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
        }
        start = i + c.len_utf8();
    }
    if start < text.len() {
        let _ = out.write_str(&text[start..]);
    }
}

pub fn escape_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    escape_json_into(&mut out, text);
    out
}

pub struct JsonDiagnostic {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub code: String,
    pub severity: String,
    pub message: String,
}

impl JsonDiagnostic {
    pub fn to_json(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(
            self.file.len() + self.code.len() + self.severity.len() + self.message.len() + 96,
        );
        out.push_str("{\"file\":\"");
        escape_json_into(&mut out, &self.file);
        let _ = write!(out, "\",\"line\":{},\"col\":{},\"code\":\"", self.line, self.col);
        escape_json_into(&mut out, &self.code);
        out.push_str("\",\"severity\":\"");
        escape_json_into(&mut out, &self.severity);
        out.push_str("\",\"message\":\"");
        escape_json_into(&mut out, &self.message);
        out.push_str("\"}");
        out
    }
}

pub fn diagnostics_to_json(items: &[JsonDiagnostic]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&item.to_json());
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::{escape_json, escape_json_into, line_col, JsonDiagnostic};

    #[test]
    fn line_col_clamps_to_a_char_boundary() {
        let src = "a\u{d7}b";
        let (line, col) = line_col(src, 2);
        assert_eq!(line, 1);
        assert_eq!(col, 2);
    }

    #[test]
    fn escape_json_into_matches_escape_json() {
        let corpus = [
            "",
            "plain text",
            "\"",
            "\\",
            "\"\\",
            "\n\r\t\u{8}\u{c}",
            "\u{0}\u{1}\u{1f}\u{7f}",
            "\"\\\n\r\t\u{0}\u{1f}",
            "h\u{e9}llo \u{d7} \u{1f980} \u{10ffff}",
            "a\"b\\c\nd\u{2}e",
        ];
        for text in corpus {
            let mut out = String::from("[");
            escape_json_into(&mut out, text);
            out.push(']');
            assert_eq!(out, format!("[{}]", escape_json(text)), "{text:?}");
        }
        assert_eq!(escape_json("\u{8}\u{c}\u{7f}"), "\\u0008\\u000c\u{7f}");
    }

    #[test]
    fn line_col_counts_lines_after_newlines() {
        let src = "one\ntwo";
        let (line, col) = line_col(src, 6);
        assert_eq!(line, 2);
        assert_eq!(col, 3);
    }

    #[test]
    fn to_json_escapes_hostile_fields() {
        let diag = JsonDiagnostic {
            file: "a\"b\\c\nd.rnx".to_string(),
            line: 12,
            col: 3,
            code: "E\"\\1".to_string(),
            severity: "wa\r\t\u{2}rn".to_string(),
            message: "msg \"quoted\" \\path\nline2\u{1f}".to_string(),
        };
        assert_eq!(
            diag.to_json(),
            r#"{"file":"a\"b\\c\nd.rnx","line":12,"col":3,"code":"E\"\\1","severity":"wa\r\t\u0002rn","message":"msg \"quoted\" \\path\nline2\u001f"}"#
        );
    }
}
