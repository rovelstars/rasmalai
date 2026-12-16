use crate::scratch;

use frontend::ast::Decl;
use frontend::desugar::desugar;
use frontend::modules::{ModuleFile, ModuleGraph, ModuleKind};
use frontend::parser::Parser;

fn parse(src: &str) -> frontend::ast::Module {
    Parser::parse_module(src).unwrap_or_else(|e| panic!("{e}"))
}

fn shared(src: &str) -> std::sync::Arc<frontend::ast::Module> {
    std::sync::Arc::new(parse(src))
}

fn has_async_main(m: &frontend::ast::Module) -> bool {
    m.decls.iter().any(|d| match &d.node {
        Decl::Fn(f) => &*f.name == "Main" || &*f.name == "main" || &*f.name == "__Main_async",
        _ => false,
    })
}

#[test]
fn top_level_statements_parse_as_decls() {
    let m = parse("let a = 10;\nprintln!(a);\n");
    assert_eq!(m.decls.len(), 2);
    assert!(m.decls.iter().all(|d| matches!(&d.node, Decl::Stmt(_))));
}

#[test]
fn top_level_await_parses() {
    let m = parse("let data = await Promise.resolve(42);\nprintln!(data);\n");
    assert_eq!(m.decls.len(), 2);
}

#[test]
fn desugar_synthesizes_sync_main_without_await() {
    let mut m = parse("let a = 10;\nlet b = 20;\nprintln!(a + b);\n");
    let diags = desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");
    assert!(has_async_main(&m));
    assert!(!m.decls.iter().any(|d| matches!(&d.node, Decl::Stmt(_))));
    assert!(m.decls.iter().any(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "Main" && !f.is_async)));
    assert!(!m.decls.iter().any(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "__Main_async")));
}

#[test]
fn desugar_top_await_has_no_e109() {
    let mut m = parse("let data = await Promise.resolve(42);\nprintln!(data);\n");
    let diags = desugar(&mut m);
    assert!(!diags.iter().any(|d| d.code.as_str() == "E109"), "{diags:?}");
    assert!(has_async_main(&m));
}

#[test]
fn desugar_keeps_top_return_and_appends_default() {
    let mut m = parse("println!(1);\nreturn 7;\n");
    let diags = desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");
    let f = m.decls.iter().find_map(|d| match &d.node {
        Decl::Fn(f) if &*f.name == "Main" => Some(f),
        _ => None,
    }).expect("synthesized sync Main");
    assert!(!f.is_async);
    let body = match &f.body {
        frontend::ast::FnBody::Block(b) => b,
        _ => panic!("block"),
    };
    assert!(matches!(body.stmts.last().map(|s| &s.node), Some(frontend::ast::Stmt::Return(_))));
}

#[test]
fn desugar_top_await_synthesizes_async_main() {
    let mut m = parse("let data = await Promise.resolve(42);\nprintln!(data);\n");
    let diags = desugar(&mut m);
    assert!(!diags.iter().any(|d| d.code.as_str() == "E109"), "{diags:?}");
    let f = m.decls.iter().find_map(|d| match &d.node {
        Decl::Fn(f) if &*f.name == "__Main_async" => Some(f),
        _ => None,
    }).expect("expanded __Main_async for await script");
    let body = match &f.body {
        frontend::ast::FnBody::Block(b) => b,
        _ => panic!("block"),
    };
    assert!(matches!(body.stmts.last().map(|s| &s.node), Some(frontend::ast::Stmt::Return(_))));
}

#[test]
fn desugar_sync_closure_await_stays_sync_main() {
    // Await quarantined inside a sync closure is that closure's own error;
    // it must not drag the top-level script into the async path.
    let mut m = parse("let f = () => 1;\nprintln!(f());\n");
    let diags = desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");
    assert!(m.decls.iter().any(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "Main" && !f.is_async)));
    assert!(!m.decls.iter().any(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "__Main_async")));
}

#[test]
fn desugar_no_main_no_top_leaves_module_alone() {
    let mut m = parse("fn helper(): Int {\n    return 1;\n}\n");
    let diags = desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");
    assert!(!has_async_main(&m));
}

#[test]
fn explicit_main_plus_top_level_is_e108() {
    let mut m = parse("println!(1);\nfn Main(): Int {\n    return 0;\n}\n");
    let diags = desugar(&mut m);
    assert!(diags.iter().any(|d| d.code.as_str() == "E108"), "{diags:?}");
}

#[test]
fn imported_imperative_statement_is_e112() {
    let dir = crate::scratch::dir("tl-e112");
    let root = dir.join("main.rnx");
    let helper = dir.join("helpers.rnx");
    let g = ModuleGraph {
        root: root.clone(),
        files: vec![
            ModuleFile {
                path: root,
                key: String::new(),
                kind: ModuleKind::Entry,
                module: shared("import { helper } from \"./helpers\";\nfn Main(): Int {\n    return helper();\n}\n"),
            },
            ModuleFile {
                path: helper,
                key: "helpers".to_string(),
                kind: ModuleKind::Imported,
                module: shared("fn helper(): Int {\n    return 1;\n}\nprintln!(\"leak\");\n"),
            },
        ],
    };
    let err = g.resolve().expect_err("expected E112");
    assert_eq!(err.code.as_str(), "E112");
}

