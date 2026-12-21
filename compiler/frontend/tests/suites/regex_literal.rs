use frontend::parser::Parser;
use frontend::semantic;

fn e125(src: &str) -> Vec<diagnostics::Diagnostic> {
    let m = Parser::parse_module(src).expect("parses");
    semantic::check(&m)
        .into_iter()
        .filter(|d| d.code == diagnostics::Code::E125)
        .collect()
}

#[test]
fn invalid_literal_pattern_is_e125_at_the_literal_span() {
    let src = "import { Pattern } from \"@std/regex\";\n\
        fn Main(): Int {\n\
        let p = Pattern.compile(\"[unclosed\");\n\
        return 0;\n\
        }\n";
    let errs = e125(src);
    assert_eq!(errs.len(), 1, "{errs:?}");
    let start = src.find("\"[unclosed\"").expect("literal") as u32;
    let span = errs[0].span.expect("span");
    assert_eq!(span.start, start);
    assert_eq!(span.end, start + "\"[unclosed\"".len() as u32);
    assert!(errs[0].message.contains("invalid regex"), "{}", errs[0].message);
}

#[test]
fn invalid_try_compile_literal_is_e125() {
    let src = "import { Pattern } from \"@std/regex\";\n\
        fn Main(): Int {\n\
        let r = Pattern.tryCompile(\"(a\");\n\
        return 0;\n\
        }\n";
    assert_eq!(e125(src).len(), 1);
}

#[test]
fn valid_literal_pattern_is_clean() {
    let src = "import { Pattern } from \"@std/regex\";\n\
        fn Main(): Int {\n\
        let p = Pattern.compile(\"\\\\d+(?<id>[a-z]+)\");\n\
        return 0;\n\
        }\n";
    assert!(e125(src).is_empty());
}

#[test]
fn non_literal_and_interpolated_patterns_skip_e125() {
    let src = "import { Pattern } from \"@std/regex\";\n\
        fn Main(): Int {\n\
        let bad = \"[unclosed\";\n\
        let a = Pattern.compile(bad);\n\
        let b = Pattern.compile(\"${bad}\");\n\
        let c = Pattern.compile(bad + \"x\");\n\
        return 0;\n\
        }\n";
    assert!(e125(src).is_empty());
}

