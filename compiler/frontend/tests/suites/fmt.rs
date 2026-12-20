use frontend::parser::Parser;

fn parse(src: &str) -> frontend::ast::Module {
    Parser::parse_module(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn round_trip(src: &str) -> String {
    let once = frontend::fmt::format_source(src).expect("formats");
    let twice = frontend::fmt::format_source(&once).expect("reformats");
    assert_eq!(once, twice, "formatter not idempotent for {src}");
    assert_eq!(
        parse(src).decls.len(),
        parse(&once).decls.len(),
        "decl count drift for {src}: {once}"
    );
    once
}

#[test]
fn exponent_literals_survive_formatting() {
    let src = "fn Main(): Int {\n    let x = 1.7976931348623157e308;\n    let y = 2e3;\n    let z = 1.5E-10;\n    println!(x, y, z);\n    return 0;\n}\n";
    let formatted = round_trip(src);
    for lit in ["1.7976931348623157e308", "2e3", "1.5E-10"] {
        assert!(formatted.contains(lit), "lost literal {lit}: {formatted}");
    }
    assert!(!formatted.contains(" e308"), "{formatted}");
    assert!(!formatted.contains("2 e3"), "{formatted}");
    assert!(!formatted.contains("1.5 E"), "{formatted}");
}

#[test]
fn signed_and_underscored_exponents_survive_formatting() {
    let src = "fn F(): Float {\n    let a = 1e+5;\n    let b = 1.5E-10;\n    let c = 1_0e+1_0;\n    let d = 2E3;\n    return a + b + c + d;\n}\n";
    let formatted = round_trip(src);
    for lit in ["1e+5", "1.5E-10", "1_0e+1_0", "2E3"] {
        assert!(formatted.contains(lit), "lost literal {lit}: {formatted}");
    }
}

#[test]
fn exponent_sign_is_not_split_from_a_binary_expression() {
    let src = "fn F(x: Float): Float {\n    return x - 1.5E-10 + 1e+5;\n}\n";
    let formatted = round_trip(src);
    assert!(formatted.contains("x - 1.5E-10 + 1e+5"), "{formatted}");
}

#[test]
fn hex_and_binary_literals_survive_formatting() {
    let src = "fn F(): Int {\n    let a = 0x1E10;\n    let b = 0xFF;\n    let c = 0b1010;\n    let d = 0B11;\n    return a + b + c + d;\n}\n";
    let formatted = round_trip(src);
    for lit in ["0x1E10", "0xFF", "0b1010", "0B11"] {
        assert!(formatted.contains(lit), "lost literal {lit}: {formatted}");
    }
}

#[test]
fn integer_range_survives_formatting() {
    let src = "fn F(): Int {\n    let total = 0;\n    for i in 1..3 {\n        total = total + i;\n    }\n    return total;\n}\n";
    let formatted = round_trip(src);
    assert!(formatted.contains("1..3"), "{formatted}");
    assert!(!formatted.contains("1. .3"), "{formatted}");
}

#[test]
fn float_member_after_exponent_survives_formatting() {
    let src = "fn F(): Float {\n    let x = 1.5e3.asFast();\n    return x.asStrict();\n}\n";
    let formatted = round_trip(src);
    assert!(formatted.contains("1.5e3.asFast()"), "{formatted}");
}

#[test]
fn int_member_dot_stays_a_member_dot() {
    let formatted = frontend::fmt::format_source("fn F(): Int {\n    return 1.foo;\n}\n").expect("formats");
    assert!(formatted.contains("1.foo"), "{formatted}");
}

#[test]
fn bare_e_without_exponent_digits_stays_split() {
    let formatted = frontend::fmt::format_source("fn F(): Int {\n    return 1e;\n}\n").expect("formats");
    assert!(formatted.contains("1 e"), "{formatted}");
    let lexed = frontend::lexer::lex("1e").expect("lexes");
    assert!(matches!(lexed[0].kind, frontend::token::TokenKind::Int(1)));
    assert!(matches!(lexed[1].kind, frontend::token::TokenKind::Ident(_)));
}
