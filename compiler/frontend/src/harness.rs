use crate::ast as A;
use crate::ast::sp;
use diagnostics::{Code, Diagnostic, Span};

const Z: Span = Span { start: 0, end: 0 };

pub fn strip_benches(module: &mut A::Module) {
    let mut decls = module.decls.to_vec();
    decls.retain(|d| !matches!(&d.node, A::Decl::Fn(f) if f.is_bench));
    module.decls = std::sync::Arc::from(decls);
}

pub fn collect_benches(
    module: &A::Module,
    filter: Option<&str>,
) -> Result<Vec<(String, String)>, Diagnostic> {
    let mut out = Vec::new();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if !f.is_bench {
                continue;
            }
            let display = f
                .name
                .rsplit('.')
                .next()
                .unwrap_or(&f.name)
                .strip_prefix("__rnx_bench_")
                .unwrap_or(&f.name)
                .to_string();
            if let Some(sub) = filter
                && !display.contains(sub)
            {
                continue;
            }
            if out.iter().any(|(d, _)| d == &display) {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("duplicate bench `{display}`"),
                )
                .with_span(decl.span));
            }
            out.push((display, f.name.to_string()));
        }
    }
    out.sort();
    Ok(out)
}

pub fn strip_tests(module: &mut A::Module) {
    let mut decls = module.decls.to_vec();
    decls.retain(|d| !matches!(&d.node, A::Decl::Fn(f) if f.is_test));
    module.decls = std::sync::Arc::from(decls);
}

pub fn collect_tests(
    module: &A::Module,
    filter: Option<&str>,
    exact: bool,
) -> Result<Vec<String>, Diagnostic> {
    let mut names: Vec<String> = Vec::new();
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if !f.is_test {
                continue;
            }
            if !f.params.is_empty() {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("test function `{}` must take no parameters", f.name),
                )
                .with_span(decl.span));
            }
            if let Some(sub) = filter
                && !(if exact { &*f.name == sub } else { f.name.contains(sub) })
            {
                continue;
            }
            names.push(f.name.to_string());
        }
    }
    names.sort();
    Ok(names)
}

pub fn display_for(files: &[(String, String)], name: &str) -> String {
    let mut best: Option<&String> = None;
    let mut best_len = 0usize;
    for (prefix, display) in files {
        if (name == prefix || name.starts_with(&format!("{prefix}."))) && prefix.len() > best_len
        {
            best = Some(display);
            best_len = prefix.len();
        }
    }
    match best {
        Some(display) => display.clone(),
        None => match name.rfind('.') {
            Some(i) => name[..i].to_string(),
            None => "root".to_string(),
        },
    }
}

pub fn generate_test_harness(
    module: &mut A::Module,
    filter: Option<&str>,
    exact: bool,
    files: &[(String, String)],
) -> Result<Vec<String>, Diagnostic> {
    let names = collect_tests(module, filter, exact)?;
    let mut decls = module.decls.to_vec();
    decls.retain(|d| !matches!(&d.node, A::Decl::Fn(f) if &*f.name == "Main"));
    decls.retain(|d| !matches!(&d.node, A::Decl::Stmt(_)));
    let prefix = wrapper_prefix(&decls);
    for wrapper in synthesize_wrappers(&names, files, &prefix) {
        decls.push(std::sync::Arc::new(wrapper));
    }
    decls.push(std::sync::Arc::new(synthesize_main_inner(&names, &prefix)));
    module.decls = std::sync::Arc::from(decls);
    crate::runtime::ensure_import(module, "__rnx_clock_mono");
    Ok(names)
}

fn wrapper_prefix(decls: &[std::sync::Arc<A::Spanned<A::Decl>>]) -> String {
    let mut prefix = "__rnx_test_wrap_".to_string();
    while decls.iter().any(|d| {
        matches!(&d.node, A::Decl::Fn(f) if f.name.starts_with(prefix.as_str()))
    }) {
        prefix.push('_');
    }
    prefix
}

fn ident(name: &str) -> A::Spanned<A::Expr> {
    sp(A::Expr::Ident(name.into()), Z)
}

