use frontend::desugar::desugar;
use frontend::parser::Parser;
use frontend::semantic::check;

fn parse(src: &str) -> frontend::ast::Module {
    Parser::parse_module(src).unwrap_or_else(|e| panic!("{e}"))
}

fn errors(src: &str) -> Vec<diagnostics::Diagnostic> {
    let mut m = parse(src);
    let _ = desugar(&mut m);
    check(&m).into_iter().filter(|d| !d.code.is_warning()).collect()
}

fn codes(src: &str) -> Vec<String> {
    errors(src).iter().map(|d| d.code.as_str().to_string()).collect()
}

const PRELUDE: &str = "enum Color {\n\
    Red,\n\
    Green,\n\
    Blue\n\
    }\n\
    fn paint(c: Color): Int {\n\
    switch c {\n\
    case .Red: return 1;\n\
    case .Green: return 2;\n\
    case .Blue: return 3;\n\
    }\n\
    }\n";

#[test]
fn implicit_free_fn_arg_is_clean() {
    let got = codes(&format!("{PRELUDE}fn Main(): Int {{\n    return paint(.Green);\n    }}\n"));
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn implicit_method_static_init_args_are_clean() {
    let src = "enum Color {\n\
        Red,\n\
        Green,\n\
        Blue\n\
        }\n\
        fn shade(c: Color): Int {\n\
        switch c {\n\
        case .Red: return 1;\n\
        case .Green: return 2;\n\
        case .Blue: return 3;\n\
        }\n\
        }\n\
        class Canvas {\n\
        let mode: Int = 0;\n\
        fn setMode(c: Color): Int {\n\
        return shade(c);\n\
        }\n\
        static fn withColor(c: Color): Int {\n\
        return shade(c);\n\
        }\n\
        init(c: Color) {\n\
        this.mode = shade(c);\n\
        }\n\
        }\n\
        fn Main(): Int {\n\
        let canvas = new Canvas(.Green);\n\
        canvas.setMode(.Blue);\n\
        Canvas.withColor(.Red);\n\
        return 0;\n\
        }\n";
    let got = codes(src);
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn implicit_payload_variant_arg_is_clean() {
    let src = "enum Outcome {\n\
        Ok(Int),\n\
        Err(String)\n\
        }\n\
        fn show(r: Outcome): Int {\n\
        switch r {\n\
        case .Ok(n): return n;\n\
        case .Err(e): return 0 - 1;\n\
        }\n\
        }\n\
        fn Main(): Int {\n\
        show(.Ok(1));\n\
        show(.Err(\"x\"));\n\
        return 0;\n\
        }\n";
    let got = codes(src);
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn implicit_let_annotation_still_clean() {
    let got = codes(&format!("{PRELUDE}fn Main(): Int {{\n    let a: Color = .Red;\n    return paint(a);\n    }}\n"));
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn unknown_implicit_variant_in_arg_is_e108() {
    let mut m = parse(&format!("{PRELUDE}fn Main(): Int {{\n    return paint(.NonExistent);\n    }}\n"));
    let _ = desugar(&mut m);
    let got = check(&m);
    let hit = got.iter().find(|d| d.code.as_str() == "E108" && d.message.contains("unknown variant"));
    assert!(hit.is_some(), "{got:?}");
    assert!(hit.unwrap().span.is_some(), "{got:?}");
}

fn unknown_variant_hit(src: &str) -> bool {
    let mut m = parse(src);
    let _ = desugar(&mut m);
    let got = check(&m);
    got.iter().any(|d| d.code.as_str() == "E108" && d.message.contains("unknown variant"))
}

#[test]
fn implicit_comparison_operands_are_clean() {
    let got = codes(&format!(
        "{PRELUDE}fn Main(): Int {{\n    let a: Color = .Red;\n    if a == .Green {{\n        return 1;\n        }}\n    if .Blue != a {{\n        return 2;\n        }}\n    return 0;\n    }}\n"
    ));
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn implicit_comparison_unknown_variant_is_e108() {
    let src = format!("{PRELUDE}fn Main(): Int {{\n    let a: Color = .Red;\n    if a == .Nope {{\n        return 1;\n        }}\n    return 0;\n    }}\n");
    assert!(unknown_variant_hit(&src), "{src}");
}

#[test]
fn implicit_payload_comparison_is_clean_and_unknown_is_e108() {
    let prelude = "enum Outcome {\n    Ok(Int),\n    Err(String)\n    }\n";
    let clean = format!("{prelude}fn Main(): Int {{\n    let o: Outcome = .Ok(1);\n    if o == .Err(\"x\") {{\n        return 1;\n        }}\n    return 0;\n    }}\n");
    assert!(codes(&clean).is_empty(), "{:?}", codes(&clean));
    let bad = format!("{prelude}fn Main(): Int {{\n    let o: Outcome = .Ok(1);\n    if o == .Nope(1) {{\n        return 1;\n        }}\n    return 0;\n    }}\n");
    assert!(unknown_variant_hit(&bad), "{bad}");
}

#[test]
fn implicit_return_is_clean_and_unknown_is_e108() {
    let prelude = "enum Outcome {\n    Ok(Int),\n    Err(String)\n    }\n";
    let clean = format!("{prelude}fn make(): Outcome {{\n    return .Err(\"x\");\n    }}\nfn Main(): Int {{\n    return 0;\n    }}\n");
    assert!(codes(&clean).is_empty(), "{:?}", codes(&clean));
    let unit = format!("{PRELUDE}fn pick(): Color {{\n    return .Green;\n    }}\nfn Main(): Int {{\n    return 0;\n    }}\n");
    assert!(codes(&unit).is_empty(), "{:?}", codes(&unit));
    let bad = format!("{prelude}fn make(): Outcome {{\n    return .Nope(1);\n    }}\nfn Main(): Int {{\n    return 0;\n    }}\n");
    assert!(unknown_variant_hit(&bad), "{bad}");
}

#[test]
fn implicit_assign_is_clean_and_unknown_is_e108() {
    let clean = format!("{PRELUDE}fn Main(): Int {{\n    let a: Color = .Red;\n    a = .Green;\n    return paint(a);\n    }}\n");
    assert!(codes(&clean).is_empty(), "{:?}", codes(&clean));
    let bad = format!("{PRELUDE}fn Main(): Int {{\n    let a: Color = .Red;\n    a = .Nope;\n    return 0;\n    }}\n");
    assert!(unknown_variant_hit(&bad), "{bad}");
}

#[test]
fn implicit_field_assign_and_init_are_clean_and_unknown_is_e108() {
    let clean = "enum Color {\n    Red,\n    Green,\n    Blue\n    }\n    class Canvas {\n    let mode: Color;\n    init() {\n    this.mode = .Green;\n    }\n    }\n    fn Main(): Int {\n    return 0;\n    }\n";
    assert!(codes(clean).is_empty(), "{:?}", codes(clean));
    let bad = "enum Color {\n    Red,\n    Green,\n    Blue\n    }\n    class Canvas {\n    let mode: Color;\n    init() {\n    this.mode = .Nope;\n    }\n    }\n    fn Main(): Int {\n    return 0;\n    }\n";
    assert!(unknown_variant_hit(bad), "{bad}");
    let init_clean = "enum Color {\n    Red,\n    Green,\n    Blue\n    }\n    class Canvas {\n    let mode: Color = .Blue;\n    }\n    fn Main(): Int {\n    return 0;\n    }\n";
    assert!(codes(init_clean).is_empty(), "{:?}", codes(init_clean));
    let init_bad = "enum Color {\n    Red,\n    Green,\n    Blue\n    }\n    class Canvas {\n    let mode: Color = .Nope;\n    }\n    fn Main(): Int {\n    return 0;\n    }\n";
    assert!(unknown_variant_hit(init_bad), "{init_bad}");
}

#[test]
fn implicit_array_elements_are_clean_and_unknown_is_e108() {
    let clean = format!("{PRELUDE}fn Main(): Int {{\n    let xs: Array<Color> = [.Red, .Green];\n    return xs.length();\n    }}\n");
    assert!(codes(&clean).is_empty(), "{:?}", codes(&clean));
    let bad = format!("{PRELUDE}fn Main(): Int {{\n    let xs: Array<Color> = [.Red, .Nope];\n    return 0;\n    }}\n");
    assert!(unknown_variant_hit(&bad), "{bad}");
}

#[test]
fn implicit_ternary_branches_are_clean_and_unknown_is_e108() {
    let clean = format!("{PRELUDE}fn Main(): Int {{\n    let a: Color = true ? .Red : .Green;\n    return paint(a);\n    }}\n");
    assert!(codes(&clean).is_empty(), "{:?}", codes(&clean));
    let bad = format!("{PRELUDE}fn Main(): Int {{\n    let a: Color = true ? .Red : .Nope;\n    return 0;\n    }}\n");
    assert!(unknown_variant_hit(&bad), "{bad}");
    let sibling = format!("{PRELUDE}fn Main(): Int {{\n    let a = true ? Color.Blue : .Green;\n    return paint(a);\n    }}\n");
    assert!(codes(&sibling).is_empty(), "{:?}", codes(&sibling));
}

#[test]
fn implicit_nested_payload_shorthand_is_clean_and_unknown_is_e108() {
    let prelude = "enum Inner {\n    A,\n    B\n    }\n    enum Outer {\n    Wrap(Inner),\n    Empty\n    }\n    fn show(o: Outer): Int {\n    switch o {\n    case .Wrap(i): return 1;\n    case .Empty: return 0;\n    }\n    }\n";
    let clean = format!("{prelude}fn Main(): Int {{\n    return show(.Wrap(.A));\n    }}\n");
    assert!(codes(&clean).is_empty(), "{:?}", codes(&clean));
    let qualified = format!("{prelude}fn Main(): Int {{\n    return show(Outer.Wrap(.B));\n    }}\n");
    assert!(codes(&qualified).is_empty(), "{:?}", codes(&qualified));
    let bad = format!("{prelude}fn Main(): Int {{\n    return show(.Wrap(.Nope));\n    }}\n");
    assert!(unknown_variant_hit(&bad), "{bad}");
}

#[test]
fn implicit_without_context_stays_semantically_clean() {
    let got = codes("enum Color {\n    Red,\n    Green\n    }\nfn Main(): Int {\n    let x = .Green;\n    return 0;\n    }\n");
    assert!(got.is_empty(), "{got:?}");
}
