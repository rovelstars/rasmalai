use frontend::ast::{Block, Decl, Expr, FnBody, Module, Spanned, Stmt};
use frontend::desugar::desugar;
use frontend::parser::Parser;

fn parse(src: &str) -> Module {
    Parser::parse_module(src).unwrap_or_else(|e| panic!("{e}"))
}

fn member_field(e: &Expr) -> Option<&str> {
    match e {
        Expr::Member { field, .. } => Some(field),
        _ => None,
    }
}

fn bad_expr(e: &Expr) -> bool {
    match e {
        Expr::Call { callee, args, trailing, .. } => {
            member_field(&callee.node) == Some("wait")
                || member_field(&callee.node) == Some("spawn")
                || bad_expr(&callee.node)
                || args.iter().any(|a| bad_expr(&a.value.node))
                || trailing.as_ref().map(bad_block).unwrap_or(false)
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Coalesce { lhs, rhs } => {
            bad_expr(&lhs.node) || bad_expr(&rhs.node)
        }
        Expr::Unary { rhs, .. } | Expr::Postfix { expr: rhs, .. } => bad_expr(&rhs.node),
        Expr::Ternary { cond, then, otherwise } => {
            bad_expr(&cond.node) || bad_expr(&then.node) || bad_expr(&otherwise.node)
        }
        Expr::Is { base, .. } | Expr::Member { base, .. } | Expr::OptChain { base, .. } => {
            bad_expr(&base.node)
        }
        Expr::OptCall { base, args, .. } => {
            bad_expr(&base.node) || args.iter().any(|a| bad_expr(&a.value.node))
        }
        Expr::Range { lo, hi, .. } => bad_expr(&lo.node) || bad_expr(&hi.node),
        Expr::Index { base, index } => bad_expr(&base.node) || bad_expr(&index.node),
        Expr::Interp(parts) => parts.iter().any(|p| match p {
            frontend::ast::InterpPart::Expr(x) => bad_expr(&x.node),
            _ => false,
        }),
        Expr::Array(items) => items.iter().any(|i| bad_expr(&i.expr.node)),
        Expr::Tuple(items) => items.iter().any(|i| bad_expr(&i.node)),
        Expr::TupleGet { base, .. } => bad_expr(&base.node),
        Expr::Record(fields) => fields.iter().any(|f| bad_expr(&f.value().node)),
        Expr::MapLiteral(entries) => entries.iter().any(|e| bad_expr(&e.value().node)),
        Expr::Macro { args, .. } => args.iter().any(|a| bad_expr(&a.node)),
        Expr::Closure { body, .. } => match body {
            FnBody::Block(b) => bad_block(b),
            FnBody::Expr(e) => bad_expr(&e.node),
        },
        Expr::UnsafeBlock(b) => bad_block(b),
        Expr::Await(_) => true,
        Expr::Propagate(inner) => bad_expr(&inner.node),
        Expr::Switch { scrutinee, cases, default } => {
            bad_expr(&scrutinee.node)
                || cases.iter().any(|c| match &c.body {
                    frontend::ast::SwitchExprBody::Expr(e) => bad_expr(&e.node),
                    frontend::ast::SwitchExprBody::Block(b) => bad_block(b),
                })
                || default.as_ref().map(|d| match d {
                    frontend::ast::SwitchExprBody::Expr(e) => bad_expr(&e.node),
                    frontend::ast::SwitchExprBody::Block(b) => bad_block(b),
                }).unwrap_or(false)
        }
        _ => false,
    }
}

fn bad_block(b: &Block) -> bool {
    b.stmts.iter().any(bad_stmt)
}

fn bad_stmt(s: &Spanned<Stmt>) -> bool {
    match &s.node {
        Stmt::Var { value, .. } | Stmt::Expr(value) | Stmt::Assert(value) => bad_expr(&value.node),
        Stmt::Assign { target, value, .. } => bad_expr(&target.node) || bad_expr(&value.node),
        Stmt::Return(Some(e)) | Stmt::Throw(Some(e)) => bad_expr(&e.node),
        Stmt::If { cond, then, otherwise } => {
            let c = match cond {
                frontend::ast::IfCond::Expr(e) | frontend::ast::IfCond::Let { value: e, .. } => {
                    bad_expr(&e.node)
                }
            };
            c || bad_block(then)
                || otherwise.as_ref().map(|e| match e {
                    frontend::ast::Else::Block(b) => bad_block(b),
                    frontend::ast::Else::If(s) => bad_stmt(s),
                }).unwrap_or(false)
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            bad_expr(&cond.node) || bad_block(body)
        }
        Stmt::For { iter, body, .. } => bad_expr(&iter.node) || bad_block(body),
        Stmt::Switch { scrutinee, cases, default } => {
            bad_expr(&scrutinee.node)
                || cases.iter().any(|c| c.body.iter().any(bad_stmt))
                || default.as_ref().map(|d| d.iter().any(bad_stmt)).unwrap_or(false)
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) | Stmt::Slot { body: b, .. } => bad_block(b),
        Stmt::Guard { value, otherwise, .. } => bad_expr(&value.node) || bad_block(otherwise),
        Stmt::Try { body, catch, finally } => {
            bad_block(body)
                || catch.as_ref().map(|(_, b)| bad_block(b)).unwrap_or(false)
                || finally.as_ref().map(bad_block).unwrap_or(false)
        }
        _ => false,
    }
}

fn generated_names(m: &Module) -> Vec<String> {
    m.decls
        .iter()
        .filter_map(|d| match &d.node {
            Decl::Fn(f) if f.name.starts_with("__rnx_async_") => Some(f.name.to_string()),
            Decl::Class { name, .. } if name.starts_with("__rnx_async_") => Some(name.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn two_await_function_lowers_to_frame_and_resumers() {
    let src = "async fn one(): Int { return 1; }\n\
               async fn pair(a: Int): Int {\n\
                   let x = await one();\n\
                   let y = await one();\n\
                   return a + x + y;\n\
               }\n";
    let mut m = parse(src);
    let diags = desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");

    let names = generated_names(&m);
    assert!(names.iter().any(|n| n.contains("_Frame_")), "{names:?}");
    assert_eq!(
        names.iter().filter(|n| n.contains("_resume_")).count(),
        3,
        "{names:?}"
    );

    for decl in m.decls.iter() {
        let is_v2 = match &decl.node {
            Decl::Fn(f) => &*f.name == "pair" || f.name.starts_with("__rnx_async_"),
            Decl::Class { name, .. } => name.starts_with("__rnx_async_"),
            _ => false,
        };
        if !is_v2 {
            continue;
        }
        let bad = match &decl.node {
            Decl::Fn(f) => match &f.body {
                FnBody::Block(b) => bad_block(b),
                FnBody::Expr(e) => bad_expr(&e.node),
            },
            Decl::Class { members, .. } => members.iter().any(|mem| match &mem.node {
                frontend::ast::ClassMember::Method(f) => match &f.body {
                    FnBody::Block(b) => bad_block(b),
                    FnBody::Expr(e) => bad_expr(&e.node),
                },
                frontend::ast::ClassMember::Init { body, .. }
                | frontend::ast::ClassMember::Deinit(body) => bad_block(body),
                _ => false,
            }),
            _ => false,
        };
        assert!(!bad, "generated decl still has await/wait/spawn: {decl:?}");
    }
}

#[test]
fn generated_names_are_deterministic() {
    let src = "async fn one(): Int { return 1; }\n\
               async fn pair(a: Int): Int {\n\
                   let x = await one();\n\
                   let y = await one();\n\
                   return a + x + y;\n\
               }\n";
    let mut a = parse(src);
    let mut b = parse(src);
    desugar(&mut a);
    desugar(&mut b);
    assert_eq!(generated_names(&a), generated_names(&b));
}

fn raw_control_in_block(b: &Block) -> bool {
    b.stmts.iter().any(raw_control_in_stmt)
}

fn raw_control_in_stmt(s: &Spanned<Stmt>) -> bool {
    match &s.node {
        Stmt::Break | Stmt::Continue => true,
        Stmt::If { then, otherwise, .. } => {
            raw_control_in_block(then)
                || otherwise.as_ref().map(|e| match e {
                    frontend::ast::Else::Block(b) => raw_control_in_block(b),
                    frontend::ast::Else::If(x) => raw_control_in_stmt(x),
                }).unwrap_or(false)
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::For { body, .. } => {
            raw_control_in_block(body)
        }
        Stmt::Switch { cases, default, .. } => {
            cases.iter().any(|c| c.body.iter().any(raw_control_in_stmt))
                || default.as_ref().map(|d| d.iter().any(raw_control_in_stmt)).unwrap_or(false)
        }
        Stmt::Try { body, catch, finally } => {
            raw_control_in_block(body)
                || catch.as_ref().map(|(_, b)| raw_control_in_block(b)).unwrap_or(false)
                || finally.as_ref().map(raw_control_in_block).unwrap_or(false)
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) => raw_control_in_block(b),
        _ => false,
    }
}

fn check_v2_clean(m: &Module) {
    for decl in m.decls.iter() {
        let is_v2 = match &decl.node {
            Decl::Fn(f) => f.name.starts_with("__rnx_async_"),
            Decl::Class { name, .. } => name.starts_with("__rnx_async_"),
            _ => false,
        };
        if !is_v2 {
            continue;
        }
        let bad = match &decl.node {
            Decl::Fn(f) => match &f.body {
                FnBody::Block(b) => bad_block(b),
                FnBody::Expr(e) => bad_expr(&e.node),
            },
            Decl::Class { members, .. } => members.iter().any(|mem| match &mem.node {
                frontend::ast::ClassMember::Method(f) => match &f.body {
                    FnBody::Block(b) => bad_block(b),
                    FnBody::Expr(e) => bad_expr(&e.node),
                },
                frontend::ast::ClassMember::Init { body, .. }
                | frontend::ast::ClassMember::Deinit(body) => bad_block(body),
                _ => false,
            }),
            _ => false,
        };
        assert!(!bad, "generated decl still has await/wait/spawn: {decl:?}");
        if let Decl::Fn(f) = &decl.node
            && let FnBody::Block(b) = &f.body
        {
            assert!(!raw_control_in_block(b), "generated fn still has break/continue: {decl:?}");
        }
    }
}

fn desugar_ok(src: &str) -> Module {
    let mut m = parse(src);
    let diags = desugar(&mut m);
    assert!(diags.is_empty(), "{diags:?}");
    m
}

#[test]
fn while_loop_with_await_lowers_to_loop_continuations() {
    let m = desugar_ok(
        "async fn add(x: Int): Int { return x * 2; }\n\
         async fn total(n: Int): Int {\n\
             let sum = 0;\n\
             let i = 0;\n\
             while i < n {\n\
                 sum = sum + await add(i);\n\
                 i = i + 1;\n\
             }\n\
             return sum;\n\
         }\n",
    );
    let names = generated_names(&m);
    assert!(names.iter().any(|n| n.contains("_loop_")), "{names:?}");
    assert!(names.iter().any(|n| n.contains("_body_")), "{names:?}");
    assert!(names.iter().any(|n| n.contains("_after_")), "{names:?}");
    assert!(names.iter().any(|n| n.contains("_resume_")), "{names:?}");
    check_v2_clean(&m);
}

#[test]
fn for_loop_with_await_lowers_to_loop_continuations() {
    let m = desugar_ok(
        "async fn dbl(x: Int): Int { return x * 2; }\n\
         async fn fsum(xs: Array<Int>): Int {\n\
             let sum = 0;\n\
             for x in xs {\n\
                 sum = sum + await dbl(x);\n\
             }\n\
             return sum;\n\
         }\n",
    );
    let names = generated_names(&m);
    assert!(names.iter().any(|n| n.contains("_loop_")), "{names:?}");
    assert!(names.iter().any(|n| n.contains("_body_")), "{names:?}");
    check_v2_clean(&m);
}

#[test]
fn break_and_continue_in_awaited_loop_are_rewritten() {
    let m = desugar_ok(
        "async fn step(): Int { return 1; }\n\
         async fn looped(n: Int): Int {\n\
             let sum = 0;\n\
             let i = 0;\n\
             while i < n {\n\
                 let v = await step();\n\
                 if v == 0 { continue; }\n\
                 if v > 9 { break; }\n\
                 sum = sum + v;\n\
                 i = i + 1;\n\
             }\n\
             return sum;\n\
         }\n",
    );
    let names = generated_names(&m);
    assert!(names.iter().any(|n| n.contains("_loop_")), "{names:?}");
    assert!(names.iter().any(|n| n.contains("_after_")), "{names:?}");
    check_v2_clean(&m);
}

#[test]
fn try_with_await_lowers_to_catch_and_finally_continuations() {
    let m = desugar_ok(
        "async fn step(): Int { return 1; }\n\
         async fn handled(n: Int): Int {\n\
             let acc = 0;\n\
             try {\n\
                 acc = await step();\n\
             } catch (e) {\n\
                 acc = -1;\n\
             } finally {\n\
                 acc = acc + 1;\n\
             }\n\
             return acc;\n\
         }\n",
    );
    let names = generated_names(&m);
    assert!(names.iter().any(|n| n.contains("_catch_")), "{names:?}");
    assert!(names.iter().any(|n| n.contains("_finally_")), "{names:?}");
    check_v2_clean(&m);
}

#[test]
fn return_in_try_with_finally_lowers_to_final_return_continuation() {
    let m = desugar_ok(
        "async fn step(): Int { return 1; }\n\
         async fn handled(n: Int): Int {\n\
             try {\n\
                 let v = await step();\n\
                 return v + n;\n\
             } finally {\n\
                 n = n + 1;\n\
             }\n\
         }\n",
    );
    let names = generated_names(&m);
    assert!(names.iter().any(|n| n.contains("_final_return_")), "{names:?}");
    check_v2_clean(&m);
}

#[test]
fn unsupported_await_shapes_still_use_old_path() {
    let m = desugar_ok(
        "async fn one(): Int { return 1; }\n\
         async fn weird(a: Int): Int {\n\
             let ok = true && await one() == 1;\n\
             return a;\n\
         }\n",
    );
    assert!(generated_names(&m).is_empty(), "{:?}", generated_names(&m));
    let weird = m
        .decls
        .iter()
        .find(|d| matches!(&d.node, Decl::Fn(f) if &*f.name == "weird"))
        .expect("weird");
    let has_old_path = match &weird.node {
        Decl::Fn(f) => match &f.body {
            FnBody::Block(b) => bad_block(b),
            FnBody::Expr(e) => bad_expr(&e.node),
        },
        _ => false,
    };
    assert!(has_old_path, "unsupported shape should keep Thread.spawn/wait: {weird:?}");
}



