use frontend::ast::{Block, Decl, Expr, FnBody, Stmt};
use frontend::parser::Parser;

fn parse(src: &str) -> frontend::ast::Module {
    Parser::parse_module(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn fn_block(m: &frontend::ast::Module) -> &Block {
    let f = m
        .decls
        .iter()
        .find_map(|d| match &d.node {
            Decl::Fn(f) if &*f.name == "F" => Some(f),
            _ => None,
        })
        .expect("fn F");
    match &f.body {
        FnBody::Block(b) => b,
        FnBody::Expr(_) => panic!("block body"),
    }
}

fn arena_blocks_in_block<'a>(b: &'a Block, out: &mut Vec<(&'a frontend::ast::Spanned<Expr>, &'a Block)>) {
    for s in &b.stmts {
        arena_blocks_in_stmt(&s.node, out);
    }
}

fn arena_blocks_in_stmt<'a>(s: &'a Stmt, out: &mut Vec<(&'a frontend::ast::Spanned<Expr>, &'a Block)>) {
    match s {
        Stmt::ArenaBlock { arena, body } => {
            out.push((arena, body));
            arena_blocks_in_block(body, out);
        }
        Stmt::If { then, otherwise, .. } => {
            arena_blocks_in_block(then, out);
            if let Some(frontend::ast::Else::Block(b)) = otherwise {
                arena_blocks_in_block(b, out);
            }
        }
        Stmt::For { body, .. }
        | Stmt::While { body, .. }
        | Stmt::DoWhile { body, .. }
        | Stmt::Defer(body)
        | Stmt::UnsafeBlock(body)
        | Stmt::Slot { body, .. } => arena_blocks_in_block(body, out),
        Stmt::Guard { otherwise, .. } => arena_blocks_in_block(otherwise, out),
        Stmt::Try { body, catch, finally } => {
            arena_blocks_in_block(body, out);
            if let Some((_, b)) = catch {
                arena_blocks_in_block(b, out);
            }
            if let Some(b) = finally {
                arena_blocks_in_block(b, out);
            }
        }
        _ => {}
    }
}

fn arena_blocks(m: &frontend::ast::Module) -> Vec<(&frontend::ast::Spanned<Expr>, &Block)> {
    let mut out = Vec::new();
    arena_blocks_in_block(fn_block(m), &mut out);
    out
}

#[test]
fn parses_arena_block_with_new_expr() {
    let m = parse(
        "fn F(): Int { arena new FrameArena(4096) { let x = 1 } return 0 }",
    );
    let found = arena_blocks(&m);
    assert_eq!(found.len(), 1);
    let (arena, body) = found[0];
    assert!(
        matches!(&arena.node, Expr::New { target, .. } if &**target == "FrameArena"),
        "{arena:?}"
    );
    assert_eq!(body.stmts.len(), 1);
}

#[test]
fn parses_arena_block_with_variable_expr() {
    let m = parse(
        "fn F(a: FrameArena): Int { arena a { let x = 1 } return 0 }",
    );
    let found = arena_blocks(&m);
    assert_eq!(found.len(), 1);
    assert!(matches!(&found[0].0.node, Expr::Ident(n) if &**n == "a"));
}

#[test]
fn parses_nested_arena_blocks() {
    let m = parse(
        "fn F(): Int { arena new FrameArena(4096) { arena new FrameArena(1024) { let x = 1 } } return 0 }",
    );
    assert_eq!(arena_blocks(&m).len(), 2);
}

#[test]
fn arena_as_identifier_still_parses() {
    for src in [
        "fn F(): Int { let arena = 5; arena = 6; return arena }",
        "fn F(arena: Int): Int { return arena }",
        "fn G(): Int { return 1 } fn F(): Int { let arena = G; arena(); return 0 }",
        "class C { fn foo(): Int { return 1 } } fn F(arena: C): Int { arena.foo(); return 0 }",
        "fn F(): Int { let arena = 5; let y = arena + 1; return y }",
    ] {
        let m = parse(src);
        assert_eq!(arena_blocks(&m).len(), 0, "{src}");
    }
}

#[test]
fn arena_block_missing_brace_is_an_error() {
    let e = Parser::parse_module("fn F(): Int { arena new FrameArena(4096) return 0 }")
        .expect_err("missing brace must fail");
    assert_eq!(e.code.as_str(), "E108", "{e}");
    assert!(e.message.contains("expected `{`"), "{e}");
}

fn e108s(src: &str) -> Vec<diagnostics::Diagnostic> {
    let m = parse(src);
    frontend::semantic::check(&m)
        .into_iter()
        .filter(|d| d.code.as_str() == "E108")
        .collect()
}

#[test]
fn arena_block_accepts_imported_frame_arena() {
    for src in [
        "import { FrameArena } from \"@std/alloc\";\nfn F(): Int { arena new FrameArena(4096) { let x = 1 } return 0 }",
        "import { FrameArena } from \"@std/alloc\";\nfn F(): Int { let a = new FrameArena(4096); arena a { let x = 1 } return 0 }",
        "import { FrameArena } from \"@std/alloc\";\nfn F(a: FrameArena): Int { arena a { let x = 1 } return 0 }",
    ] {
        let errs = e108s(src);
        assert!(errs.is_empty(), "{src}: {errs:?}");
    }
}

#[test]
fn arena_block_rejects_wrong_type() {
    let errs = e108s("fn F(): Int { arena 5 { let x = 1 } return 0 }");
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].message.contains("`FrameArena`"), "{errs:?}");
    assert!(errs[0].message.contains("`Int`"), "{errs:?}");

    let errs = e108s("fn F(): Int { let n = 5; arena n { let x = 1 } return 0 }");
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].message.contains("`Int`"), "{errs:?}");
}

