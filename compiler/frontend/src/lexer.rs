use crate::token::{Token, TokenKind, keyword};
use diagnostics::{Code, Diagnostic, Span};
use std::borrow::Cow;
use std::sync::Arc;

fn clean_digits(s: &str) -> Cow<'_, str> {
    if s.contains('_') {
        Cow::Owned(s.bytes().filter(|&b| b != b'_').map(|b| b as char).collect())
    } else {
        Cow::Borrowed(s)
    }
}

fn int_token(v: u64) -> TokenKind {
    if v <= i64::MAX as u64 {
        TokenKind::Int(v as i64)
    } else {
        TokenKind::UInt(v)
    }
}

enum Frame {
    Code,
    Interp(usize),
    Str,
    Markup(Span),
    MarkupHeader { close: bool, generic: i32, open: Span },
    MarkupExpr(usize),
}

fn regex_operand_expected(prev: Option<&TokenKind>) -> bool {
    let Some(kind) = prev else {
        return true;
    };
    !matches!(
        kind,
        TokenKind::Ident(_)
            | TokenKind::Int(_)
            | TokenKind::UInt(_)
            | TokenKind::Float(_)
            | TokenKind::True
            | TokenKind::False
            | TokenKind::Null
            | TokenKind::This
            | TokenKind::Super
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::RBrace
            | TokenKind::StrClose
            | TokenKind::InterpClose
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus
            | TokenKind::RegexLit(_)
            | TokenKind::MarkupText(_)
            | TokenKind::Dot
            | TokenKind::Eof
    )
}

fn markup_operand_start(prev: Option<&TokenKind>) -> bool {
    match prev {
        None => true,
        Some(k) => matches!(
            k,
            TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::Comma
                | TokenKind::Semi
                | TokenKind::Colon
                | TokenKind::Question
                | TokenKind::QuestionQuestion
                | TokenKind::DotDot
                | TokenKind::DotDotEq
                | TokenKind::Ellipsis
                | TokenKind::Eq
                | TokenKind::PlusEq
                | TokenKind::MinusEq
                | TokenKind::StarEq
                | TokenKind::SlashEq
                | TokenKind::PercentEq
                | TokenKind::ShlEq
                | TokenKind::ShrEq
                | TokenKind::ZshrEq
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::Bang
                | TokenKind::Amp
                | TokenKind::AmpAmp
                | TokenKind::Pipe
                | TokenKind::PipePipe
                | TokenKind::Caret
                | TokenKind::Tilde
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
                | TokenKind::Shl
                | TokenKind::Shr
                | TokenKind::Zshr
                | TokenKind::Arrow
                | TokenKind::FatArrow
                | TokenKind::InterpOpen
                | TokenKind::Return
                | TokenKind::If
                | TokenKind::While
                | TokenKind::For
                | TokenKind::In
                | TokenKind::Throw
                | TokenKind::Case
                | TokenKind::Await
                | TokenKind::Let
                | TokenKind::Const
                | TokenKind::Else
                | TokenKind::Do
                | TokenKind::Guard
                | TokenKind::Switch
                | TokenKind::Unsafe
                | TokenKind::Async
        ),
    }
}

fn prev_significant<'a>(toks: &'a [Token]) -> Option<&'a TokenKind> {
    toks.iter()
        .rev()
        .find(|t| !matches!(t.kind, TokenKind::DocComment(_) | TokenKind::DocModule(_)))
        .map(|t| &t.kind)
}

