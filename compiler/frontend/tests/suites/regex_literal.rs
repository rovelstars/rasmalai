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

#[test]
fn literal_text_skips_e125() {
    let src = "import { Pattern } from \"@std/regex\";\n\
        fn Main(): Int {\n\
        let p = Pattern.literalText(\"[unclosed\");\n\
        return 0;\n\
        }\n";
    assert!(e125(src).is_empty());
}