#[test]
fn arena_block_without_import_hints_at_std_alloc() {
    let errs = e108s("fn F(): Int { arena new FrameArena(4096) { let x = 1 } return 0 }");
    assert_eq!(errs.len(), 1, "{errs:?}");
    let hint = errs[0].hint.as_deref().unwrap_or_default();
    assert!(hint.contains("@std/alloc"), "{hint}");
    assert!(hint.contains("FrameArena"), "{hint}");
}

#[test]
fn arena_block_body_is_an_ordinary_scope() {
    let m = parse(
        "import { FrameArena } from \"@std/alloc\";\nfn F(): Int { arena new FrameArena(4096) { let y = 1 } return y }",
    );
    let diags = frontend::semantic::check(&m);
    assert!(
        diags
            .iter()
            .any(|d| d.code.as_str() == "E303" && d.message.contains("`y`")),
        "{diags:?}"
    );
}

#[test]
fn arena_block_fmt_and_minify_round_trip() {
    let src = "fn F(): Int {\n    arena new FrameArena(4096) {\n        arena new FrameArena(1024) {\n            let x = 1\n        }\n    }\n    return 0\n}\n";
    let formatted = frontend::fmt::format_source(src).unwrap();
    assert_eq!(formatted, src);
    let again = frontend::fmt::format_source(&formatted).unwrap();
    assert_eq!(again, formatted);
    assert_eq!(arena_blocks(&parse(&formatted)).len(), 2);

    let min = frontend::minify::minify_source(&formatted).unwrap();
    assert!(min.contains("arena new FrameArena(4096)"), "{min}");
    assert_eq!(arena_blocks(&parse(&min)).len(), 2);
}

fn module_has_await_expr(m: &frontend::ast::Module) -> bool {
    fn expr_has(e: &Expr) -> bool {
        match e {
            Expr::Await(_) => true,
            Expr::Binary { lhs, rhs, .. } => expr_has(&lhs.node) || expr_has(&rhs.node),
            Expr::Call { callee, args, trailing, .. } => {
                expr_has(&callee.node)
                    || args.iter().any(|a| expr_has(&a.value.node))
                    || trailing.as_ref().is_some_and(|b| b.stmts.iter().any(|s| stmt_has(&s.node)))
            }
            Expr::Member { base, .. } => expr_has(&base.node),
            Expr::Index { base, index } => expr_has(&base.node) || expr_has(&index.node),
            Expr::Unary { rhs, .. } => expr_has(&rhs.node),
            Expr::Coalesce { lhs, rhs } => expr_has(&lhs.node) || expr_has(&rhs.node),
            _ => false,
        }
    }
    fn stmt_has(s: &Stmt) -> bool {
        match s {
            Stmt::Var { value, .. } | Stmt::Assign { value, .. } => expr_has(&value.node),
            Stmt::Expr(e) | Stmt::Assert(e) | Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => expr_has(&e.node),
            Stmt::ArenaBlock { arena, body } => {
                expr_has(&arena.node) || body.stmts.iter().any(|x| stmt_has(&x.node))
            }
            Stmt::If { cond, then, otherwise } => {
                let c = match cond {
                    frontend::ast::IfCond::Expr(e) => expr_has(&e.node),
                    frontend::ast::IfCond::Let { value, .. } => expr_has(&value.node),
                };
                c || then.stmts.iter().any(|x| stmt_has(&x.node))
                    || otherwise.as_ref().map(|o| match o {
                        frontend::ast::Else::Block(b) => b.stmts.iter().any(|x| stmt_has(&x.node)),
                        frontend::ast::Else::If(s) => stmt_has(&s.node),
                    }).unwrap_or(false)
            }
            Stmt::Defer(b) | Stmt::UnsafeBlock(b) => b.stmts.iter().any(|x| stmt_has(&x.node)),
            _ => false,
        }
    }
    m.decls.iter().any(|d| match &d.node {
        Decl::Fn(f) => match &f.body {
            FnBody::Block(b) => b.stmts.iter().any(|s| stmt_has(&s.node)),
            FnBody::Expr(e) => expr_has(&e.node),
        },
        Decl::Class { members, .. } => members.iter().any(|mm| match &mm.node {
            frontend::ast::ClassMember::Method(f) => match &f.body {
                FnBody::Block(b) => b.stmts.iter().any(|s| stmt_has(&s.node)),
                FnBody::Expr(e) => expr_has(&e.node),
            },
            frontend::ast::ClassMember::Init { body, .. } => body.stmts.iter().any(|s| stmt_has(&s.node)),
            _ => false,
        }),
        _ => false,
    })
}

#[test]
fn await_inside_arena_block_expands_away() {
    let src = "import { FrameArena } from \"@std/alloc\";\nasync fn later(): Int { return 41; }\nasync fn F(): Int { arena new FrameArena(4096) { let x = await later(); return x + 1; } return 0; }\n";
    let mut m = parse(src);
    let diags = frontend::desugar::desugar(&mut m);
    assert!(diags.iter().all(|d| d.code.is_warning()), "{diags:?}");
    assert!(!module_has_await_expr(&m), "await inside arena block must be expanded");
    let sem = frontend::semantic::check(&m);
    assert!(
        sem.iter().all(|d| d.code.is_warning()),
        "expanded await-in-arena must check clean: {sem:?}"
    );
}

#[test]
fn arena_identifier_fmt_round_trip() {
    let src = "fn F(): Int {\n    let arena = 5\n    arena = 6\n    return arena\n}\n";
    let formatted = frontend::fmt::format_source(src).unwrap();
    assert_eq!(formatted, src);
    assert_eq!(arena_blocks(&parse(&formatted)).len(), 0);
}