pub fn lex(src: &str) -> Result<Vec<Token>, Diagnostic> {
    let bytes = src.as_bytes();
    let mut toks: Vec<Token> = Vec::with_capacity(src.len() / 4);
    let mut frames: Vec<Frame> = vec![Frame::Code];
    let mut i = 0usize;
    let mut text = String::new();
    let mut text_start = 0usize;
    let mut interned: std::collections::HashSet<Arc<str>> = std::collections::HashSet::new();

    let span = |s: usize, e: usize| Span {
        start: s as u32,
        end: e as u32,
    };
    let push = |toks: &mut Vec<Token>, kind: TokenKind, s: usize, e: usize| {
        toks.push(Token {
            kind,
            span: span(s, e),
        })
    };
    let flush_text = |toks: &mut Vec<Token>, text: &mut String, s: usize, e: usize| {
        if !text.is_empty() {
            let t = std::mem::take(text);
            toks.push(Token {
                kind: TokenKind::StrText(t),
                span: span(s, e),
            });
        }
    };

    while i < bytes.len() {
        let c = bytes[i] as char;
        let in_str = matches!(frames.last(), Some(Frame::Str));
        if in_str {
            // Decode one full UTF-8 scalar. Stepping byte-by-byte here
            // would split multi-byte sequences, storing each raw byte
            // as U+00xx and double-encoding the string.
            let ch = src[i..].chars().next().unwrap();
            let ch_len = ch.len_utf8();
            match ch {
                '"' => {
                    flush_text(&mut toks, &mut text, text_start, i);
                    push(&mut toks, TokenKind::StrClose, i, i + 1);
                    frames.pop();
                    i += 1;
                }
                '{' => {
                    if let Some(&next) = bytes.get(i + 1)
                        && matches!(next, b'{' | b'}')
                    {
                        // `{{`, `}}`, and `{}` are format text, not
                        // interpolation starts. `{}` would be an empty
                        // interpolation and can never be valid code.
                        if text.is_empty() {
                            text_start = i;
                        }
                        text.push('{');
                        text.push(next as char);
                        i += 2;
                    } else {
                        flush_text(&mut toks, &mut text, text_start, i);
                        push(&mut toks, TokenKind::InterpOpen, i, i + 1);
                        frames.push(Frame::Interp(0));
                        i += 1;
                    }
                }
                '$' => {
                    if bytes.get(i + 1) == Some(&b'{') {
                        flush_text(&mut toks, &mut text, text_start, i);
                        push(&mut toks, TokenKind::InterpOpen, i, i + 2);
                        frames.push(Frame::Interp(0));
                        i += 2;
                    } else {
                        if text.is_empty() {
                            text_start = i;
                        }
                        text.push(ch);
                        i += ch_len;
                    }
                }
                '\\' => {
                    if i + 1 >= bytes.len() {
                        return Err(Diagnostic::new(Code::E108, "dangling backslash")
                            .with_span(span(i, i + 1)));
                    }
                    let e = src[i + 1..].chars().next().unwrap();
                    match e {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        '"' => text.push('"'),
                        '\\' => text.push('\\'),
                        '{' => text.push('{'),
                        'u' => {
                            let hex_start = i + 2;
                            if bytes.get(hex_start) != Some(&b'{') {
                                return Err(Diagnostic::new(
                                    Code::E108,
                                    "bad escape \\u (expected \\u{...})",
                                )
                                .with_span(span(i, i + 2)));
                            }
                            let mut j = hex_start + 1;
                            while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                                j += 1;
                            }
                            if j == hex_start + 1
                                || j - (hex_start + 1) > 6
                                || bytes.get(j) != Some(&b'}')
                            {
                                return Err(Diagnostic::new(
                                    Code::E108,
                                    "bad unicode escape (expected \\u{1-6 hex digits})",
                                )
                                .with_span(span(i, j + 1)));
                            }
                            let cp = u32::from_str_radix(&src[hex_start + 1..j], 16)
                                .map_err(|_| {
                                    Diagnostic::new(Code::E108, "bad unicode escape")
                                        .with_span(span(i, j + 1))
                                })?;
                            let decoded = char::from_u32(cp).ok_or_else(|| {
                                Diagnostic::new(Code::E108, "invalid unicode scalar")
                                    .with_span(span(i, j + 1))
                            })?;
                            text.push(decoded);
                            i = j + 1;
                            continue;
                        }
                        _ => {
                            return Err(Diagnostic::new(
                                Code::E108,
                                format!("bad escape \\{e}"),
                            )
                            .with_span(span(i, i + 1 + e.len_utf8())));
                        }
                    }
                    i += 2;
                }
                _ => {
                    if text.is_empty() {
                        text_start = i;
                    }
                    text.push(ch);
                    i += ch_len;
                }
            }
            continue;
        }
        let markup_open = match frames.last() {
            Some(Frame::Markup(o)) => Some(*o),
            _ => None,
        };
        if let Some(open) = markup_open {
            let start = i;
            while i < bytes.len() {
                let b = bytes[i];
                if b == b'{' {
                    break;
                }
                if b == b'<' {
                    let next = bytes.get(i + 1).copied();
                    if matches!(next, Some(b'/') | Some(b'>'))
                        || next.is_some_and(|n| matches!(n, b'A'..=b'Z' | b'a'..=b'z' | b'_'))
                    {
                        break;
                    }
                }
                i += src[i..].chars().next().map_or(1, |ch| ch.len_utf8());
            }
            if i >= bytes.len() {
                return Err(Diagnostic::new(Code::E108, "unterminated markup element")
                    .with_span(open)
                    .with_hint("close the element with its matching `</Tag>`"));
            }
            let raw = &src[start..i];
            if !raw.trim().is_empty() {
                push(&mut toks, TokenKind::MarkupText(raw.to_string()), start, i);
            }
            if bytes[i] == b'{' {
                frames.push(Frame::MarkupExpr(0));
                push(&mut toks, TokenKind::LBrace, i, i + 1);
                i += 1;
            } else {
                let close = bytes.get(i + 1) == Some(&b'/');
                frames.push(Frame::MarkupHeader { close, generic: 0, open: span(i, i + 1) });
                push(&mut toks, TokenKind::Lt, i, i + 1);
                i += 1;
            }
            continue;
        }
        if matches!(frames.last(), Some(Frame::MarkupHeader { .. })) {
            match c {
                '>' => {
                    let (close, generic, open) = match frames.last() {
                        Some(Frame::MarkupHeader { close, generic, open }) => (*close, *generic, *open),
                        _ => unreachable!(),
                    };
                    let self_closing = matches!(prev_significant(&toks), Some(TokenKind::Slash));
                    push(&mut toks, TokenKind::Gt, i, i + 1);
                    i += 1;
                    if generic > 0 {
                        if let Some(Frame::MarkupHeader { generic: g, .. }) = frames.last_mut() {
                            *g -= 1;
                        }
                    } else {
                        frames.pop();
                        if close {
                            if matches!(frames.last(), Some(Frame::Markup(_))) {
                                frames.pop();
                            }
                        } else if !self_closing {
                            frames.push(Frame::Markup(open));
                        }
                    }
                    continue;
                }
                '<' => {
                    if let Some(Frame::MarkupHeader { generic: g, .. }) = frames.last_mut() {
                        *g += 1;
                    }
                    push(&mut toks, TokenKind::Lt, i, i + 1);
                    i += 1;
                    continue;
                }
                '/' => {
                    push(&mut toks, TokenKind::Slash, i, i + 1);
                    i += 1;
                    continue;
                }
                '{' => {
                    frames.push(Frame::MarkupExpr(0));
                    push(&mut toks, TokenKind::LBrace, i, i + 1);
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }
        match c {
            ' ' | '\t' | '\r' | '\n' => {
                i += 1;
            }
            '/' if bytes.get(i + 1) == Some(&b'*') => {
                let doc = bytes.get(i + 2) == Some(&b'*') && bytes.get(i + 3) != Some(&b'/');
                let content_start = if doc { i + 3 } else { i + 2 };
                let mut j = content_start;
                while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                    j += 1;
                }
                if j + 1 >= bytes.len() {
                    return Err(Diagnostic::new(Code::E108, "unterminated block comment")
                        .with_span(span(i, bytes.len())));
                }
                if doc {
                    let raw = &src[content_start..j];
                    let mut lines: Vec<&str> = Vec::new();
                    for (n, line) in raw.split('\n').enumerate() {
                        let trimmed = line.trim_end();
                        if n == 0 && trimmed.trim().is_empty() {
                            continue;
                        }
                        let no_star = trimmed.trim_start();
                        let no_star = no_star.strip_prefix('*').unwrap_or(no_star);
                        lines.push(no_star.strip_prefix(' ').unwrap_or(no_star));
                    }
                    while lines.last().is_some_and(|l: &&str| l.is_empty()) {
                        lines.pop();
                    }
                    let mut out = String::with_capacity(raw.len());
                    for (idx, l) in lines.iter().enumerate() {
                        if idx > 0 {
                            out.push('\n');
                        }
                        out.push_str(l);
                    }
                    push(&mut toks, TokenKind::DocComment(out), i, j + 2);
                }
                i = j + 2;
            }
            '/' if bytes.get(i + 1) == Some(&b'/') => {
                if bytes.get(i + 2) == Some(&b'!') {
                    let mut out = String::new();
                    let mut first = true;
                    loop {
                        let mut j = i + 3;
                        while j < bytes.len() && bytes[j] != b'\n' {
                            j += 1;
                        }
                        let line = &src[i + 3..j];
                        let line = line.strip_prefix(' ').unwrap_or(line);
                        if !first {
                            out.push('\n');
                        }
                        first = false;
                        out.push_str(line);
                        i = j;
                        if i < bytes.len() && bytes[i] == b'\n' {
                            i += 1;
                        }
                        if !(i + 2 < bytes.len()
                            && bytes[i] == b'/'
                            && bytes[i + 1] == b'/'
                            && bytes[i + 2] == b'!')
                        {
                            break;
                        }
                    }
                    push(&mut toks, TokenKind::DocModule(out), i, i);
                } else {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
            }
            '"' => {
                push(&mut toks, TokenKind::StrOpen, i, i + 1);
                frames.push(Frame::Str);
                text.clear();
                text_start = i + 1;
                i += 1;
            }
            '{' => {
                match frames.last_mut() {
                    Some(Frame::Interp(d)) | Some(Frame::MarkupExpr(d)) => {
                        *d += 1;
                    }
                    _ => {}
                }
                push(&mut toks, TokenKind::LBrace, i, i + 1);
                i += 1;
            }
            '}' => {
                match frames.last_mut() {
                    Some(Frame::Interp(0)) => {
                        frames.pop();
                        push(&mut toks, TokenKind::InterpClose, i, i + 1);
                    }
                    Some(Frame::MarkupExpr(0)) => {
                        frames.pop();
                        push(&mut toks, TokenKind::RBrace, i, i + 1);
                    }
                    Some(Frame::Interp(d)) | Some(Frame::MarkupExpr(d)) => {
                        *d -= 1;
                        push(&mut toks, TokenKind::RBrace, i, i + 1);
                    }
                    _ => push(&mut toks, TokenKind::RBrace, i, i + 1),
                }
                i += 1;
            }
            '(' => {
                push(&mut toks, TokenKind::LParen, i, i + 1);
                i += 1;
            }
            ')' => {
                push(&mut toks, TokenKind::RParen, i, i + 1);
                i += 1;
            }
            '[' => {
                push(&mut toks, TokenKind::LBracket, i, i + 1);
                i += 1;
            }
            ']' => {
                push(&mut toks, TokenKind::RBracket, i, i + 1);
                i += 1;
            }
            ',' => {
                push(&mut toks, TokenKind::Comma, i, i + 1);
                i += 1;
            }
            ';' => {
                push(&mut toks, TokenKind::Semi, i, i + 1);
                i += 1;
            }
            '?' => {
                if bytes.get(i + 1) == Some(&b'?') {
                    push(&mut toks, TokenKind::QuestionQuestion, i, i + 2);
                    i += 2;
                } else if bytes.get(i + 1) == Some(&b'.') {
                    push(&mut toks, TokenKind::QuestionDot, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Question, i, i + 1);
                    i += 1;
                }
            }
            '#' => {
                push(&mut toks, TokenKind::Hash, i, i + 1);
                i += 1;
            }
            '.' => {
                if bytes.get(i + 1) == Some(&b'.') {
                    if bytes.get(i + 2) == Some(&b'.') {
                        push(&mut toks, TokenKind::Ellipsis, i, i + 3);
                        i += 3;
                    } else if bytes.get(i + 2) == Some(&b'=') {
                        push(&mut toks, TokenKind::DotDotEq, i, i + 3);
                        i += 3;
                    } else {
                        push(&mut toks, TokenKind::DotDot, i, i + 2);
                        i += 2;
                    }
                } else {
                    push(&mut toks, TokenKind::Dot, i, i + 1);
                    i += 1;
                }
            }
            ':' => {
                if bytes.get(i + 1) == Some(&b':') {
                    return Err(Diagnostic::new(
                        Code::E005,
                        "'::' is not valid syntax in Rasmalai; use '.' for namespacing and member access",
                    )
                    .with_span(span(i, i + 2)));
                } else {
                    push(&mut toks, TokenKind::Colon, i, i + 1);
                    i += 1;
                }
            }
            '=' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::EqEq, i, i + 2);
                    i += 2;
                } else if bytes.get(i + 1) == Some(&b'>') {
                    push(&mut toks, TokenKind::FatArrow, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Eq, i, i + 1);
                    i += 1;
                }
            }
            '!' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::BangEq, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Bang, i, i + 1);
                    i += 1;
                }
            }
            '<' => {
                let markup_entry = markup_operand_start(prev_significant(&toks))
                    && !matches!(frames.last(), Some(Frame::MarkupHeader { .. }))
                    && (matches!(bytes.get(i + 1), Some(b'>'))
                        || bytes.get(i + 1).is_some_and(|n| matches!(n, b'A'..=b'Z' | b'a'..=b'z' | b'_')));
                if markup_entry {
                    frames.push(Frame::MarkupHeader {
                        close: false,
                        generic: 0,
                        open: span(i, i + 1),
                    });
                    push(&mut toks, TokenKind::Lt, i, i + 1);
                    i += 1;
                } else if bytes.get(i + 1) == Some(&b'<') {
                    if bytes.get(i + 2) == Some(&b'=') {
                        push(&mut toks, TokenKind::ShlEq, i, i + 3);
                        i += 3;
                    } else {
                        push(&mut toks, TokenKind::Shl, i, i + 2);
                        i += 2;
                    }
                } else if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::LtEq, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Lt, i, i + 1);
                    i += 1;
                }
            }
            '>' => {
                if bytes.get(i + 1) == Some(&b'>') {
                    if bytes.get(i + 2) == Some(&b'>') {
                        if bytes.get(i + 3) == Some(&b'=') {
                            push(&mut toks, TokenKind::ZshrEq, i, i + 4);
                            i += 4;
                        } else {
                            push(&mut toks, TokenKind::Zshr, i, i + 3);
                            i += 3;
                        }
                    } else if bytes.get(i + 2) == Some(&b'=') {
                        push(&mut toks, TokenKind::ShrEq, i, i + 3);
                        i += 3;
                    } else {
                        push(&mut toks, TokenKind::Shr, i, i + 2);
                        i += 2;
                    }
                } else if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::GtEq, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Gt, i, i + 1);
                    i += 1;
                }
            }
            '+' => {
                if bytes.get(i + 1) == Some(&b'+') {
                    push(&mut toks, TokenKind::PlusPlus, i, i + 2);
                    i += 2;
                } else if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::PlusEq, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Plus, i, i + 1);
                    i += 1;
                }
            }
            '-' => {
                if bytes.get(i + 1) == Some(&b'-') {
                    push(&mut toks, TokenKind::MinusMinus, i, i + 2);
                    i += 2;
                } else if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::MinusEq, i, i + 2);
                    i += 2;
                } else if bytes.get(i + 1) == Some(&b'>') {
                    push(&mut toks, TokenKind::Arrow, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Minus, i, i + 1);
                    i += 1;
                }
            }
            '*' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::StarEq, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Star, i, i + 1);
                    i += 1;
                }
            }
            '/' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::SlashEq, i, i + 2);
                    i += 2;
                } else if regex_operand_expected(prev_significant(&toks)) {
                    let start = i;
                    let mut j = i + 1;
                    let mut pattern = String::new();
                    let mut in_class = false;
                    let mut class_first = 0usize;
                    let mut closed = false;
                    while j < bytes.len() {
                        let b = bytes[j];
                        if b == b'\n' || b == b'\r' {
                            return Err(Diagnostic::new(
                                Code::E108,
                                "unterminated regex literal",
                            )
                            .with_span(span(start, j))
                            .with_hint("close the literal with `/` on the same line"));
                        }
                        if b == b'\\' {
                            let Some(&next) = bytes.get(j + 1) else {
                                return Err(Diagnostic::new(
                                    Code::E108,
                                    "unterminated regex literal",
                                )
                                .with_span(span(start, j + 1))
                                .with_hint("close the literal with `/` on the same line"));
                            };
                            if next == b'\n' || next == b'\r' {
                                return Err(Diagnostic::new(
                                    Code::E108,
                                    "unterminated regex literal",
                                )
                                .with_span(span(start, j + 1))
                                .with_hint("close the literal with `/` on the same line"));
                            }
                            if next == b'/' {
                                pattern.push('/');
                            } else {
                                pattern.push('\\');
                                let ch = src[j + 1..].chars().next().unwrap();
                                pattern.push(ch);
                                j += ch.len_utf8() - 1;
                            }
                            j += 2;
                            continue;
                        }
                        if b == b'/' && !in_class {
                            closed = true;
                            break;
                        }
                        let ch = src[j..].chars().next().unwrap();
                        match ch {
                            '[' if !in_class => {
                                in_class = true;
                                class_first = j + 1;
                                if bytes.get(class_first) == Some(&b'^') {
                                    class_first += 1;
                                }
                            }
                            ']' if in_class && j > class_first => {
                                in_class = false;
                            }
                            _ => {}
                        }
                        pattern.push(ch);
                        j += ch.len_utf8();
                    }
                    if !closed {
                        return Err(Diagnostic::new(Code::E108, "unterminated regex literal")
                            .with_span(span(start, bytes.len()))
                            .with_hint("close the literal with `/` on the same line"));
                    }
                    if pattern.is_empty() {
                        return Err(Diagnostic::new(
                            Code::E108,
                            "empty regex literal is not supported; `//` starts a comment",
                        )
                        .with_span(span(start, j + 1))
                        .with_hint("write `/(?:)/` for an empty pattern"));
                    }
                    let flag_start = j + 1;
                    let mut k = flag_start;
                    while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                        k += 1;
                    }
                    let flags = &src[flag_start..k];
                    let mut seen = String::new();
                    for f in flags.chars() {
                        let hint = match f {
                            'i' | 'm' | 's' | 'x' => None,
                            'g' => Some(
                                "the `g` flag needs stateful last-index matching, which `Pattern` does not have; use `findMatches` or `replaceAllMatches` instead",
                            ),
                            'y' => Some(
                                "the `y` sticky flag is not supported; anchor with `^` in the pattern instead",
                            ),
                            other => {
                                return Err(Diagnostic::new(
                                    Code::E108,
                                    format!("invalid regex flag `{other}`"),
                                )
                                .with_span(span(flag_start, k))
                                .with_hint("supported flags are `i`, `m`, `s`, and `x`"));
                            }
                        };
                        if let Some(hint) = hint {
                            return Err(Diagnostic::new(
                                Code::E108,
                                format!("regex flag `{f}` is not supported"),
                            )
                            .with_span(span(flag_start, k))
                            .with_hint(hint));
                        }
                        if seen.contains(f) {
                            return Err(Diagnostic::new(
                                Code::E108,
                                format!("duplicate regex flag `{f}`"),
                            )
                            .with_span(span(flag_start, k)));
                        }
                        seen.push(f);
                    }
                    push(
                        &mut toks,
                        TokenKind::RegexLit(format!("{pattern}\0{flags}")),
                        start,
                        k,
                    );
                    i = k;
                } else {
                    push(&mut toks, TokenKind::Slash, i, i + 1);
                    i += 1;
                }
            }
            '%' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    push(&mut toks, TokenKind::PercentEq, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Percent, i, i + 1);
                    i += 1;
                }
            }
            '&' => {
                if bytes.get(i + 1) == Some(&b'&') {
                    push(&mut toks, TokenKind::AmpAmp, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Amp, i, i + 1);
                    i += 1;
                }
            }
            '|' => {
                if bytes.get(i + 1) == Some(&b'|') {
                    push(&mut toks, TokenKind::PipePipe, i, i + 2);
                    i += 2;
                } else {
                    push(&mut toks, TokenKind::Pipe, i, i + 1);
                    i += 1;
                }
            }
            '^' => {
                push(&mut toks, TokenKind::Caret, i, i + 1);
                i += 1;
            }
            '~' => {
                push(&mut toks, TokenKind::Tilde, i, i + 1);
                i += 1;
            }
            '0'..='9' => {
                let s = i;
                if c == '0' && matches!(bytes.get(i + 1), Some(b'x') | Some(b'X')) {
                    i += 2;
                    let d = i;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let raw = clean_digits(&src[d..i]);
                    if raw.is_empty() {
                        return Err(Diagnostic::new(Code::E108, "bad hex literal").with_span(span(s, i)));
                    }
                    let v = u128::from_str_radix(&raw, 16).map_err(|_| {
                        Diagnostic::new(Code::E108, "bad hex literal").with_span(span(s, i))
                    })?;
                    if v > u64::MAX as u128 {
                        return Err(Diagnostic::new(Code::E306, "hex literal exceeds 64 bits").with_span(span(s, i)));
                    }
                    push(&mut toks, int_token(v as u64), s, i);
                    continue;
                }
                if c == '0' && matches!(bytes.get(i + 1), Some(b'b') | Some(b'B')) {
                    i += 2;
                    let d = i;
                    while i < bytes.len()
                        && (bytes[i] == b'0' || bytes[i] == b'1' || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let raw = clean_digits(&src[d..i]);
                    if raw.is_empty() {
                        return Err(Diagnostic::new(Code::E108, "bad binary literal").with_span(span(s, i)));
                    }
                    let v = u128::from_str_radix(&raw, 2).map_err(|_| {
                        Diagnostic::new(Code::E108, "bad binary literal").with_span(span(s, i))
                    })?;
                    if v > u64::MAX as u128 {
                        return Err(Diagnostic::new(Code::E306, "binary literal exceeds 64 bits").with_span(span(s, i)));
                    }
                    push(&mut toks, int_token(v as u64), s, i);
                    continue;
                }
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                let is_float_dot = bytes.get(i) == Some(&b'.')
                    && !matches!(bytes.get(i + 1), Some(b'.'))
                    && matches!(bytes.get(i + 1), Some(b'0'..=b'9'));
                let mut j = i;
                let mut frac_end = i;
                if is_float_dot {
                    j += 1;
                    while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'_') {
                        j += 1;
                    }
                    frac_end = j;
                }
                let mut exp_end: Option<usize> = None;
                if matches!(bytes.get(j), Some(b'e') | Some(b'E')) {
                    let mut k = j + 1;
                    if matches!(bytes.get(k), Some(b'+') | Some(b'-')) {
                        k += 1;
                    }
                    let d = k;
                    while k < bytes.len() && (bytes[k].is_ascii_digit() || bytes[k] == b'_') {
                        k += 1;
                    }
                    if k > d {
                        exp_end = Some(k);
                    }
                }
                if is_float_dot || exp_end.is_some() {
                    i = exp_end.unwrap_or(frac_end);
                    let raw = clean_digits(&src[s..i]);
                    let v: f64 = raw.parse().map_err(|_| {
                        Diagnostic::new(Code::E108, "bad float literal").with_span(span(s, i))
                    })?;
                    push(&mut toks, TokenKind::Float(v), s, i);
                } else {
                    let raw = clean_digits(&src[s..i]);
                    // i128 parse keeps the E108/E306 split at the old i128/u64 thresholds.
                    let v: i128 = raw.parse().map_err(|_| {
                        Diagnostic::new(Code::E108, "bad int literal").with_span(span(s, i))
                    })?;
                    if v > u64::MAX as i128 {
                        return Err(Diagnostic::new(Code::E306, "integer literal exceeds 64 bits").with_span(span(s, i)));
                    }
                    push(&mut toks, int_token(v as u64), s, i);
                }
            }
            'A'..='Z' | 'a'..='z' | '_' => {
                let s = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                {
                    i += 1;
                }
                let word = &src[s..i];
                match keyword(word) {
                    Some(k) => push(&mut toks, k, s, i),
                    None => {
                        let ident: Arc<str> = match interned.get(word) {
                            Some(existing) => existing.clone(),
                            None => {
                                let fresh: Arc<str> = Arc::from(word);
                                interned.insert(fresh.clone());
                                fresh
                            }
                        };
                        push(&mut toks, TokenKind::Ident(ident), s, i);
                    }
                }
            }
            _ => {
                let in_interp = frames.iter().any(|f| matches!(f, Frame::Str));
                let ch = if c.is_ascii() {
                    c
                } else {
                    src[i..].chars().next().unwrap_or(c)
                };
                let mut d = Diagnostic::new(
                    Code::E108,
                    if in_interp {
                        format!("unexpected character `{ch}` in `{{...}}` interpolation")
                    } else {
                        format!("unexpected character `{ch}`")
                    },
                )
                .with_span(span(i, i + ch.len_utf8()));
                if in_interp {
                    d = d.with_hint("use `\\{` for a literal brace, or `${...}` for interpolation");
                }
                return Err(d);
            }
        }
    }
    match frames.last() {
        Some(Frame::Code) => {}
        Some(Frame::Markup(open)) | Some(Frame::MarkupHeader { open, .. }) => {
            return Err(Diagnostic::new(Code::E108, "unterminated markup element")
                .with_span(*open)
                .with_hint("close the element with its matching `</Tag>`"));
        }
        _ => {
            return Err(Diagnostic::new(Code::E108, "unterminated string")
                .with_span(span(src.len().saturating_sub(1), src.len())));
        }
    }
    push(&mut toks, TokenKind::Eof, src.len(), src.len());
    Ok(toks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ident_at(toks: &[Token], index: usize) -> Arc<str> {
        match &toks[index].kind {
            TokenKind::Ident(s) => s.clone(),
            other => panic!("expected ident at {index}, got {other:?}"),
        }
    }

    #[test]
    fn repeated_idents_share_one_allocation() {
        let toks = lex("alpha beta alpha gamma beta alpha").unwrap();
        assert!(Arc::ptr_eq(&ident_at(&toks, 0), &ident_at(&toks, 2)));
        assert!(Arc::ptr_eq(&ident_at(&toks, 0), &ident_at(&toks, 5)));
        assert!(Arc::ptr_eq(&ident_at(&toks, 1), &ident_at(&toks, 4)));
        assert!(!Arc::ptr_eq(&ident_at(&toks, 0), &ident_at(&toks, 1)));
        assert_eq!(toks[3].span.start, 17);
        assert_eq!(toks[3].span.end, 22);
    }
}
