use crate::scratch;
use frontend::ast::{ArrayElem, Expr, Spanned};
use frontend::desugar::desugar;
use frontend::modules::ModuleGraph;
use frontend::parser::Parser;
use frontend::semantic;

const BOX: &str = "fn Box(title: String = \"\", flag: Bool = false, text: String = \"\", children: Array<String> = []): String {\n    return title + text;\n}\n";
const LEAF: &str = "fn Leaf(): String {\n    return \"leaf\";\n}\n";

fn parse_debug(src: &str) -> String {
    let m = Parser::parse_module(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    format!("{m:?}")
}

fn desugared(src: &str) -> (frontend::ast::Module, Vec<diagnostics::Diagnostic>) {
    let mut m = Parser::parse_module(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    let diags = desugar(&mut m);
    (m, diags)
}

fn semantic_e108(src: &str) -> Vec<diagnostics::Diagnostic> {
    let m = Parser::parse_module(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    semantic::check(&m)
        .into_iter()
        .filter(|d| d.code == diagnostics::Code::E108)
        .collect()
}

fn find_call<'a>(e: &'a Expr, name: &str) -> Option<&'a Vec<frontend::ast::CallArg>> {
    match e {
        Expr::Call { callee, args, .. } => {
            if matches!(&callee.node, Expr::Ident(n) if &**n == name) {
                Some(args)
            } else {
                find_call(&callee.node, name).or_else(|| {
                    args.iter().find_map(|a| find_call(&a.value.node, name))
                })
            }
        }
        Expr::Array(items) => items.iter().find_map(|i| find_call(&i.expr.node, name)),
        _ => None,
    }
}

fn main_return_expr(m: &frontend::ast::Module) -> &Spanned<Expr> {
    for decl in m.decls.iter() {
        if let frontend::ast::Decl::Fn(f) = &decl.node {
            if &*f.name == "Main" {
                if let frontend::ast::FnBody::Block(b) = &f.body {
                    for st in b.stmts.iter() {
                        if let frontend::ast::Stmt::Return(Some(e)) = &st.node {
                            return e;
                        }
                    }
                }
            }
        }
    }
    panic!("no Main return");
}

#[test]
fn element_with_attrs_bare_string_and_expr_parses() {
    let src = format!(
        "{BOX}fn Main(): String {{\n    return <Box title=\"hi\" flag>hello world</Box>;\n}}\n"
    );
    let d = parse_debug(&src);
    assert!(d.contains("Markup"), "{d}");
    assert!(d.contains("hello world"), "{d}");
    assert!(d.contains("title"), "{d}");
    assert!(d.contains("flag"), "{d}");
}

#[test]
fn prose_text_with_apostrophes_and_slashes_parses() {
    let src = "fn Text(text: String = \"\"): String { return text; }\n\
        fn Main(): String {\n    return <Text>don't panic: it's a path/to/thing</Text>;\n}\n";
    let d = parse_debug(src);
    assert!(d.contains("don't panic: it's a path/to/thing"), "{d}");
    let toks = frontend::lexer::lex(src).expect("lexes");
    let texts: Vec<&str> = toks
        .iter()
        .filter_map(|t| match &t.kind {
            frontend::token::TokenKind::MarkupText(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["don't panic: it's a path/to/thing"], "{toks:?}");
}

#[test]
fn self_closing_fragment_and_nested_parse() {
    let src = format!(
        "{BOX}{LEAF}fn Main(): String {{\n    return <Box><Leaf /><><Leaf /><Leaf /></></Box>;\n}}\n"
    );
    let d = parse_debug(&src);
    assert!(d.contains("Markup"), "{d}");
    assert!(d.contains("self_closing: true"), "{d}");
}

#[test]
fn generic_tag_parses() {
    let src = "fn Wrap<T>(text: String = \"\"): String { return text; }\n\
        fn Main(): String {\n    return <Wrap<String> text={\"hi\"} />;\n}\n";
    let d = parse_debug(src);
    assert!(d.contains("Markup"), "{d}");
    assert!(d.contains("String"), "{d}");
}

#[test]
fn markup_in_operand_positions_parses() {
    let src = format!(
        "{BOX}fn Main(ok: Bool): String {{\n    let a = <Box />;\n    let b = [ok ? <Box /> : a];\n    return wrap(<Box text={{\"x\"}} />);\n}}\nfn wrap(s: String): String {{ return s; }}\n"
    );
    let d = parse_debug(&src);
    assert!(d.contains("Markup"), "{d}");
}

#[test]
fn comparison_less_than_is_untouched() {
    let src = "fn F(a: Int, b: Int): Bool {\n    return a < b;\n}\n";
    let d = parse_debug(src);
    assert!(!d.contains("Markup"), "{d}");
    assert!(d.contains("Lt"), "{d}");
}

#[test]
fn mismatched_close_tag_is_e108_at_close_span() {
    let src = format!("{BOX}fn Main(): String {{\n    return <Box></Bxo>;\n}}\n");
    let e = Parser::parse_module(&src).unwrap_err();
    assert_eq!(e.code, diagnostics::Code::E108, "{e:?}");
    let start = src.find("</Bxo>").unwrap() as u32;
    assert_eq!(e.span.expect("span").start, start, "{e:?}");
    assert!(e.message.contains("expected `</Box>`"), "{}", e.message);
    assert!(e.message.contains("mismatched closing tag `</Bxo>`"), "{}", e.message);
}

#[test]
fn unclosed_element_is_e108() {
    let src = format!("{BOX}fn Main(): String {{\n    return <Box>;\n}}\n");
    let e = Parser::parse_module(&src).unwrap_err();
    assert_eq!(e.code, diagnostics::Code::E108, "{e:?}");
    assert!(e.message.contains("unclosed") || e.message.contains("unterminated markup"), "{}", e.message);
}

#[test]
fn desugar_rewrites_to_named_call_with_text_and_bare_flag() {
    let src = format!(
        "{BOX}fn Main(): String {{\n    return <Box title=\"hi\" flag>hello</Box>;\n}}\n"
    );
    let (m, diags) = desugared(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let d = format!("{m:?}");
    assert!(!d.contains("Markup"), "{d}");
    let ret = main_return_expr(&m);
    let args = find_call(&ret.node, "Box").expect("Box call");
    let named: Vec<String> = args
        .iter()
        .map(|a| a.name.as_ref().map(|n| n.to_string()).unwrap_or_default())
        .collect();
    assert_eq!(named, vec!["title", "flag", "text"], "{named:?}");
    assert!(matches!(args[1].value.node, Expr::Bool(true)), "{args:?}");
}

#[test]
fn desugar_children_flatten_fragments() {
    let src = format!(
        "{BOX}{LEAF}fn Main(): String {{\n    return <Box><Leaf /><><Leaf /><Leaf /></></Box>;\n}}\n"
    );
    let (m, diags) = desugared(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let ret = main_return_expr(&m);
    let args = find_call(&ret.node, "Box").expect("Box call");
    let children = args
        .iter()
        .find(|a| a.name.as_ref().is_some_and(|n| &**n == "children"))
        .expect("children arg");
    match &children.value.node {
        Expr::Array(items) => {
            assert_eq!(items.len(), 2, "{items:?}");
            let ArrayElem { spread, expr } = &items[1];
            assert!(spread, "fragment child must spread into the parent array: {items:?}");
            match &expr.node {
                Expr::Array(inner) => assert_eq!(inner.len(), 2, "{inner:?}"),
                other => panic!("fragment child is not an array: {other:?}"),
            }
        }
        other => panic!("children is not an array: {other:?}"),
    }
}

#[test]
fn desugar_expr_child_array_is_spread() {
    let src = format!(
        "{BOX}fn Parts(): Array<String> {{ return [\"a\"]; }}\nfn Main(): String {{\n    return <Box>{{Parts()}}</Box>;\n}}\n"
    );
    let (m, diags) = desugared(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let ret = main_return_expr(&m);
    let args = find_call(&ret.node, "Box").expect("Box call");
    let children = args
        .iter()
        .find(|a| a.name.as_ref().is_some_and(|n| &**n == "children"))
        .expect("children arg");
    match &children.value.node {
        Expr::Array(items) => {
            assert_eq!(items.len(), 1, "{items:?}");
            let ArrayElem { spread, .. } = items[0];
            assert!(spread, "array expr child must spread: {items:?}");
        }
        other => panic!("children is not an array: {other:?}"),
    }
}

#[test]
fn semantic_unknown_tag_names_the_import_fix() {
    let src = "fn Main(): String {\n    return <Nope />;\n}\n";
    let errs = semantic_e108(src);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].message.contains("unknown markup tag"), "{}", errs[0].message);
    let hint = errs[0].hint.clone().unwrap_or_default();
    assert!(hint.contains("import"), "{hint}");
    let start = src.find("Nope").unwrap() as u32;
    assert_eq!(errs[0].span.expect("span").start, start, "{errs:?}");
}

#[test]
fn semantic_unknown_attr_lists_valid_params() {
    let src = format!("{BOX}fn Main(): String {{\n    return <Box bogus={{1}} />;\n}}\n");
    let errs = semantic_e108(&src);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].message.contains("unknown attribute `bogus`"), "{}", errs[0].message);
    assert!(errs[0].message.contains("title"), "{}", errs[0].message);
    assert!(errs[0].message.contains("children"), "{}", errs[0].message);
    let start = src.find("bogus").unwrap() as u32;
    assert_eq!(errs[0].span.expect("span").start, start, "{errs:?}");
}

#[test]
fn semantic_duplicate_attr_is_e108() {
    let src = format!("{BOX}fn Main(): String {{\n    return <Box title=\"a\" title=\"b\" />;\n}}\n");
    let errs = semantic_e108(&src);
    assert!(errs.iter().any(|e| e.message.contains("duplicate attribute")), "{errs:?}");
}

#[test]
fn semantic_text_without_param_and_mixed_children_are_e108() {
    let leafy = "fn Leafy(children: Array<String> = []): String { return \"x\"; }\n";
    let src = format!("{leafy}fn Main(): String {{\n    return <Leafy>hello</Leafy>;\n}}\n");
    let errs = semantic_e108(&src);
    assert!(errs.iter().any(|e| e.message.contains("no `text` parameter")), "{errs:?}");

    let src = format!("{BOX}{LEAF}fn Main(): String {{\n    return <Box>hi<Leaf /></Box>;\n}}\n");
    let errs = semantic_e108(&src);
    assert!(
        errs.iter().any(|e| e.message.contains("wrap the text in <Text>")),
        "{errs:?}"
    );
}

#[test]
fn semantic_leaf_without_children_param_rejects_element_children() {
    let src = format!("{LEAF}fn Main(): String {{\n    return <Leaf><Leaf /></Leaf>;\n}}\n");
    let errs = semantic_e108(&src);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].message.contains("no `children` parameter"), "{}", errs[0].message);
}