fn strlit(text: &str) -> A::Spanned<A::Expr> {
    sp(A::Expr::Interp(vec![A::InterpPart::Text(text.to_string())]), Z)
}

fn intlit(n: i64) -> A::Spanned<A::Expr> {
    sp(A::Expr::Int(n), Z)
}

fn call(name: &str, args: Vec<A::Spanned<A::Expr>>) -> A::Spanned<A::Expr> {
    sp(
        A::Expr::Call {
            callee: Box::new(ident(name)),
            type_args: Vec::new(),
            args: args
                .into_iter()
                .map(|value| A::CallArg { name: None, value })
                .collect(),
            trailing: None,
        },
        Z,
    )
}

fn stmt(node: A::Stmt) -> A::Spanned<A::Stmt> {
    sp(node, Z)
}

fn print_stmt(args: Vec<A::Spanned<A::Expr>>) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Expr(call(
        "std.io.println",
        vec![sp(
            A::Expr::Array(
                args.into_iter()
                    .map(|expr| A::ArrayElem { spread: false, expr })
                    .collect(),
            ),
            Z,
        )],
    )))
}

fn counter(name: &str) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        name: name.into(),
        ty: Some(A::Type::named("Int")),
        value: intlit(0),
    })
}

fn binop(op: A::BinOp, lhs: A::Spanned<A::Expr>, rhs: A::Spanned<A::Expr>) -> A::Spanned<A::Expr> {
    sp(
        A::Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        Z,
    )
}

fn concat(parts: Vec<A::Spanned<A::Expr>>) -> A::Spanned<A::Expr> {
    let mut iter = parts.into_iter();
    let first = iter.next().expect("concat needs at least one part");
    iter.fold(first, |acc, part| binop(A::BinOp::Add, acc, part))
}

fn var_str(name: &str) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        name: name.into(),
        ty: Some(A::Type::named("String")),
        value: strlit(""),
    })
}

fn if_else(
    cond: A::Spanned<A::Expr>,
    then: Vec<A::Spanned<A::Stmt>>,
    otherwise: Vec<A::Spanned<A::Stmt>>,
) -> A::Spanned<A::Stmt> {
    stmt(A::Stmt::If {
        cond: A::IfCond::Expr(cond),
        then: A::Block { attrs: Vec::new(), stmts: then },
        otherwise: Some(A::Else::Block(A::Block { attrs: Vec::new(), stmts: otherwise })),
    })
}

fn ms_format_stmts(dt: &str, whole: &str, fracs: &str, frac: &str, hund: &str) -> Vec<A::Spanned<A::Stmt>> {
    vec![
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            name: hund.into(),
            ty: Some(A::Type::named("Int")),
            value: binop(
                A::BinOp::Div,
                binop(A::BinOp::Mul, ident(dt), intlit(100)),
                intlit(1_000_000),
            ),
        }),
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            name: whole.into(),
            ty: Some(A::Type::named("Int")),
            value: binop(A::BinOp::Div, ident(hund), intlit(100)),
        }),
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            name: frac.into(),
            ty: Some(A::Type::named("Int")),
            value: binop(A::BinOp::Mod, ident(hund), intlit(100)),
        }),
        var_str(fracs),
        if_else(
            binop(A::BinOp::Lt, ident(frac), intlit(10)),
            vec![stmt(A::Stmt::Assign {
                target: ident(fracs),
                op: A::AssignOp::Eq,
                value: concat(vec![strlit("0"), ident(frac)]),
            })],
            vec![stmt(A::Stmt::Assign {
                target: ident(fracs),
                op: A::AssignOp::Eq,
                value: concat(vec![strlit(""), ident(frac)]),
            })],
        ),
    ]
}

fn short_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

fn fn_int_type() -> A::Type {
    A::Type {
        path: vec!["fn".into()],
        args: Vec::new(),
        nullable: false,
        fn_sig: Some(A::FnType {
            params: Vec::new(),
            ret: Some(Box::new(A::Type::named("Int"))),
        }),
        tuple: Vec::new(),
        union: Vec::new(),
    }
}

