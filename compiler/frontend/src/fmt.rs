#[derive(Clone, Copy, PartialEq, Eq)]
enum Fk {
    Word,
    Num,
    Str,
    Regex,
    Markup,
    Line,
    Block,
    Newline,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBrack,
    RBrack,
    Comma,
    Semi,
    Colon,
    ColonColon,
    Dot,
    DotDot,
    Op,
    Question,
    QuestionQuestion,
    QuestionDot,
    Hash,
    FatArrow,
    Arrow,
}

struct Ft {
    kind: Fk,
    text: String,
    n: usize,
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn fmt_regex_operand_expected(toks: &[Ft]) -> bool {
    let Some(prev) = toks.iter().rev().find(|t| !is_trivia(t.kind)) else {
        return true;
    };
    match prev.kind {
        Fk::Word => {
            matches!(
                prev.text.as_str(),
                "return" | "if" | "while" | "for" | "in" | "throw" | "case" | "await"
                    | "let" | "const" | "else" | "do" | "guard" | "switch" | "new"
            )
        }
        Fk::Num | Fk::Str | Fk::Regex | Fk::Markup | Fk::RParen | Fk::RBrack | Fk::RBrace
        | Fk::Dot | Fk::QuestionDot => false,
        _ => true,
    }
}

fn fmt_skip_string(bytes: &[u8], mut i: usize) -> usize {
    i += 1;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                depth += 1;
                i += 2;
            }
            b'{' if depth > 0 => {
                depth += 1;
                i += 1;
            }
            b'}' if depth > 0 => {
                depth -= 1;
                i += 1;
            }
            b'"' if depth == 0 => return i + 1,
            _ => i += 1,
        }
    }
    i
}

fn fmt_skip_braces(bytes: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => i = fmt_skip_string(bytes, i),
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    i
}

fn scan_markup(src: &str, start: usize) -> Result<usize, String> {
    let bytes = src.as_bytes();
    let mut i = start;
    let mut stack: Vec<()> = Vec::new();
    loop {
        if i >= bytes.len() {
            return Err(format!("unterminated markup element at byte {start}"));
        }
        match bytes[i] {
            b'"' => {
                i = fmt_skip_string(bytes, i);
            }
            b'{' => {
                i = fmt_skip_braces(bytes, i);
            }
            b'<' => {
                let next = bytes.get(i + 1).copied();
                let is_close = next == Some(b'/');
                let tag_like = is_close
                    || next == Some(b'>')
                    || next.is_some_and(|n| matches!(n, b'A'..=b'Z' | b'a'..=b'z' | b'_'));
                if !tag_like {
                    i += 1;
                    continue;
                }
                let mut generic = 0usize;
                let mut j = i + 1;
                let mut self_closing = false;
                loop {
                    if j >= bytes.len() {
                        return Err(format!("unterminated markup element at byte {start}"));
                    }
                    match bytes[j] {
                        b'"' => j = fmt_skip_string(bytes, j),
                        b'{' => j = fmt_skip_braces(bytes, j),
                        b'<' => {
                            generic += 1;
                            j += 1;
                        }
                        b'>' => {
                            if generic > 0 {
                                generic -= 1;
                                j += 1;
                            } else {
                                self_closing = bytes[j - 1] == b'/';
                                j += 1;
                                break;
                            }
                        }
                        _ => j += 1,
                    }
                }
                i = j;
                if is_close {
                    stack.pop();
                    if stack.is_empty() {
                        return Ok(i);
                    }
                } else if !self_closing {
                    stack.push(());
                } else if stack.is_empty() {
                    return Ok(i);
                }
            }
            _ => {
                i += src[i..].chars().next().map_or(1, |ch| ch.len_utf8());
            }
        }
    }
}