fn parse_debug(src: &str) -> String {
    let m = Parser::parse_module(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    format!("{m:?}")
}

fn regex_token(src: &str) -> (String, String) {
    let toks = frontend::lexer::lex(src).expect("lexes");
    let found: Vec<(String, String)> = toks
        .iter()
        .filter_map(|t| match &t.kind {
            frontend::token::TokenKind::RegexLit(raw) => {
                let (p, f) = raw.rsplit_once('\0').unwrap_or((raw.as_str(), ""));
                Some((p.to_string(), f.to_string()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 1, "{src}: {toks:?}");
    found.into_iter().next().unwrap()
}

#[test]
fn literal_alone_and_paren_wrapped_parse() {
    let d = parse_debug("fn Main(): Int {\n    let re = /^\\d+$/;\n    return 0;\n}\n");
    assert!(d.contains("RegexLit"), "{d}");
    assert!(d.contains(r"^\\d+$"), "{d}");
    let d = parse_debug("fn Main(): Int {\n    let re = (/ab+c/);\n    return 0;\n}\n");
    assert!(d.contains("RegexLit"), "{d}");
    assert!(d.contains("ab+c"), "{d}");
}

#[test]
fn method_call_on_literal_parses() {
    let d = parse_debug(
        "import { Pattern } from \"@std/regex\";\nfn Main(): Int {\n    let s = \"123\";\n    if (/^\\d+$/.isMatch(s)) {\n        return 0;\n    }\n    return 1;\n}\n",
    );
    assert!(d.contains("RegexLit"), "{d}");
    assert!(d.contains("isMatch"), "{d}");
}

#[test]
fn division_after_value_stays_division() {
    let src = "fn F(a: Int, b: Int, c: Int): Int {\n    return a / b / c;\n}\n";
    let d = parse_debug(src);
    assert!(!d.contains("RegexLit"), "{d}");
    let toks = frontend::lexer::lex(src).unwrap();
    assert!(
        toks.iter().all(|t| !matches!(t.kind, frontend::token::TokenKind::RegexLit(_))),
        "{toks:?}"
    );
    let d = parse_debug("fn F(x: Int): Int {\n    return (x + 1) / 2;\n}\n");
    assert!(!d.contains("RegexLit"), "{d}");
}

#[test]
fn literal_after_operators_commas_and_in_arrays() {
    parse_debug("fn Main(): Int { let a = [/a/, /b/i]; return a.length(); }");
    parse_debug("fn Main(): Int {\n    let x = true && /a/.isMatch(\"a\");\n    return x ? 0 : 1;\n}\n");
    parse_debug("fn Main(): Int {\n    let m = /(?<year>\\d{4})-/.search(\"2026-01\");\n    return m == null ? 1 : 0;\n}\n");
}

#[test]
fn class_may_contain_slash_and_escaped_slash_unescapes() {
    assert_eq!(regex_token("let re = /[/]/;").0, "[/]");
    assert_eq!(regex_token("let re = /a[/]b/;").0, "a[/]b");
    assert_eq!(regex_token("let re = /a\\/b/;").0, "a/b");
    assert_eq!(regex_token("let re = /a\\\\b/;").0, "a\\\\b");
}

#[test]
fn flags_i_m_s_x_map_through() {
    assert_eq!(regex_token("let re = /ab/imsx;").1, "imsx");
    assert_eq!(regex_token("let re = /ab/;").1, "");
}

#[test]
fn g_and_y_flags_are_rejected() {
    for src in ["let re = /ab/g;", "let re = /ab/y;", "let re = /ab/gi;"] {
        let e = frontend::lexer::lex(src).unwrap_err();
        assert_eq!(e.code, diagnostics::Code::E108, "{src}: {e}");
        assert!(e.message.contains("not supported"), "{src}: {}", e.message);
    }
}

#[test]
fn invalid_and_duplicate_flags_are_rejected() {
    let e = frontend::lexer::lex("let re = /ab/q;").unwrap_err();
    assert!(e.message.contains("invalid regex flag"), "{}", e.message);
    let e = frontend::lexer::lex("let re = /ab/ii;").unwrap_err();
    assert!(e.message.contains("duplicate regex flag"), "{}", e.message);
}

#[test]
fn unterminated_and_multiline_literals_are_errors() {
    let e = frontend::lexer::lex("let re = /ab").unwrap_err();
    assert_eq!(e.code, diagnostics::Code::E108);
    assert!(e.message.contains("unterminated regex literal"), "{}", e.message);
    let e = frontend::lexer::lex("let re = /ab\ncd/;").unwrap_err();
    assert!(e.message.contains("unterminated regex literal"), "{}", e.message);
}

#[test]
fn double_slash_stays_a_comment() {
    let d = parse_debug("fn Main(): Int {\n    let x = 1; // not a regex /nope/\n    return x;\n}\n");
    assert!(!d.contains("RegexLit"), "{d}");
}

#[test]
fn desugar_rewrites_to_pattern_compile_with_options() {
    let src = "class Pattern {}\nclass RegexOptions {}\nfn Main(): Int {\n    let re = /ab/i;\n    return 0;\n}\n";
    let mut m = Parser::parse_module(src).expect("parses");
    let diags = frontend::desugar::desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");
    let d = format!("{m:?}");
    assert!(!d.contains("RegexLit"), "{d}");
    assert!(d.contains("compile"), "{d}");
    assert!(d.contains("caseInsensitive"), "{d}");
    assert!(d.contains("ab"), "{d}");
}

#[test]
fn desugar_without_regex_import_names_the_import() {
    let src = "fn Main(): Int {\n    let re = /ab/;\n    return 0;\n}\n";
    let mut m = Parser::parse_module(src).expect("parses");
    let diags = frontend::desugar::desugar(&mut m);
    assert!(
        diags.iter().any(|d| d.message.contains("@std/regex")),
        "{diags:?}"
    );
}

#[test]
fn literal_syntax_invalid_pattern_is_e125() {
    let src = "fn Main(): Int {\n    let re = /(a/;\n    return 0;\n}\n";
    let m = Parser::parse_module(src).expect("parses");
    let errs: Vec<_> = semantic::check(&m)
        .into_iter()
        .filter(|d| d.code == diagnostics::Code::E125)
        .collect();
    assert_eq!(errs.len(), 1, "{errs:?}");
    let start = src.find("/(a/").expect("literal") as u32;
    let span = errs[0].span.expect("span");
    assert_eq!(span.start, start);
}

#[test]
fn fmt_and_minify_round_trip_literals_and_division() {
    let src = "import { Pattern } from \"@std/regex\";\nfn F(s: String, a: Int, b: Int, c: Int): Int {\n    let re = /a[/]b\\/c/i;\n    let label = \"m=${/(?<y>\\d{4})-/.search(\"2026-01\") != null}\";\n    if (/^\\d+$/.isMatch(s)) {\n        return a / b / c + label.length();\n    }\n    return re.source().length();\n}\n";
    let once = frontend::fmt::format_source(src).expect("formats");
    let twice = frontend::fmt::format_source(&once).expect("reformats");
    assert_eq!(once, twice, "formatter not idempotent:\n{once}");
    assert!(once.contains("/a[/]b\\/c/i"), "{once}");
    assert!(once.contains("${/(?<y>\\d{4})-/.search(\"2026-01\") != null}"), "{once}");
    assert!(once.contains("/^\\d+$/.isMatch(s)"), "{once}");
    assert!(once.contains("a / b / c"), "{once}");
    let min = frontend::minify::minify_source(&once).expect("minifies");
    assert!(min.contains("/a[/]b\\/c/i"), "{min}");
    assert!(min.contains("/^\\d+$/.isMatch(s)"), "{min}");
    let before: Vec<String> = frontend::lexer::lex(&once)
        .unwrap()
        .iter()
        .map(|t| format!("{:?}", t.kind))
        .collect();
    let after: Vec<String> = frontend::lexer::lex(&min)
        .unwrap()
        .iter()
        .map(|t| format!("{:?}", t.kind))
        .collect();
    assert_eq!(before, after, "minify changed tokens:\n{once}\n{min}");
}

#[test]
fn literal_text_skips_e125() {
    let src = "import { Pattern } from \"@std/regex\";\n\
        fn Main(): Int {\n\
        let p = Pattern.literalText(\"[unclosed\");\n\
        return 0;\n\
        }\n";
    assert!(e125(src).is_empty());
}
