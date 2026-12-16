use diagnostics::Code;
use frontend::ast::{Decl, Type};
use frontend::check::check_source;
use frontend::parser::Parser;

fn parse(src: &str) -> frontend::ast::Module {
    Parser::parse_module(src).unwrap_or_else(|e| panic!("{e}"))
}

fn codes(src: &str) -> Vec<Code> {
    match check_source(src) {
        Ok(_) => Vec::new(),
        Err(errs) => errs.iter().map(|d| d.code).collect(),
    }
}

fn has(src: &str, code: Code) -> bool {
    codes(src).contains(&code)
}

#[test]
fn union_parse_param_position() {
    let m = parse("fn f(x: Int | String): Int { return 0; }\nfn Main(): Int { return 0; }\n");
    let Decl::Fn(f) = &m.decls[0].node else { panic!("expected fn") };
    let ty = f.params[0].ty.as_ref().unwrap();
    assert_eq!(ty.union.len(), 2, "{ty:?}");
    assert_eq!(ty.union[0].path, vec![std::sync::Arc::from("Int")]);
    assert_eq!(ty.union[1].path, vec![std::sync::Arc::from("String")]);
}

#[test]
fn union_parse_return_position() {
    let m = parse("fn f(): Int | String { return 1; }\nfn Main(): Int { return 0; }\n");
    let Decl::Fn(f) = &m.decls[0].node else { panic!("expected fn") };
    let ty = f.ret.as_ref().unwrap();
    assert_eq!(ty.union.len(), 2, "{ty:?}");
}

#[test]
fn union_parse_let_position() {
    let m = parse("fn Main(): Int { let x: Int | Bool = true; return 0; }\n");
    let got = codes("fn Main(): Int { let x: Int | Bool = true; return 0; }\n");
    assert!(got.is_empty(), "{got:?}");
    assert!(!m.decls.is_empty());
}

#[test]
fn union_parse_field_position() {
    let src = "class Cfg {\n    let v: String | Int = 3;\n}\nfn Main(): Int { return 0; }\n";
    let m = parse(src);
    assert!(codes(src).is_empty(), "{:?}", codes(src));
    assert!(!m.decls.is_empty());
}

#[test]
fn union_expr_bitwise_or_unchanged() {
    let src = "fn Main(): Int { let a = 2; let b = 3; return a | b; }\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
    let m = parse(src);
}

#[test]
fn union_parse_parenthesized_members() {
    let m = parse("fn f(x: (Int | String) | Bool): Int { return 0; }\nfn Main(): Int { return 0; }\n");
    let Decl::Fn(f) = &m.decls[0].node else { panic!("expected fn") };
    let ty = f.params[0].ty.as_ref().unwrap();
    assert_eq!(ty.union.len(), 2, "{ty:?}");
    assert_eq!(ty.union[0].union.len(), 2, "{ty:?}");
}

#[test]
fn union_same_shape_dedupes_to_one_decl() {
    let mut m = parse(
        "fn f(x: Int | String): Int { return 0; }\nfn g(y: Int | String): Int { return 1; }\nfn Main(): Int { return 0; }\n",
    );
    let diags = frontend::desugar::desugar(&mut m);
    assert!(diags.iter().all(|d| d.code.is_warning()), "{diags:?}");
    let unions: Vec<&std::sync::Arc<str>> = m
        .decls
        .iter()
        .filter_map(|d| match &d.node {
            Decl::Enum { name, .. } if name.starts_with("__rnx_union_") => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(unions.len(), 1, "{unions:?}");
}

#[test]
fn union_member_assignment_coerces() {
    let src = "fn Main(): Int {\n    let x: Int | String = 42;\n    x = \"hi\";\n    let y: Int | String = \"s\";\n    y = 7;\n    return 0;\n}\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn union_non_member_assignment_errors() {
    let src = "fn Main(): Int {\n    let x: Int | String = 42;\n    x = true;\n    return 0;\n}\n";
    assert!(has(src, Code::E205), "{:?}", codes(src));
}

#[test]
fn union_return_member_coerces() {
    let src = "fn pick(): Int | String {\n    return 9;\n}\nfn Main(): Int { return 0; }\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn union_switch_complete_narrows() {
    let src = "fn show(x: Int | String): Int {\n    switch x {\n    case .Int(n): let y: Int = n; return y;\n    case .String(s): return s.length;\n    }\n}\nfn Main(): Int { return show(1); }\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn union_is_narrowing_semantic() {
    let src = "fn show(x: Int | String): Int {\n    if x is Int { return x + 1; }\n    if x is String { return x.length; }\n    return 0;\n}\nfn Main(): Int { return show(1); }\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn union_flattens_nested() {
    let mut m = parse("fn f(x: (Int | String) | Bool): Int { return 0; }\nfn Main(): Int { return 0; }\n");
    let _ = frontend::desugar::desugar(&mut m);
    let count = m
        .decls
        .iter()
        .filter(|d| matches!(&d.node, Decl::Enum { name, .. } if name.starts_with("__rnx_union_")))
        .count();
    assert_eq!(count, 1, "{m:?}");
    let enum_decl = m
        .decls
        .iter()
        .find(|d| matches!(&d.node, Decl::Enum { name, .. } if name.starts_with("__rnx_union_")))
        .unwrap();
    if let Decl::Enum { members, .. } = &enum_decl.node {
        assert_eq!(members.len(), 3, "{members:?}");
        let names: Vec<&str> = members.iter().map(|x| &*x.name).collect();
        assert_eq!(names, vec!["Int", "String", "Bool"]);
    } else {
        panic!("expected enum");
    }
}

#[test]
fn union_generic_arg_rejected() {
    let src = "fn f(m: Map<String, Int | String>): Int { return 0; }\nfn Main(): Int { return 0; }\n";
    assert!(has(src, Code::E108), "{:?}", codes(src));
}

#[test]
fn union_generic_decl_rejected() {
    let src = "fn f<T>(x: T | Int): Int { return 0; }\nfn Main(): Int { return 0; }\n";
    assert!(has(src, Code::E108), "{:?}", codes(src));
}

#[test]
fn union_fn_member_rejected() {
    let src = "fn Main(): Int { let f: (fn(Int): Int) | String = \"x\"; return 0; }\n";
    assert!(has(src, Code::E108), "{:?}", codes(src));
}

#[test]
fn union_array_element_type_ok() {
    let src = "fn Main(): Int {\n    let xs: Array<Int | Float> = [1, 2.5];\n    return 0;\n}\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
    let _: Option<Type> = None;
}
