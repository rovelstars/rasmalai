use super::collections::*;
use super::common::*;
use super::io::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub const REGEX_FLAG_CASE_INSENSITIVE: i64 = 1;
pub const REGEX_FLAG_MULTI_LINE: i64 = 2;
pub const REGEX_FLAG_DOT_ALL: i64 = 4;
pub const REGEX_FLAG_IGNORE_WHITESPACE: i64 = 8;
pub const REGEX_FLAG_UNICODE: i64 = 16;

fn registry() -> &'static Mutex<HashMap<i64, Arc<regex::Regex>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<i64, Arc<regex::Regex>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_id() -> i64 {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_last_error(message: String) {
    LAST_ERROR.with(|slot| *slot.borrow_mut() = message);
}

pub fn regex_last_error_impl() -> String {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

pub fn regex_fail_impl(message: &str) {
    unsafe {
        rnx_panic(message.as_ptr(), message.len());
    }
}

pub fn regex_compile_impl(source: &str, flags: i64, size_limit: i64, dfa_size_limit: i64, nest_limit: i64) -> i64 {
    let mut builder = regex::RegexBuilder::new(source);
    builder
        .case_insensitive(flags & REGEX_FLAG_CASE_INSENSITIVE != 0)
        .multi_line(flags & REGEX_FLAG_MULTI_LINE != 0)
        .dot_matches_new_line(flags & REGEX_FLAG_DOT_ALL != 0)
        .ignore_whitespace(flags & REGEX_FLAG_IGNORE_WHITESPACE != 0)
        .unicode(flags & REGEX_FLAG_UNICODE != 0);
    if size_limit > 0 {
        builder.size_limit(size_limit as usize);
    }
    if dfa_size_limit > 0 {
        builder.dfa_size_limit(dfa_size_limit as usize);
    }
    if nest_limit > 0 {
        builder.nest_limit(nest_limit as u32);
    }
    match builder.build() {
        Ok(re) => {
            set_last_error(String::new());
            let id = next_id();
            registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, Arc::new(re));
            id
        }
        Err(e) => {
            set_last_error(format!("invalid regex: {e}"));
            -1
        }
    }
}

fn regex_get(id: i64) -> Option<Arc<regex::Regex>> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
}

pub fn regex_free_impl(id: i64) {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
}

pub fn regex_escape_impl(text: &str) -> String {
    regex::escape(text)
}

pub fn regex_capture_count_impl(id: i64) -> i64 {
    regex_get(id).map(|re| re.captures_len().saturating_sub(1) as i64).unwrap_or(-1)
}

pub fn regex_group_names_impl(id: i64) -> Vec<String> {
    match regex_get(id) {
        Some(re) => re
            .capture_names()
            .filter_map(|name| name.map(str::to_string))
            .collect(),
        None => Vec::new(),
    }
}

pub fn regex_group_index_impl(id: i64, name: &str) -> i64 {
    let Some(re) = regex_get(id) else {
        return -1;
    };
    re.capture_names()
        .position(|group_name| group_name == Some(name))
        .map(|i| i as i64)
        .unwrap_or(-1)
}

pub fn regex_is_match_impl(id: i64, text: &str) -> bool {
    regex_get(id).is_some_and(|re| re.is_match(text))
}

fn char_to_byte(text: &str, char_index: i64) -> usize {
    if char_index <= 0 {
        return 0;
    }
    if text.is_ascii() {
        return (char_index as usize).min(text.len());
    }
    match text.char_indices().nth(char_index as usize) {
        Some((byte, _)) => byte,
        None => text.len(),
    }
}

fn byte_to_char(text: &str, byte: usize) -> i64 {
    if text.is_ascii() {
        byte as i64
    } else {
        text[..byte].chars().count() as i64
    }
}

pub fn regex_captures_spans_impl(id: i64, text: &str, from_char: i64) -> Vec<i64> {
    let Some(re) = regex_get(id) else {
        return vec![0];
    };
    let start = char_to_byte(text, from_char);
    if start > text.len() {
        return vec![0];
    }
    let Some(caps) = re.captures_at(text, start) else {
        return vec![0];
    };
    let mut out = vec![1i64];
    for group in caps.iter() {
        match group {
            Some(m) => {
                out.push(byte_to_char(text, m.start()));
                out.push(byte_to_char(text, m.end()));
            }
            None => {
                out.push(-1);
                out.push(-1);
            }
        }
    }
    out
}