fn tokenize(src: &str) -> Result<Vec<Ft>, String> {
    let bytes = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0usize;
    let slice = |s: usize, e: usize| src[s..e].to_string();
    while i < bytes.len() {
        let c = bytes[i];
        let operand_expected = fmt_regex_operand_expected(&toks);
        let markup_ahead = operand_expected
            && (bytes.get(i + 1) == Some(&b'>')
                || bytes
                    .get(i + 1)
                    .is_some_and(|n| matches!(n, b'A'..=b'Z' | b'a'..=b'z' | b'_')));
        let mut push = |kind: Fk, text: String, n: usize| {
            toks.push(Ft { kind, text, n });
        };
        match c {
            b' ' | b'\t' | b'\r' => {
                i += 1;
            }
            b'\n' => {
                let mut n = 0usize;
                while i < bytes.len() && (bytes[i] == b'\n' || bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b'\r') {
                    if bytes[i] == b'\n' {
                        n += 1;
                    }
                    i += 1;
                }
                push(Fk::Newline, String::new(), n);
            }
            b'/' if operand_expected
                && !matches!(bytes.get(i + 1), Some(&b'/') | Some(&b'*') | Some(&b'=')) =>
            {
                let s = i;
                let mut j = i + 1;
                let mut in_class = false;
                let mut class_first = 0usize;
                let mut closed = false;
                while j < bytes.len() {
                    let b = bytes[j];
                    if b == b'\n' || b == b'\r' {
                        return Err(format!("unterminated regex literal at byte {s}"));
                    }
                    if b == b'\\' {
                        if j + 1 >= bytes.len() || bytes[j + 1] == b'\n' {
                            return Err(format!("unterminated regex literal at byte {s}"));
                        }
                        j += 2;
                        continue;
                    }
                    if b == b'/' && !in_class {
                        closed = true;
                        j += 1;
                        break;
                    }
                    if b == b'[' && !in_class {
                        in_class = true;
                        class_first = j + 1;
                        if bytes.get(class_first) == Some(&b'^') {
                            class_first += 1;
                        }
                    } else if b == b']' && in_class && j > class_first {
                        in_class = false;
                    }
                    j += 1;
                }
                if !closed {
                    return Err(format!("unterminated regex literal at byte {s}"));
                }
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                push(Fk::Regex, slice(s, j), 0);
                i = j;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let s = i;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                push(Fk::Line, slice(s, i), 0);
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let s = i;
                // Match the lexer: `/** ... */` (but not `/**/`) is a doc
                // comment that ends at the first `*/`, so a `/*` sequence
                // inside doc prose (e.g. a `src/*.rnx` glob) must not nest.
                let doc = bytes.get(i + 2) == Some(&b'*') && bytes.get(i + 3) != Some(&b'/');
                i += 2;
                if doc {
                    while i + 1 < bytes.len()
                        && !(bytes[i] == b'*' && bytes[i + 1] == b'/')
                    {
                        i += 1;
                    }
                    if i + 1 >= bytes.len() {
                        return Err(format!("unterminated block comment at byte {s}"));
                    }
                    i += 2;
                    push(Fk::Block, slice(s, i), 0);
                    continue;
                }
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth > 0 {
                    return Err(format!("unterminated block comment at byte {s}"));
                }
                push(Fk::Block, slice(s, i), 0);
            }
            b'"' => {
                let s = i;
                i += 1;
                let mut depth = 0usize;
                while i < bytes.len() {
                    let d = bytes[i];
                    if d == b'\\' {
                        i += 2;
                    } else if d == b'$' && bytes.get(i + 1) == Some(&b'{') {
                        depth += 1;
                        i += 2;
                    } else if d == b'{' && depth > 0 {
                        depth += 1;
                        i += 1;
                    } else if d == b'}' && depth > 0 {
                        depth -= 1;
                        i += 1;
                    } else if d == b'"' && depth == 0 {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                if !src[s..i.min(src.len())].ends_with('"') {
                    return Err(format!("unterminated string at byte {s}"));
                }
                push(Fk::Str, slice(s, i), 0);
            }
            b'0'..=b'9' => {
                let s = i;
                if c == b'0' && matches!(bytes.get(i + 1), Some(b'x') | Some(b'X')) {
                    i += 2;
                    while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                        i += 1;
                    }
                } else if c == b'0' && matches!(bytes.get(i + 1), Some(b'b') | Some(b'B')) {
                    i += 2;
                    while i < bytes.len()
                        && (bytes[i] == b'0' || bytes[i] == b'1' || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                } else {
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                    if bytes.get(i) == Some(&b'.')
                        && bytes.get(i + 1) != Some(&b'.')
                        && matches!(bytes.get(i + 1), Some(b'0'..=b'9'))
                    {
                        i += 1;
                        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                            i += 1;
                        }
                    }
                    if matches!(bytes.get(i), Some(b'e') | Some(b'E')) {
                        let mut k = i + 1;
                        if matches!(bytes.get(k), Some(b'+') | Some(b'-')) {
                            k += 1;
                        }
                        let d = k;
                        while k < bytes.len()
                            && (bytes[k].is_ascii_digit() || bytes[k] == b'_')
                        {
                            k += 1;
                        }
                        if k > d {
                            i = k;
                        }
                    }
                }
                push(Fk::Num, slice(s, i), 0);
            }
            _ if is_word_start(c) => {
                let s = i;
                while i < bytes.len() && is_word_char(bytes[i]) {
                    i += 1;
                }
                push(Fk::Word, slice(s, i), 0);
            }
            b'{' => {
                push(Fk::LBrace, slice(i, i + 1), 0);
                i += 1;
            }
            b'}' => {
                push(Fk::RBrace, slice(i, i + 1), 0);
                i += 1;
            }
            b'(' => {
                push(Fk::LParen, slice(i, i + 1), 0);
                i += 1;
            }
            b')' => {
                push(Fk::RParen, slice(i, i + 1), 0);
                i += 1;
            }
            b'[' => {
                push(Fk::LBrack, slice(i, i + 1), 0);
                i += 1;
            }
            b']' => {
                push(Fk::RBrack, slice(i, i + 1), 0);
                i += 1;
            }
            b',' => {
                push(Fk::Comma, slice(i, i + 1), 0);
                i += 1;
            }
            b';' => {
                push(Fk::Semi, slice(i, i + 1), 0);
                i += 1;
            }
            b'?' if bytes.get(i + 1) == Some(&b'?') => {
                push(Fk::QuestionQuestion, slice(i, i + 2), 0);
                i += 2;
            }
            b'?' if bytes.get(i + 1) == Some(&b'.') => {
                push(Fk::QuestionDot, slice(i, i + 2), 0);
                i += 2;
            }
            b'?' => {
                push(Fk::Question, slice(i, i + 1), 0);
                i += 1;
            }
            b'#' => {
                push(Fk::Hash, slice(i, i + 1), 0);
                i += 1;
            }
            b':' if bytes.get(i + 1) == Some(&b':') => {
                push(Fk::ColonColon, slice(i, i + 2), 0);
                i += 2;
            }
            b':' => {
                push(Fk::Colon, slice(i, i + 1), 0);
                i += 1;
            }
            b'.' if bytes.get(i + 1) == Some(&b'.') => {
                if bytes.get(i + 2) == Some(&b'=') {
                    push(Fk::DotDot, slice(i, i + 3), 0);
                    i += 3;
                } else {
                    push(Fk::DotDot, slice(i, i + 2), 0);
                    i += 2;
                }
            }
            b'.' => {
                push(Fk::Dot, slice(i, i + 1), 0);
                i += 1;
            }
            b'=' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'=' if bytes.get(i + 1) == Some(&b'>') => {
                push(Fk::FatArrow, slice(i, i + 2), 0);
                i += 2;
            }
            b'=' => {
                push(Fk::Op, slice(i, i + 1), 0);
                i += 1;
            }
            b'!' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'<' if markup_ahead => {
                let s = i;
                let e = scan_markup(src, s)?;
                push(Fk::Markup, slice(s, e), 0);
                i = e;
            }
            b'<' if bytes.get(i + 1) == Some(&b'<') => {
                if bytes.get(i + 2) == Some(&b'=') {
                    push(Fk::Op, slice(i, i + 3), 0);
                    i += 3;
                } else {
                    push(Fk::Op, slice(i, i + 2), 0);
                    i += 2;
                }
            }
            b'>' if bytes.get(i + 1) == Some(&b'>') => {
                if bytes.get(i + 2) == Some(&b'>') {
                    if bytes.get(i + 3) == Some(&b'=') {
                        push(Fk::Op, slice(i, i + 4), 0);
                        i += 4;
                    } else {
                        push(Fk::Op, slice(i, i + 3), 0);
                        i += 3;
                    }
                } else if bytes.get(i + 2) == Some(&b'=') {
                    push(Fk::Op, slice(i, i + 3), 0);
                    i += 3;
                } else {
                    push(Fk::Op, slice(i, i + 2), 0);
                    i += 2;
                }
            }
            b'<' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'>' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'+' if bytes.get(i + 1) == Some(&b'+') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'+' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'-' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'-' if bytes.get(i + 1) == Some(&b'>') => {
                push(Fk::Arrow, slice(i, i + 2), 0);
                i += 2;
            }
            b'*' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'/' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'%' if bytes.get(i + 1) == Some(&b'=') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'&' if bytes.get(i + 1) == Some(&b'&') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'|' if bytes.get(i + 1) == Some(&b'|') => {
                push(Fk::Op, slice(i, i + 2), 0);
                i += 2;
            }
            b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'!' | b'&' | b'|' | b'^' | b'~' => {
                push(Fk::Op, slice(i, i + 1), 0);
                i += 1;
            }
            _ => {
                return Err(format!("unexpected character `{}` at byte {i}", c as char));
            }
        }
    }
    Ok(toks)
}

fn prev_sig_idx(toks: &[Ft], i: usize) -> Option<usize> {
    let mut j = i;
    while j > 0 {
        j -= 1;
        if !is_trivia(toks[j].kind) {
            return Some(j);
        }
    }
    None
}

fn is_control_keyword(w: &str) -> bool {
    matches!(
        w,
        "if" | "while" | "switch" | "for" | "in" | "return" | "catch" | "throw"
    )
}

fn brace_group_has_top_comma(toks: &[Ft], i: usize) -> bool {
    let mut bdepth = 1usize;
    let mut pdepth = 0usize;
    let mut j = i + 1;
    while j < toks.len() && bdepth > 0 {
        match toks[j].kind {
            Fk::LBrace => bdepth += 1,
            Fk::RBrace => bdepth -= 1,
            Fk::LParen | Fk::LBrack => pdepth += 1,
            Fk::RParen | Fk::RBrack if pdepth > 0 => pdepth -= 1,
            Fk::Comma if bdepth == 1 && pdepth == 0 => return true,
            _ => {}
        }
        j += 1;
    }
    false
}

fn generic_depths(toks: &[Ft], generic: &[bool]) -> Vec<usize> {
    let mut depths = vec![0usize; toks.len()];
    let mut d = 0usize;
    for (i, tok) in toks.iter().enumerate() {
        depths[i] = d;
        if generic[i] && tok.kind == Fk::Op {
            match tok.text.as_str() {
                "<" => d += 1,
                ">" => d = d.saturating_sub(1),
                ">>" => d = d.saturating_sub(2),
                ">>>" => d = d.saturating_sub(3),
                _ => {}
            }
        }
    }
    depths
}

fn brace_group_is_single_line(toks: &[Ft], i: usize) -> bool {
    let mut depth = 1usize;
    let mut j = i + 1;
    while j < toks.len() {
        match toks[j].kind {
            Fk::LBrace => depth += 1,
            Fk::RBrace => {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
            Fk::Newline => return false,
            _ => {}
        }
        j += 1;
    }
    false
}

fn match_generic_brackets(toks: &[Ft]) -> Vec<bool> {
    let mut generic = vec![false; toks.len()];
    for i in 0..toks.len() {
        if toks[i].kind != Fk::Op || toks[i].text != "<" {
            continue;
        }
        if !matches!(
            prev_sig_idx(toks, i).map(|j| toks[j].kind),
            Some(Fk::Word) | Some(Fk::RBrack) | Some(Fk::Question)
        ) {
            continue;
        }
        let mut depth = 1usize;
        let mut paren = 0usize;
        let mut j = i + 1;
        let mut close = None;
        while j < toks.len() {
            match toks[j].kind {
                Fk::Op if toks[j].text == "<" => depth += 1,
                Fk::Op if toks[j].text == ">" || toks[j].text == ">>" || toks[j].text == ">>>" => {
                    let closes = toks[j].text.len();
                    if closes >= depth {
                        close = Some(j);
                        break;
                    }
                    depth -= closes;
                }
                Fk::LParen => {
                    paren += 1;
                }
                Fk::RParen if paren > 0 => {
                    paren -= 1;
                }
                Fk::Colon | Fk::Arrow => {}
                Fk::Word | Fk::Num | Fk::Comma | Fk::Question | Fk::Dot | Fk::DotDot
                | Fk::ColonColon | Fk::LBrack | Fk::RBrack => {}
                _ => break,
            }
            j += 1;
        }
        if let Some(j) = close {
            let follow_ok = {
                let mut k = j + 1;
                while k < toks.len() && is_trivia(toks[k].kind) {
                    k += 1;
                }
                if k >= toks.len() {
                    true
                } else {
                    match toks[k].kind {
                        Fk::Semi | Fk::Comma | Fk::RParen | Fk::RBrack | Fk::RBrace
                        | Fk::LBrace | Fk::LParen | Fk::Colon | Fk::ColonColon | Fk::Dot
                        | Fk::Question | Fk::FatArrow | Fk::Arrow | Fk::Newline => true,
                        Fk::Word => matches!(toks[k].text.as_str(), "with" | "extends" | "where" | "as"),
                        Fk::Op => {
                            toks[k].text == "="
                                || toks[k].text == ">"
                                || toks[k].text == ">>"
                                || toks[k].text == ">>>"
                        }
                        _ => false,
                    }
                }
            };
            if follow_ok {
                generic[i] = true;
                generic[j] = true;
            }
        }
    }
    generic
}

fn match_parens(toks: &[Ft]) -> Vec<Option<usize>> {
    let mut m = vec![None; toks.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (idx, tok) in toks.iter().enumerate() {
        if tok.kind == Fk::LParen {
            stack.push(idx);
        } else if tok.kind == Fk::RParen && let Some(open) = stack.pop() {
            m[open] = Some(idx);
            m[idx] = Some(open);
        }
    }
    m
}

fn is_trivia(kind: Fk) -> bool {
    matches!(kind, Fk::Newline | Fk::Line | Fk::Block)
}

struct Emitter<'a> {
    toks: &'a [Ft],
    m: Vec<Option<usize>>,
    generic: Vec<bool>,
    gdepth: &'a [usize],
    out: String,
    indent: usize,
    start: bool,
    stack: Vec<(bool, usize, usize)>,
    stripped: Vec<usize>,
}

impl<'a> Emitter<'a> {
    fn prev_sig(&self, i: usize) -> Option<usize> {
        let mut j = i;
        while j > 0 {
            j -= 1;
            if !is_trivia(self.toks[j].kind) && !self.stripped.contains(&j) {
                return Some(j);
            }
        }
        None
    }

    fn next_sig(&self, i: usize) -> Option<usize> {
        let mut j = i + 1;
        while j < self.toks.len() {
            if !is_trivia(self.toks[j].kind) && !self.stripped.contains(&j) {
                return Some(j);
            }
            j += 1;
        }
        None
    }

    fn has_newline_between(&self, i: usize, j: usize) -> bool {
        (i + 1..j).any(|k| self.toks[k].kind == Fk::Newline)
    }

    fn comma_breaks(&self, i: usize) -> bool {
        if self.gdepth[i] > 0 {
            return false;
        }
        match self.stack.last() {
            Some((inline_group, _, open)) => {
                !inline_group && self.toks[*open].kind == Fk::LBrace
            }
            None => false,
        }
    }

    fn nl(&mut self) {
        while self.out.ends_with(' ') || self.out.ends_with('\t') {
            self.out.pop();
        }
        self.out.push('\n');
        self.start = true;
    }

    fn ensure_indent(&mut self) {
        if self.start {
            for _ in 0..self.indent {
                self.out.push_str("    ");
            }
            self.start = false;
        }
    }

    fn sp(&mut self) {
        if !self.start && !self.out.ends_with(' ') && !self.out.ends_with('\n') {
            self.out.push(' ');
        }
    }

    fn cont_level(&self) -> usize {
        self.stack.last().map(|(_, base, _)| base + 1).unwrap_or(self.indent)
    }

    fn br(&mut self) {
        self.nl();
        self.indent = self.cont_level();
    }

    fn closer_ahead(&self, i: usize) -> bool {
        matches!(
            self.next_sig(i).map(|j| self.toks[j].kind),
            Some(Fk::RBrace) | Some(Fk::RParen) | Some(Fk::RBrack) | None
        )
    }

    fn rbrace_breaks(&self, i: usize) -> bool {
        let mut j = i + 1;
        while j < self.toks.len() && self.stripped.contains(&j) {
            j += 1;
        }
        if j < self.toks.len() && matches!(self.toks[j].kind, Fk::Line | Fk::Block) {
            return false;
        }
        match self.next_sig(i).map(|k| (&self.toks[k].kind, self.toks[k].text.as_str())) {
            Some((Fk::Word, w)) => !matches!(
                w,
                "else" | "catch" | "finally" | "while" | "from" | "as" | "is"
            ),
            Some((Fk::Hash, _)) | Some((Fk::LBrace, _)) | Some((Fk::Num, _))
            | Some((Fk::Str, _)) | Some((Fk::Regex, _)) | Some((Fk::Markup, _)) | None => true,
            _ => false,
        }
    }

    fn import_source_breaks(&self, i: usize) -> bool {
        if self.toks[i].kind != Fk::Str || !self.stack.is_empty() {
            return false;
        }
        let prev_from = match self.prev_sig(i).map(|j| self.toks[j].text.as_str()) {
            Some("from") => true,
            Some("native") | Some("runtime") | Some("rust") => {
                matches!(self.prev_sig(i).and_then(|j| self.prev_sig(j)).map(|k| self.toks[k].text.as_str()), Some("from"))
            }
            _ => false,
        };
        if !prev_from {
            return false;
        }
        let next = match self.next_sig(i) {
            Some(j) => j,
            None => return false,
        };
        if !matches!(self.toks[next].kind, Fk::Word) {
            return false;
        }
        if !matches!(
            self.toks[next].text.as_str(),
            "import" | "export" | "fn" | "class" | "struct" | "record" | "trait"
                | "enum" | "native" | "const" | "static" | "pub" | "public"
                | "private" | "priv" | "unsafe" | "async" | "let"
        ) {
            return false;
        }
        !((i + 1)..next).any(|k| matches!(self.toks[k].kind, Fk::Line | Fk::Block))
    }

    fn is_macro_bang(&self, i: usize) -> bool {
        if self.toks[i].kind != Fk::Op || self.toks[i].text != "!" {
            return false;
        }
        let Some(prev) = self.prev_sig(i) else {
            return false;
        };
        match self.toks[prev].kind {
            Fk::Word if is_control_keyword(self.toks[prev].text.as_str()) => return false,
            Fk::Word | Fk::RParen | Fk::RBrack => {}
            _ => return false,
        }
        let Some(next) = self.next_sig(i) else {
            return false;
        };
        matches!(self.toks[next].kind, Fk::LParen | Fk::LBrack)
            && !self.has_newline_between(i, next)
    }

    fn emit_wordlike(&mut self, i: usize) {
        let text = self.toks[i].text.clone();
        if !self.start {
            let after_block = i > 0 && self.toks[i - 1].kind == Fk::Block;
            match self.prev_sig(i).map(|j| self.toks[j].kind) {
                Some(Fk::Word) | Some(Fk::Num) | Some(Fk::Str) | Some(Fk::Regex) | Some(Fk::Markup)
                | Some(Fk::RParen) | Some(Fk::RBrack) | Some(Fk::RBrace) | Some(Fk::Block) => {
                    self.sp()
                }
                _ => {
                    if after_block {
                        self.sp();
                    } else if let Some(j) = self.prev_sig(i)
                        && self.toks[j].kind == Fk::Op
                        && (self.toks[j].text == ">"
                            || self.toks[j].text == ">>"
                            || self.toks[j].text == ">>>")
                        && self.generic[j]
                    {
                        self.sp();
                    }
                }
            }
        }
        self.ensure_indent();
        self.out.push_str(&text);
    }

    fn run(&mut self) {
        let mut i = 0usize;
        while i < self.toks.len() {
            if self.stripped.contains(&i) {
                i += 1;
                continue;
            }
            let kind = self.toks[i].kind;
            let text = self.toks[i].text.clone();
            let n = self.toks[i].n;
            match kind {
                Fk::Newline => {
                    if self
                        .stripped
                        .chunks(2)
                        .any(|w| w.len() == 2 && w[0] < i && i < w[1])
                    {
                        self.sp();
                    } else if !self.closer_ahead(i) {
                        let blank = n >= 2
                            && !self.out.is_empty()
                            && !matches!(
                                self.prev_sig(i).map(|j| self.toks[j].kind),
                                Some(Fk::LBrace) | Some(Fk::LParen) | Some(Fk::LBrack) | None
                            );
                        if !self.start {
                            self.br();
                            if blank {
                                self.nl();
                            }
                        } else if blank {
                            self.nl();
                        }
                    }
                    i += 1;
                }
                Fk::Line => {
                    if !self.start {
                        self.sp();
                    }
                    self.ensure_indent();
                    self.out.push_str(&text);
                    self.nl();
                    i += 1;
                }
                Fk::Block => {
                    if !self.start {
                        self.sp();
                    }
                    self.ensure_indent();
                    let mut lines = text.split('\n');
                    if let Some(first) = lines.next() {
                        self.out.push_str(first);
                    }
                    for line in lines {
                        self.nl();
                        if line.trim().is_empty() {
                            continue;
                        }
                        self.out.push_str(line);
                        self.start = false;
                    }
                    i += 1;
                }
                Fk::LBrace => {
                    if !self.start {
                        self.sp();
                    }
                    self.ensure_indent();
                    self.out.push('{');
                    let inline_group = matches!(self.prev_sig(i), Some(j) if self.toks[j].kind == Fk::Word && matches!(self.toks[j].text.as_str(), "import" | "export" | "default"))
                        && !brace_group_has_top_comma(&self.toks, i)
                        && brace_group_is_single_line(&self.toks, i);
                    self.stack.push((inline_group, self.indent, i));
                    if inline_group {
                        self.sp();
                    } else {
                        self.indent += 1;
                        if self.next_sig(i).map(|j| self.toks[j].kind) != Some(Fk::RBrace) {
                            self.nl();
                        }
                    }
                    i += 1;
                }
                Fk::RBrace => {
                    let (inline_group, base, _) = self.stack.pop().unwrap_or((false, 0, 0));
                    self.indent = base;
                    if self.out.ends_with('{') {
                        self.out.push('}');
                        self.start = false;
                    } else if inline_group {
                        while self.out.ends_with(' ') {
                            self.out.pop();
                        }
                        if !self.out.ends_with('{') {
                            self.sp();
                        }
                        self.out.push('}');
                        self.start = false;
                    } else {
                        if !self.start {
                            self.nl();
                        }
                        self.ensure_indent();
                        self.out.push('}');
                    }
                    if self.rbrace_breaks(i) {
                        self.br();
                    }
                    i += 1;
                }
                Fk::LParen => {
                    let strip_it = match self.prev_sig(i) {
                        Some(j) if self.toks[j].kind == Fk::Word => {
                            let w = self.toks[j].text.as_str();
                            (w == "if" || w == "while" || w == "switch")
                                && self.m[i].is_some_and(|c| {
                                    self.next_sig(c).map(|k| self.toks[k].kind) == Some(Fk::LBrace)
                                })
                        }
                        _ => false,
                    };
                    if strip_it {
                        self.stripped.push(i);
                        self.stripped.push(self.m[i].unwrap());
                        i += 1;
                    } else {
                        if let Some(j) = self.prev_sig(i) {
                            if self.toks[j].kind == Fk::Word
                                && is_control_keyword(self.toks[j].text.as_str())
                            {
                                self.sp();
                            }
                        }
                        self.ensure_indent();
                        self.out.push('(');
                        self.stack.push((false, self.indent, i));
                        i += 1;
                    }
                }
                Fk::RParen | Fk::RBrack => {
                    self.stack.pop();
                    self.ensure_indent();
                    self.out.push(if kind == Fk::RParen { ')' } else { ']' });
                    i += 1;
                }
                Fk::LBrack => {
                    if !self.start {
                        let tight = match self.prev_sig(i) {
                            Some(j) => {
                                matches!(
                                    self.toks[j].kind,
                                    Fk::LParen
                                        | Fk::LBrack
                                        | Fk::Hash
                                        | Fk::Word
                                        | Fk::Num
                                        | Fk::Str
                                        | Fk::Regex
                                        | Fk::RParen
                                        | Fk::RBrack
                                        | Fk::RBrace
                                ) || self.is_macro_bang(j)
                            }
                            None => true,
                        };
                        if !tight {
                            self.sp();
                        }
                    }
                    self.ensure_indent();
                    self.out.push('[');
                    self.stack.push((false, self.indent, i));
                    i += 1;
                }
                Fk::Comma => {
                    self.out.push(',');
                    match self.next_sig(i).map(|j| self.toks[j].kind) {
                        Some(Fk::RBrace) | Some(Fk::RParen) | Some(Fk::RBrack) | None => {}
                        _ => {
                            if self.has_newline_between(i, self.next_sig(i).unwrap())
                                || self.comma_breaks(i)
                            {
                                self.br();
                            } else {
                                self.sp();
                            }
                        }
                    }
                    i += 1;
                }
                Fk::Semi => {
                    self.out.push(';');
                    if !matches!(
                        self.next_sig(i).map(|j| self.toks[j].kind),
                        Some(Fk::RBrace) | Some(Fk::RParen) | None
                    ) {
                        self.nl();
                    }
                    i += 1;
                }
                Fk::Colon => {
                    self.out.push(':');
                    match self.next_sig(i).map(|j| self.toks[j].kind) {
                        Some(Fk::Semi)
                        | Some(Fk::Comma)
                        | Some(Fk::RParen)
                        | Some(Fk::RBrack)
                        | Some(Fk::RBrace)
                        | Some(Fk::Colon)
                        | None => {}
                        _ => self.sp(),
                    }
                    i += 1;
                }
                Fk::ColonColon | Fk::Dot | Fk::DotDot => {
                    self.ensure_indent();
                    self.out.push_str(&text);
                    i += 1;
                }
                Fk::QuestionQuestion => {
                    if !self.start {
                        self.sp();
                    }
                    self.ensure_indent();
                    self.out.push_str("??");
                    self.sp();
                    i += 1;
                }
                Fk::QuestionDot => {
                    self.ensure_indent();
                    self.out.push_str("?.");
                    i += 1;
                }
                Fk::Question => {
                    self.ensure_indent();
                    self.out.push('?');
                    match self.next_sig(i).map(|j| self.toks[j].kind) {
                        Some(Fk::Semi)
                        | Some(Fk::Comma)
                        | Some(Fk::RParen)
                        | Some(Fk::RBrack)
                        | Some(Fk::RBrace)
                        | Some(Fk::Dot)
                        | None => {}
                        _ => self.sp(),
                    }
                    i += 1;
                }
                Fk::Hash => {
                    if !self.start {
                        self.sp();
                    }
                    self.ensure_indent();
                    self.out.push('#');
                    i += 1;
                }
                Fk::FatArrow | Fk::Arrow => {
                    if !self.start {
                        self.sp();
                    }
                    self.ensure_indent();
                    self.out.push_str(&text);
                    match self.next_sig(i).map(|j| self.toks[j].kind) {
                        Some(Fk::Semi)
                        | Some(Fk::Comma)
                        | Some(Fk::RParen)
                        | Some(Fk::RBrack)
                        | Some(Fk::RBrace)
                        | None => {}
                        _ => self.sp(),
                    }
                    i += 1;
                }
                Fk::Op => {
                    if self.is_macro_bang(i) {
                        self.ensure_indent();
                        self.out.push('!');
                        i += 1;
                        continue;
                    }
                    if (text == "<" || text == ">" || text == ">>" || text == ">>>")
                        && self.generic[i]
                    {
                        self.ensure_indent();
                        self.out.push_str(&text);
                        i += 1;
                        continue;
                    }
                    if text == "++" || text == "--" {
                        let postfix = matches!(
                            self.prev_sig(i).map(|j| self.toks[j].kind),
                            Some(Fk::Word)
                                | Some(Fk::Num)
                                | Some(Fk::Str)
                                | Some(Fk::Regex)
                                | Some(Fk::RParen)
                                | Some(Fk::RBrack)
                                | Some(Fk::RBrace)
                        );
                        self.ensure_indent();
                        if !postfix && !self.start {
                            let last = self.out.chars().last();
                            if !matches!(last, Some('(') | Some('[') | Some(' ') | None) {
                                self.sp();
                            }
                        }
                        self.out.push_str(&text);
                        i += 1;
                        continue;
                    }
                    let prev_is_operand = match self.prev_sig(i) {
                        Some(j) => match self.toks[j].kind {
                            Fk::Word => !is_control_keyword(self.toks[j].text.as_str()),
                            Fk::Num | Fk::Str | Fk::Regex | Fk::Markup | Fk::RParen | Fk::RBrack | Fk::RBrace => true,
                            _ => false,
                        },
                        None => false,
                    };
                    let unary =
                        (text == "-" || text == "!" || text == "&" || text == "~")
                            && !prev_is_operand;
                    if !unary {
                        if !self.start
                            && !self.out.ends_with('(')
                            && !self.out.ends_with('[')
                        {
                            self.sp();
                        }
                        self.ensure_indent();
                        self.out.push_str(&text);
                        match self.next_sig(i).map(|j| self.toks[j].kind) {
                            Some(Fk::Semi)
                            | Some(Fk::Comma)
                            | Some(Fk::RParen)
                            | Some(Fk::RBrack)
                            | Some(Fk::RBrace)
                            | Some(Fk::Colon)
                            | Some(Fk::Dot)
                            | Some(Fk::ColonColon)
                            | Some(Fk::Question)
                            | Some(Fk::DotDot)
                            | None => {}
                            _ => self.sp(),
                        }
                    } else {
                        if !self.start
                            && !self.out.ends_with('(')
                            && !self.out.ends_with('[')
                        {
                            self.sp();
                        }
                        self.ensure_indent();
                        self.out.push_str(&text);
                    }
                    i += 1;
                }
                Fk::Word | Fk::Num | Fk::Str | Fk::Regex | Fk::Markup => {
                    self.emit_wordlike(i);
                    if self.import_source_breaks(i) {
                        self.br();
                    }
                    i += 1;
                }
            }
        }
    }
}

pub fn format_source(src: &str) -> Result<String, String> {
    let toks = tokenize(src)?;
    let m = match_parens(&toks);
    let generic = match_generic_brackets(&toks);
    let gdepth = generic_depths(&toks, &generic);
    let mut e = Emitter {
        toks: &toks,
        m,
        generic,
        gdepth: &gdepth,
        out: String::new(),
        indent: 0,
        start: true,
        stack: Vec::new(),
        stripped: Vec::new(),
    };
    e.run();
    while e.out.ends_with(' ') || e.out.ends_with('\t') {
        e.out.pop();
    }
    if !e.out.ends_with('\n') {
        e.out.push('\n');
    }
    Ok(e.out)
}