#[test]
fn imported_top_await_is_e112_not_e109() {
    let dir = crate::scratch::dir("tl-e112a");
    let root = dir.join("main.rnx");
    let helper = dir.join("helpers.rnx");
    let g = ModuleGraph {
        root: root.clone(),
        files: vec![
            ModuleFile {
                path: root,
                key: String::new(),
                kind: ModuleKind::Entry,
                module: shared("import { get } from \"./helpers\";\nfn Main(): Int {\n    return get();\n}\n"),
            },
            ModuleFile {
                path: helper,
                key: "helpers".to_string(),
                kind: ModuleKind::Imported,
                module: shared("fn get(): Int {\n    return 1;\n}\nlet d = await Promise.resolve(1);\n"),
            },
        ],
    };
    let err = g.resolve().expect_err("expected E112");
    assert_eq!(err.code.as_str(), "E112");
}

#[test]
fn imported_let_binding_is_e112() {
    let dir = crate::scratch::dir("tl-e112b");
    let root = dir.join("main.rnx");
    let helper = dir.join("helpers.rnx");
    let g = ModuleGraph {
        root: root.clone(),
        files: vec![
            ModuleFile {
                path: root,
                key: String::new(),
                kind: ModuleKind::Entry,
                module: shared("fn Main(): Int {\n    return 0;\n}\n"),
            },
            ModuleFile {
                path: helper,
                key: "helpers".to_string(),
                kind: ModuleKind::Imported,
                module: shared("let x = 1 + 2;\n"),
            },
        ],
    };
    let err = g.resolve().expect_err("expected E112");
    assert_eq!(err.code.as_str(), "E112");
}

fn write_tree(tag: &str, files: &[(&str, &str)]) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir(&format!("tl-{tag}"));
    for (name, src) in files {
        std::fs::write(dir.join(name), src).unwrap();
    }
    dir
}

#[test]
fn valid_declarative_import_resolves() {
    let dir = write_tree(
        "decl",
        &[
            ("helpers.rnx", "class Foo {\n    let x: Int;\n    init(x: Int) {\n        this.x = x;\n    }\n}\n\nfn bar(): Int {\n    return 41;\n}\n\nconst MAX = 100;\n"),
            ("main.rnx", "import { bar } from \"./helpers\";\n\nfn Main(): Int {\n    println!(bar());\n    return 0;\n}\n"),
        ],
    );
    let g = ModuleGraph::build(&dir.join("main.rnx")).unwrap_or_else(|e| panic!("{e:?}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let diags = desugar(&mut m);
    assert!(!diags.iter().any(|d| d.code.as_str() == "E112"), "{diags:?}");
}

#[test]
fn entry_top_level_survives_build() {
    let dir = write_tree("entry", &[("main.rnx", "let a = 10;\nprintln!(a);\n")]);
    let g = ModuleGraph::build(&dir.join("main.rnx")).unwrap_or_else(|e| panic!("{e:?}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let diags = desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");
    assert!(has_async_main(&m));
}

fn merged(src: &str) -> frontend::ast::Module {
    ModuleGraph::from_source(src).unwrap_or_else(|e| panic!("{e}"))
}

fn contains_rnx_host_new(m: &frontend::ast::Module, target: &str) -> bool {
    fn expr(e: &frontend::ast::Expr, target: &str) -> bool {
        match e {
            frontend::ast::Expr::New { target: t, .. } => &**t == target,
            _ => false,
        }
    }
    fn ex(e: &frontend::ast::Spanned<frontend::ast::Expr>, target: &str) -> bool {
        expr(&e.node, target)
            || match &e.node {
                frontend::ast::Expr::Member { base, .. } => ex(base, target),
                frontend::ast::Expr::Call { callee, args, .. } => {
                    ex(callee, target) || args.iter().any(|a| ex(&a.value, target))
                }
                frontend::ast::Expr::Array(items) => items.iter().any(|a| ex(&a.expr, target)),
                frontend::ast::Expr::Macro { args, .. } => args.iter().any(|a| ex(a, target)),
                _ => false,
            }
    }
    m.decls.iter().any(|d| match &d.node {
        Decl::Fn(f) => match &f.body {
            frontend::ast::FnBody::Block(b) => b.stmts.iter().any(|s| match &s.node {
                frontend::ast::Stmt::Expr(e) => ex(e, target),
                _ => false,
            }),
            _ => false,
        },
        Decl::Stmt(s) => matches!(&s.node, frontend::ast::Stmt::Expr(e) if ex(e, target)),
        _ => false,
    })
}

#[test]
fn ambient_rnx_rewrites_to_host_new() {
    let m = merged("fn Main(): Int {\n    println!(rnx.version);\n    return 0;\n}\n");
    let target = frontend::prelude::canonical_path("RnxHost").expect("prelude provides RnxHost");
    assert!(contains_rnx_host_new(&m, &target));
}

#[test]
fn shadowed_rnx_keeps_user_binding() {
    let m = merged("fn Main(): Int {\n    let rnx = 5;\n    println!(rnx);\n    return 0;\n}\n");
    let target = frontend::prelude::canonical_path("RnxHost").expect("prelude provides RnxHost");
    assert!(!contains_rnx_host_new(&m, &target));
}