#[test]
fn semantic_class_tag_is_e108() {
    let src = "class Widget {\n    let x: Int = 0;\n}\nfn Main(): String {\n    return <Widget />;\n}\n";
    let errs = semantic_e108(src);
    assert!(errs.iter().any(|e| e.message.contains("is a class")), "{errs:?}");
}

#[test]
fn canonical_check_clean_markup_and_single_attr_error() {
    let ok = format!("{BOX}{LEAF}fn Main(): String {{\n    return <Box title=\"t\"><Leaf /></Box>;\n}}\n");
    let (warnings, errors) = frontend::check::check_source_all(&ok);
    assert!(errors.is_empty(), "{warnings:?} {errors:?}");

    let bad = format!("{BOX}fn Main(): String {{\n    return <Box bogus={{1}} />;\n}}\n");
    let (_w, errors) = frontend::check::check_source_all(&bad);
    let attr_errors: Vec<_> = errors
        .iter()
        .filter(|e| e.message.contains("unknown attribute"))
        .collect();
    assert_eq!(attr_errors.len(), 1, "{errors:?}");
}

#[test]
fn fmt_and_minify_round_trip_markup() {
    let src = format!(
        "{BOX}fn F(a: Int, b: Int): String {{\n    let label = <Box title=\"hi\">hello</Box>;\n    if (a < b) {{\n        return label;\n    }}\n    return label;\n}}\n"
    );
    let once = frontend::fmt::format_source(&src).expect("formats");
    let twice = frontend::fmt::format_source(&once).expect("reformats");
    assert_eq!(once, twice, "formatter not idempotent:\n{once}");
    assert!(once.contains("<Box title=\"hi\">hello</Box>"), "{once}");
    assert!(once.contains("a < b"), "{once}");
    let min = frontend::minify::minify_source(&once).expect("minifies");
    assert!(min.contains("<Box title=\"hi\">hello</Box>"), "{min}");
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
fn imported_component_across_files_checks_clean() {
    let dir = scratch::dir("fe-markup-import");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("box.rnx"),
        "fn Box(text: String = \"\", children: Array<String> = []): String {\n    return text;\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.rnx"),
        "import { Box } from \"./box\";\nfn Main(): String {\n    return <Box>hi</Box>;\n}\n",
    )
    .unwrap();
    let g = ModuleGraph::build(&dir.join("main.rnx")).unwrap();
    let mut m = g.resolve_owned().unwrap();
    let diags = desugar(&mut m);
    let errs: Vec<_> = diags
        .into_iter()
        .chain(semantic::check(&m))
        .filter(|d| !d.code.is_warning())
        .collect();
    assert!(errs.is_empty(), "{errs:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn desugar_infer_param_callee_does_not_borrow_fn_return_type() {
    let src = "enum Kind {\n    Alpha,\n    Beta\n    }\n\
        fn kind(): Kind {\n    return .Alpha;\n    }\n\
        fn probe(kind: fn(): Int): Bool {\n    let v = true ? .Alpha : kind();\n    return v == v;\n    }\n";
    let (m, _diags) = desugared(src);
    let d = format!("{m:?}");
    assert!(d.contains("ImplicitMember"), "{d}");
}