pub fn regex_capture_texts_impl(id: i64, text: &str, from_char: i64) -> Vec<String> {
    let Some(re) = regex_get(id) else {
        return Vec::new();
    };
    let start = char_to_byte(text, from_char);
    if start > text.len() {
        return Vec::new();
    }
    let Some(caps) = re.captures_at(text, start) else {
        return Vec::new();
    };
    caps.iter()
        .map(|group| group.map(|m| m.as_str().to_string()).unwrap_or_default())
        .collect()
}

pub fn regex_replace_impl(id: i64, text: &str, replacement: &str, limit: i64) -> String {
    let Some(re) = regex_get(id) else {
        return text.to_string();
    };
    if limit > 0 {
        re.replacen(text, limit as usize, replacement).into_owned()
    } else {
        re.replace_all(text, replacement).into_owned()
    }
}

pub fn regex_split_impl(id: i64, text: &str, limit: i64) -> Vec<String> {
    let Some(re) = regex_get(id) else {
        return vec![text.to_string()];
    };
    if limit > 0 {
        re.splitn(text, limit as usize).map(str::to_string).collect()
    } else {
        re.split(text).map(str::to_string).collect()
    }
}

fn int_array(values: &[i64]) -> *mut u8 {
    unsafe {
        let out = rnx_array_new(values.len(), 8);
        if out.is_null() {
            return out;
        }
        for value in values {
            rnx_array_push(out, *value as u64, 8);
        }
        out
    }
}