fn wrapper_name(prefix: &str, idx: usize) -> String {
    format!("{prefix}{idx}")
}

fn synthesize_wrapper(
    idx: usize,
    name: &str,
    display: &str,
    width: usize,
    first_in_group: bool,
    first_group: bool,
    prefix: &str,
) -> A::Spanned<A::Decl> {
    let short = short_of(name);
    let padded = format!("{short:<width$}");
    let mut stmts = Vec::new();
    if first_in_group {
        if !first_group {
            stmts.push(print_stmt(vec![strlit("")]));
        }
        stmts.push(print_stmt(vec![strlit(display)]));
    }
    stmts.push(print_stmt(vec![concat(vec![strlit("  ↻ "), strlit(&padded)])]));
    stmts.push(stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        name: "t0".into(),
        ty: Some(A::Type::named("Int")),
        value: call("__rnx_clock_mono", Vec::new()),
    }));
    stmts.push(stmt(A::Stmt::Expr(call(name, Vec::new()))));
    stmts.push(stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        name: "dt".into(),
        ty: Some(A::Type::named("Int")),
        value: binop(
            A::BinOp::Sub,
            call("__rnx_clock_mono", Vec::new()),
            ident("t0"),
        ),
    }));
    stmts.extend(ms_format_stmts("dt", "whole", "fracs", "frac", "hund"));
    let tail = concat(vec![
        strlit(&format!(" {padded} ")),
        ident("whole"),
        strlit("."),
        ident("fracs"),
        strlit(" ms"),
    ]);
    stmts.push(if_else(
        call("__testCheck", Vec::new()),
        vec![
            print_stmt(vec![concat(vec![strlit("  ✗"), tail.clone()])]),
            print_stmt(vec![strlit(&format!("┌─ failure in {display} > {short}"))]),
            print_stmt(vec![strlit(&format!(
                "└─ note: rerun with `rnx test {short}`"
            ))]),
            stmt(A::Stmt::Return(Some(intlit(1)))),
        ],
        vec![
            print_stmt(vec![concat(vec![strlit("  ✓"), tail])]),
            stmt(A::Stmt::Return(Some(intlit(0)))),
        ],
    ));
    sp(
        A::Decl::Fn(A::FnDecl {
            docs: A::empty_docs(),
            access: A::Access::Internal,
            name: wrapper_name(prefix, idx).into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(A::Type::named("Int")),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(A::Block { attrs: Vec::new(), stmts }),
            attrs: Vec::new(),
        }),
        Z,
    )
}

fn synthesize_wrappers(
    names: &[String],
    files: &[(String, String)],
    prefix: &str,
) -> Vec<A::Spanned<A::Decl>> {
    let width = names
        .iter()
        .map(|n| short_of(n).chars().count())
        .max()
        .unwrap_or(1);
    let mut out = Vec::with_capacity(names.len());
    let mut prev_display: Option<String> = None;
    for (idx, name) in names.iter().enumerate() {
        let display = display_for(files, name);
        let first_in_group = prev_display.as_deref() != Some(display.as_str());
        let first_group = prev_display.is_none();
        out.push(synthesize_wrapper(
            idx,
            name,
            &display,
            width,
            first_in_group,
            first_group,
            prefix,
        ));
        prev_display = Some(display);
    }
    out
}

fn wrapper_ref(prefix: &str, idx: usize) -> A::Spanned<A::Expr> {
    let target = wrapper_name(prefix, idx);
    sp(
        A::Expr::Closure {
            decay: false,
            is_async: false,
            params: Vec::new(),
            ret: Some(Box::new(A::Type::named("Int"))),
            throws: false,
            body: A::FnBody::Expr(Box::new(call(&target, Vec::new()))),
        },
        Z,
    )
}

pub fn synthesize_main(names: &[String], files: &[(String, String)]) -> A::Spanned<A::Decl> {
    let _ = files;
    synthesize_main_inner(names, "__rnx_test_wrap_")
}