fn string_array(values: &[String]) -> *mut u8 {
    unsafe {
        let out = rnx_array_new(values.len(), 8);
        if out.is_null() {
            return out;
        }
        for value in values {
            rnx_array_push(out, alloc_str(value) as u64, 8);
        }
        out
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_compile(source: *const u8, flags: i64, size_limit: i64, dfa_size_limit: i64, nest_limit: i64) -> i64 {
    regex_compile_impl(&native_str(source), flags, size_limit, dfa_size_limit, nest_limit)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_error() -> *mut u8 {
    alloc_str(&regex_last_error_impl())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_fail(message: *const u8) {
    regex_fail_impl(&native_str(message))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_free(id: i64) {
    regex_free_impl(id)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_escape(text: *const u8) -> *mut u8 {
    alloc_str(&regex_escape_impl(&native_str(text)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_is_match(id: i64, text: *const u8) -> bool {
    regex_is_match_impl(id, &native_str(text))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_capture_count(id: i64) -> i64 {
    regex_capture_count_impl(id)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_group_names(id: i64) -> *mut u8 {
    string_array(&regex_group_names_impl(id))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_group_index(id: i64, name: *const u8) -> i64 {
    regex_group_index_impl(id, &native_str(name))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_captures_spans(id: i64, text: *const u8, from_char: i64) -> *mut u8 {
    int_array(&regex_captures_spans_impl(id, &native_str(text), from_char))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_capture_texts(id: i64, text: *const u8, from_char: i64) -> *mut u8 {
    string_array(&regex_capture_texts_impl(id, &native_str(text), from_char))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_replace(id: i64, text: *const u8, replacement: *const u8, limit: i64) -> *mut u8 {
    alloc_str(&regex_replace_impl(id, &native_str(text), &native_str(replacement), limit))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_split(id: i64, text: *const u8, limit: i64) -> *mut u8 {
    string_array(&regex_split_impl(id, &native_str(text), limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_error_is_reported_and_handle_is_negative() {
        assert_eq!(regex_compile_impl("[unclosed", REGEX_FLAG_UNICODE, 0, 0, 0), -1);
        assert!(regex_last_error_impl().starts_with("invalid regex:"));
    }

    #[test]
    fn unicode_spans_convert_to_char_indices() {
        let id = regex_compile_impl("(?<word>b.r)", REGEX_FLAG_UNICODE, 0, 0, 0);
        assert!(id > 0);
        let text = "a\u{e9} bor";
        let spans = regex_captures_spans_impl(id, text, 0);
        assert_eq!(spans[0], 1);
        assert_eq!((spans[1], spans[2]), (3, 6));
        assert_eq!((spans[3], spans[4]), (3, 6));
        let texts = regex_capture_texts_impl(id, text, 0);
        assert_eq!(texts, vec!["bor".to_string(), "bor".to_string()]);
        assert_eq!(regex_group_index_impl(id, "word"), 1);
        regex_free_impl(id);
        assert_eq!(regex_capture_count_impl(id), -1);
    }

    #[test]
    fn non_participating_group_is_minus_one_span_and_empty_text() {
        let id = regex_compile_impl("(a)|(b)", REGEX_FLAG_UNICODE, 0, 0, 0);
        let spans = regex_captures_spans_impl(id, "b", 0);
        assert_eq!(spans, vec![1, 0, 1, -1, -1, 0, 1]);
        let texts = regex_capture_texts_impl(id, "b", 0);
        assert_eq!(texts, vec!["b".to_string(), String::new(), "b".to_string()]);
        regex_free_impl(id);
    }

    #[test]
    fn replace_expands_groups_and_split_honors_limit() {
        let id = regex_compile_impl("(\\w+)@(\\w+)", REGEX_FLAG_UNICODE, 0, 0, 0);
        assert_eq!(regex_replace_impl(id, "user@host x@y", "$2/$1", 1), "host/user x@y");
        assert_eq!(regex_replace_impl(id, "user@host x@y", "$$", 0), "$ $");
        regex_free_impl(id);
        let commas = regex_compile_impl(",", REGEX_FLAG_UNICODE, 0, 0, 0);
        assert_eq!(regex_split_impl(commas, "a,b,c", 0), vec!["a", "b", "c"]);
        assert_eq!(regex_split_impl(commas, "a,b,c", 2), vec!["a", "b,c"]);
        regex_free_impl(commas);
    }

    #[test]
    fn search_from_char_offset_skips_earlier_match() {
        let id = regex_compile_impl("\\d+", REGEX_FLAG_UNICODE, 0, 0, 0);
        let spans = regex_captures_spans_impl(id, "a1 b22", 3);
        assert_eq!(spans, vec![1, 4, 6]);
        assert!(regex_is_match_impl(id, "a1"));
        regex_free_impl(id);
    }

    #[test]
    fn counted_repetitions_match() {
        let cases: &[(&str, &str, bool)] = &[
            ("\\d{4}", "2026", true),
            ("\\d{4}", "202", false),
            ("[0-9]{4}", "2026", true),
            ("a{2}", "aa", true),
            ("a{2}", "a", false),
            ("a{0}", "b", true),
            ("a{1}", "a", true),
            ("a{1}", "", false),
            ("a{2,}", "aaaaa", true),
            ("a{2,}", "a", false),
            ("a{2,3}", "aa", true),
            ("(ab){2}", "abab", true),
            ("(ab){2}", "ab", false),
            ("x\\{", "x{", true),
            ("x\\{", "x", false),
        ];
        for (pattern, text, want) in cases {
            let id = regex_compile_impl(pattern, REGEX_FLAG_UNICODE, 0, 0, 0);
            assert!(id > 0, "pattern {pattern} failed to compile");
            assert_eq!(
                regex_is_match_impl(id, text),
                *want,
                "pattern {pattern} on {text:?}"
            );
            regex_free_impl(id);
        }
        let hundred = "a".repeat(100);
        let id = regex_compile_impl("^a{100}$", REGEX_FLAG_UNICODE, 0, 0, 0);
        assert!(regex_is_match_impl(id, &hundred));
        assert!(!regex_is_match_impl(id, &format!("{hundred}a")));
        regex_free_impl(id);
        let greedy = regex_compile_impl("a{2,3}", REGEX_FLAG_UNICODE, 0, 0, 0);
        assert_eq!(regex_captures_spans_impl(greedy, "aaaa", 0), vec![1, 0, 3]);
        regex_free_impl(greedy);
        let lazy = regex_compile_impl("a{2,3}?", REGEX_FLAG_UNICODE, 0, 0, 0);
        assert_eq!(regex_captures_spans_impl(lazy, "aaaa", 0), vec![1, 0, 2]);
        regex_free_impl(lazy);
        assert_eq!(regex_compile_impl("a{a}", REGEX_FLAG_UNICODE, 0, 0, 0), -1);
        assert_eq!(
            regex_compile_impl("a{2,1}", REGEX_FLAG_UNICODE, 0, 0, 0),
            -1
        );
        assert_eq!(regex_compile_impl("x{", REGEX_FLAG_UNICODE, 0, 0, 0), -1);
    }
}