fn synthesize_main_inner(names: &[String], prefix: &str) -> A::Spanned<A::Decl> {
    let total = names.len() as i64;
    let descriptor_ty = A::Type {
        path: vec!["Array".into()],
        args: vec![fn_int_type()],
        nullable: false,
        fn_sig: None,
        tuple: Vec::new(),
        union: Vec::new(),
    };
    let table = sp(
        A::Expr::Array(
            (0..names.len())
                .map(|idx| A::ArrayElem {
                    spread: false,
                    expr: wrapper_ref(prefix, idx),
                })
                .collect(),
        ),
        Z,
    );
    let run_at = sp(
        A::Expr::Call {
            callee: Box::new(sp(
                A::Expr::Index {
                    base: Box::new(ident("tests")),
                    index: Box::new(ident("i")),
                },
                Z,
            )),
            type_args: Vec::new(),
            args: Vec::new(),
            trailing: None,
        },
        Z,
    );
    let mut stmts = vec![
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            name: "t_all".into(),
            ty: Some(A::Type::named("Int")),
            value: call("__rnx_clock_mono", Vec::new()),
        }),
        counter("passed"),
        counter("failed"),
        stmt(A::Stmt::Var {
            mutable: true,
            is_static: false,
            name: "tests".into(),
            ty: Some(descriptor_ty),
            value: table,
        }),
        counter("i"),
        stmt(A::Stmt::While {
            cond: binop(A::BinOp::Lt, ident("i"), intlit(total)),
            body: A::Block {
                attrs: Vec::new(),
                stmts: vec![
                    stmt(A::Stmt::Assign {
                        target: ident("failed"),
                        op: A::AssignOp::PlusEq,
                        value: run_at,
                    }),
                    stmt(A::Stmt::Assign {
                        target: ident("i"),
                        op: A::AssignOp::PlusEq,
                        value: intlit(1),
                    }),
                ],
            },
        }),
        stmt(A::Stmt::Assign {
            target: ident("passed"),
            op: A::AssignOp::Eq,
            value: binop(A::BinOp::Sub, intlit(total), ident("failed")),
        }),
    ];
    stmts.push(print_stmt(vec![strlit("")]));
    stmts.push(stmt(A::Stmt::Var {
        mutable: true,
        is_static: false,
        name: "dt_all".into(),
        ty: Some(A::Type::named("Int")),
        value: binop(
            A::BinOp::Sub,
            call("__rnx_clock_mono", Vec::new()),
            ident("t_all"),
        ),
    }));
    stmts.extend(ms_format_stmts(
        "dt_all",
        "whole_all",
        "fracs_all",
        "frac_all",
        "hund_all",
    ));
    stmts.push(print_stmt(vec![concat(vec![
        strlit("tests: "),
        ident("passed"),
        strlit(" passed, "),
        ident("failed"),
        strlit(" failed in "),
        ident("whole_all"),
        strlit("."),
        ident("fracs_all"),
        strlit(" ms"),
    ])]));
    stmts.push(stmt(A::Stmt::Return(Some(ident("failed")))));
    sp(
        A::Decl::Fn(A::FnDecl {
            docs: A::empty_docs(),
            access: A::Access::Internal,
            name: "Main".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Some(A::Type::named("Int")),
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(A::Block { attrs: Vec::new(), stmts }),
            attrs: Vec::new(),
        }),
        Z,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module_of(src: &str) -> A::Module {
        crate::parser::Parser::parse_module(src).unwrap()
    }

    #[test]
    fn collects_sorts_and_filters_tests() {
        let m = module_of(
            "test fn test_zebra() { return; }\nfn helper(): Int { return 1; }\ntest fn test_alpha() { return; }\n",
        );
        let names = collect_tests(&m, None, false).unwrap();
        assert_eq!(names, vec!["test_alpha".to_string(), "test_zebra".to_string()]);
        let names = collect_tests(&m, Some("alpha"), false).unwrap();
        assert_eq!(names, vec!["test_alpha".to_string()]);
    }

    #[test]
    fn rejects_test_with_params() {
        let m = module_of("test fn bad(x: Int) { return; }\n");
        let e = collect_tests(&m, None, false).unwrap_err();
        assert_eq!(e.code, Code::E108);
    }

    #[test]
    fn strip_removes_only_tests_and_harness_replaces_main() {
        let mut stripped = module_of(
            "fn Main(): Int { return 0; }\ntest fn test_one() { return; }\nfn keep(): Int { return 1; }\n",
        );
        strip_tests(&mut stripped);
        assert_eq!(stripped.decls.len(), 2);
        let mut m = module_of(
            "fn Main(): Int { return 0; }\ntest fn test_one() { return; }\nfn keep(): Int { return 1; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(names, vec!["test_one".to_string()]);
        let mains: Vec<_> = m
            .decls
            .iter()
            .filter(|d| matches!(&d.node, A::Decl::Fn(f) if &*f.name == "Main"))
            .collect();
        assert_eq!(mains.len(), 1);
    }

    #[test]
    fn harness_emits_one_wrapper_per_test_in_sorted_order() {
        let mut m = module_of(
            "test fn test_zebra() { return; }\ntest fn test_alpha() { return; }\ntest fn test_mid() { return; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(
            names,
            vec![
                "test_alpha".to_string(),
                "test_mid".to_string(),
                "test_zebra".to_string()
            ]
        );
        let fn_names: Vec<String> = m
            .decls
            .iter()
            .filter_map(|d| match &d.node {
                A::Decl::Fn(f) => Some(f.name.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(
            fn_names,
            vec![
                "test_zebra".to_string(),
                "test_alpha".to_string(),
                "test_mid".to_string(),
                "__rnx_test_wrap_0".to_string(),
                "__rnx_test_wrap_1".to_string(),
                "__rnx_test_wrap_2".to_string(),
                "Main".to_string(),
            ]
        );
        let main = m
            .decls
            .iter()
            .find(|d| matches!(&d.node, A::Decl::Fn(f) if &*f.name == "Main"))
            .unwrap();
        let A::Decl::Fn(f) = &main.node else {
            panic!("Main is not a fn decl");
        };
        let A::FnBody::Block(body) = &f.body else {
            panic!("Main body is not a block");
        };
        assert!(
            body.stmts
                .iter()
                .any(|s| matches!(&s.node, A::Stmt::While { .. })),
            "Main must dispatch through a loop over the descriptor table"
        );
        let table_len = body.stmts.iter().find_map(|s| match &s.node {
            A::Stmt::Var { name, value, .. } if &**name == "tests" => match &value.node {
                A::Expr::Array(elems) => Some(elems.len()),
                _ => None,
            },
            _ => None,
        });
        assert_eq!(table_len, Some(3));
    }

    #[test]
    fn harness_wrapper_prefix_avoids_existing_names() {
        let mut m = module_of(
            "fn __rnx_test_wrap_0(): Int { return 9; }\ntest fn test_one() { return; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(names, vec!["test_one".to_string()]);
        assert!(m.decls.iter().any(|d| matches!(
            &d.node,
            A::Decl::Fn(f) if &*f.name == "__rnx_test_wrap__0"
        )));
    }

    #[test]
    fn harness_drops_top_level_statements() {
        let mut m = module_of(
            "let x = 1;\nprint(x);\ntest fn test_one() { return; }\n",
        );
        let names = generate_test_harness(&mut m, None, false, &[]).unwrap();
        assert_eq!(names, vec!["test_one".to_string()]);
        assert!(!m.decls.iter().any(|d| matches!(&d.node, A::Decl::Stmt(_))));
    }
}

#[cfg(test)]
mod display_tests {
    use super::display_for;

    #[test]
    fn display_prefers_longest_key_prefix() {
        let files = vec![
            ("tests".to_string(), "tests.rnx".to_string()),
            ("tests.math".to_string(), "tests/math.rnx".to_string()),
        ];
        assert_eq!(display_for(&files, "tests.math.test_add"), "tests/math.rnx");
        assert_eq!(display_for(&files, "tests.other.test_x"), "tests.rnx");
    }

    #[test]
    fn display_falls_back_without_files() {
        let files: Vec<(String, String)> = Vec::new();
        assert_eq!(display_for(&files, "tests.math.test_add"), "tests.math");
        assert_eq!(display_for(&files, "test_solo"), "root");
    }
}
