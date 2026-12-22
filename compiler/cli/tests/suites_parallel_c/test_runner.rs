fn proj(tag: &str, name: &str, files: &[(&str, &str)]) -> (crate::scratch::Scratch, std::path::PathBuf) {
    let base = crate::scratch::dir(&format!("test-{tag}"));
    let root = base.join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("Project.config"),
        format!("export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\"\n    }}\n}}\n"),
    )
    .unwrap();
    for (rel, src) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, src).unwrap();
    }
    (base, root)
}

fn rnx_test(dir: &std::path::Path, args: &[&str]) -> (i32, String) {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let mut cmd = std::process::Command::new(rnx);
    cmd.arg("test").current_dir(dir);
    for a in args {
        cmd.arg(a);
    }
    let out = cmd.output().unwrap();
    let code = out.status.code().unwrap();
    let text =
        String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
    (code, text)
}

const MAIN: &str = "fn Main(): Int {\n    return 0;\n}\n";

#[test]
fn test_rnx_test_passing() {
    let (_g, root) = proj(
        "pass",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/math.rnx",
                "test fn test_add() {\n    assert(1 + 1 == 2, \"add broken\");\n}\n\ntest fn test_sub() {\n    assert(5 - 3 == 2, \"sub broken\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests/math.rnx\n"), "{text}");
    assert!(text.contains("✓ test_add"), "{text}");
    assert!(text.contains("✓ test_sub"), "{text}");
    assert!(text.contains("tests: 2 passed, 0 failed in "), "{text}");
}

#[test]
fn test_rnx_test_failing() {
    let (_g, root) = proj(
        "fail",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/math.rnx",
                "test fn test_math() {\n    assert(1 == 2, \"math broken\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✗ test_math"), "{text}");
    assert!(text.contains("math broken"), "{text}");
    assert!(text.contains("failure in tests/math.rnx > test_math"), "{text}");
    assert!(text.contains("tests: 0 passed, 1 failed in "), "{text}");
}

#[test]
fn test_rnx_test_filter() {
    let (_g, root) = proj(
        "filter",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/three.rnx",
                "test fn test_alpha() {\n    assert(true, \"no\");\n}\ntest fn test_beta() {\n    assert(true, \"no\");\n}\ntest fn test_gamma() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["beta"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests/three.rnx\n"), "{text}");
    assert!(text.contains("✓ test_beta"), "{text}");
    assert!(!text.contains("test_alpha"), "{text}");
    assert!(!text.contains("test_gamma"), "{text}");
}

#[test]
fn test_rnx_test_backends() {
    let (_g, root) = proj(
        "backends",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/math.rnx",
                "test fn test_add() {\n    assert(1 + 1 == 2, \"add broken\");\n}\n",
            ),
        ],
    );
    for backend in ["interpreter", "cranelift", "llvm"] {
        let (code, text) = rnx_test(&root, &["--backend", backend]);
        assert_eq!(code, 0, "{backend}: {text}");
        assert!(
            text.contains("tests: 1 passed, 0 failed in "),
            "{backend}: {text}"
        );
    }
}

#[test]
fn test_rnx_test_order_and_failure_isolation() {
    let (_g, root) = proj(
        "order",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/math.rnx",
                "test fn test_zebra() {\n    assert(true, \"z\");\n}\ntest fn test_mid() {\n    assert(1 == 2, \"mid broken\");\n}\ntest fn test_alpha() {\n    assert(true, \"a\");\n}\n",
            ),
        ],
    );
    for backend in ["interpreter", "cranelift"] {
        let (code, text) = rnx_test(&root, &["--backend", backend]);
        assert_eq!(code, 1, "{backend}: {text}");
        let alpha = text.find("test_alpha").expect("alpha ran");
        let mid = text.find("test_mid").expect("mid ran");
        let zebra = text.find("test_zebra").expect("zebra ran after failure");
        assert!(alpha < mid && mid < zebra, "{backend}: order:\n{text}");
        assert!(text.contains("✗ test_mid"), "{backend}: {text}");
        assert!(text.contains("mid broken"), "{backend}: {text}");
        assert!(
            text.contains("failure in tests/math.rnx > test_mid"),
            "{backend}: {text}"
        );
        assert!(
            text.contains("tests: 2 passed, 1 failed in "),
            "{backend}: {text}"
        );
    }
}

#[test]
fn test_rnx_test_groups_blank_line_and_summary() {
    let (_g, root) = proj(
        "groups",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/alpha.rnx",
                "test fn test_one() {\n    assert(true, \"no\");\n}\n",
            ),
            (
                "tests/beta.rnx",
                "test fn test_two() {\n    assert(true, \"no\");\n}\ntest fn test_three() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests/alpha.rnx\n"), "{text}");
    assert!(text.contains("tests/beta.rnx\n"), "{text}");
    assert!(text.contains("\n\ntests/beta.rnx\n"), "{text}");
    assert!(text.contains("tests: 3 passed, 0 failed in "), "{text}");
}

#[test]
fn test_workspace_test_p_flag() {
    let base = crate::scratch::dir("test");
    std::fs::create_dir_all(base.join("calc").join("src")).unwrap();
    std::fs::create_dir_all(base.join("calc").join("tests")).unwrap();
    std::fs::create_dir_all(base.join("plain").join("src")).unwrap();
    std::fs::write(base.join("Project.config"), "export default {\n    workspace: {\n        members: [\"calc\", \"plain\"]\n    }\n}\n").unwrap();
    std::fs::write(
        base.join("calc").join("Project.config"),
        "export default {\n    project: {\n        name: \"calc\",\n        version: \"0.1.0\"\n    },\n    entries: { main: \"src/lib.rnx\" }\n}",
    )
    .unwrap();
    std::fs::write(base.join("calc").join("src").join("lib.rnx"), "fn add(a: Int, b: Int): Int {\n    return a + b;\n}\n").unwrap();
    std::fs::write(
        base.join("calc").join("tests").join("calc.rnx"),
        "import { add } from \"../src/lib\";\ntest fn test_add() {\n    assert(add(20, 22) == 42, \"add broken\");\n}\n",
    )
    .unwrap();
    std::fs::write(
        base.join("plain").join("Project.config"),
        "export default {\n    project: {\n        name: \"plain\",\n        version: \"0.1.0\"\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(base.join("plain").join("src").join("main.rnx"), MAIN).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let out = std::process::Command::new(rnx)
        .arg("test")
        .arg("-p")
        .arg("calc")
        .current_dir(&base)
        .output()
        .unwrap();
    assert_eq!(out.status.code().unwrap(), 0, "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("tests/calc.rnx\n"), "{text}");
    assert!(text.contains("✓ test_add"), "{text}");
    assert!(text.contains("tests: 1 passed, 0 failed in "), "{text}");
}

#[test]
fn test_run_error_attributes_owning_file() {
    let (_g, root) = proj(
        "attr",
        "calc",
        &[
            ("src/main.rnx", "//! Main module docs here.\nimport {\n    helper\n} from \"./util\";\n\nfn Main(): Int {\n    return helper();\n}\n"),
            ("src/util.rnx", "//! Utility module.\nimport {\n    missing\n} from \"@std/nope \";\n\nfn helper(): Int {\n    return 1;\n}\n"),
        ],
    );
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let out = std::process::Command::new(rnx)
        .arg("run")
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
    assert!(text.contains("src/util.rnx"), "wrong file:\n{text}");
    assert!(text.contains("fix:"), "missing fix footer:\n{text}");
    assert!(!text.contains("(63.."), "raw span leaked:\n{text}");
}

#[test]
fn test_run_fatal_shows_source_context() {
    let (_g, root) = proj(
        "fatalctx",
        "calc",
        &[(
            "src/main.rnx",
            "fn half(x: Int): Int {\n    return x / 0;\n}\n\nfn Main(): Int {\n    let v = half(3);\n    return v;\n}\n",
        )],
    );
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let out = std::process::Command::new(rnx)
        .arg("run")
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
    assert!(text.contains("fatal: division by zero"), "{text}");
    assert!(text.contains("src/main.rnx:2:12"), "{text}");
    assert!(text.contains("▲"), "{text}");
    assert!(!text.contains("(63.."), "{text}");
}

fn proj_three(tag: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
    proj(
        tag,
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/three.rnx",
                "test fn test_alpha() {\n    assert(true, \"no\");\n}\ntest fn test_beta() {\n    assert(true, \"no\");\n}\ntest fn test_gamma() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    )
}

#[test]
fn test_rnx_test_list_plain_and_json() {
    let (_g, root) = proj_three("list");
    let (code, text) = rnx_test(&root, &["--list"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests/three.rnx > test_alpha"), "{text}");
    assert!(text.contains("tests/three.rnx > test_beta"), "{text}");
    assert!(text.contains("tests/three.rnx > test_gamma"), "{text}");
    assert!(!text.contains("passed"), "{text}");

    let (code, text) = rnx_test(&root, &["test_beta", "--list"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests/three.rnx > test_beta"), "{text}");
    assert!(!text.contains("test_alpha"), "{text}");

    let (code, text) = rnx_test(&root, &["--list", "--json"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("\"package\":\"calc\""), "{text}");
    assert!(text.contains("\"file\":\"tests/three.rnx\""), "{text}");
    assert!(text.contains("\"name\":\"test_alpha\""), "{text}");
    assert!(text.contains("\"name\":\"test_beta\""), "{text}");
    assert!(text.contains("\"ignored\":false"), "{text}");
    assert!(text.contains("\"serial\":false"), "{text}");
}

#[test]
fn test_rnx_test_list_zero_match_exits_zero() {
    let (_g, root) = proj_three("listzero");
    let (code, text) = rnx_test(&root, &["zzz", "--list"]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("test_alpha"), "{text}");

    let (code, text) = rnx_test(&root, &["zzz", "--list", "--json"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("[]"), "{text}");
}

#[test]
fn test_rnx_test_skip_and_zero_match_exit_one() {
    let (_g, root) = proj_three("skip");
    let (code, text) = rnx_test(&root, &["--skip", "beta"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_alpha"), "{text}");
    assert!(text.contains("✓ test_gamma"), "{text}");
    assert!(!text.contains("test_beta"), "{text}");
    assert!(text.contains("tests: 2 passed, 0 failed in "), "{text}");

    let (code, text) = rnx_test(&root, &["--skip", "alpha", "--skip", "beta", "--skip", "gamma"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("tests: 0 passed, 0 failed in "), "{text}");

    let (code, text) = rnx_test(&root, &["zzz"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("tests: 0 passed, 0 failed in "), "{text}");
    assert!(text.contains("no tests matched"), "{text}");

    let (code, text) = rnx_test(&root, &["beta", "--skip", "beta"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("tests: 0 passed, 0 failed in "), "{text}");
}

#[test]
fn test_rnx_test_nested_package_boundary() {
    let nested_cfg = "export default {\n    project: {\n        name: \"inner\",\n        version: \"0.1.0\"\n    }\n}\n";
    let (_g, root) = proj(
        "nested",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/outer.rnx",
                "test fn test_outer() {\n    assert(true, \"no\");\n}\n",
            ),
            ("tests/inner/Project.config", nested_cfg),
            (
                "tests/inner/src/deep.rnx",
                "test fn test_deep() {\n    assert(true, \"no\");\n}\n",
            ),
            (
                "tests/inner/root.rnx",
                "test fn test_inner_root() {\n    assert(true, \"no\");\n}\n",
            ),
            ("src/sub/Project.config", nested_cfg),
            (
                "src/sub/nested.rnx",
                "test fn test_src_nested() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--list"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests/outer.rnx > test_outer"), "{text}");
    assert!(!text.contains("test_deep"), "{text}");
    assert!(!text.contains("test_inner_root"), "{text}");
    assert!(!text.contains("test_src_nested"), "{text}");

    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_outer"), "{text}");
    assert!(text.contains("tests: 1 passed, 0 failed in "), "{text}");
}

fn ws_three(tag: &str) -> crate::scratch::Scratch {
    let base = crate::scratch::dir(tag);
    let member = |name: &str, extra_files: &[(&str, &str)]| {
        std::fs::create_dir_all(base.join(name).join("src")).unwrap();
        std::fs::create_dir_all(base.join(name).join("tests")).unwrap();
        std::fs::write(
            base.join(name).join("Project.config"),
            format!("export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\"\n    }},\n    entries: {{ main: \"src/lib.rnx\" }}\n}}"),
        )
        .unwrap();
        std::fs::write(base.join(name).join("src").join("lib.rnx"), "fn ident(): Int {\n    return 1;\n}\n").unwrap();
        for (rel, src) in extra_files {
            let p = base.join(name).join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, src).unwrap();
        }
    };
    member(
        "calc",
        &[(
            "tests/calc.rnx",
            "test fn test_add() {\n    assert(true, \"no\");\n}\n",
        )],
    );
    member(
        "plain",
        &[(
            "tests/plain.rnx",
            "test fn test_plain() {\n    assert(true, \"no\");\n}\n",
        )],
    );
    member(
        "extra",
        &[(
            "tests/extra.rnx",
            "test fn test_extra() {\n    assert(true, \"no\");\n}\n",
        )],
    );
    std::fs::write(
        base.join("Project.config"),
        "export default {\n    workspace: {\n        members: [\"calc\", \"plain\", \"extra\"]\n    }\n}\n",
    )
    .unwrap();
    base
}

#[test]
fn test_workspace_project_alias_wildcard_negation_positional() {
    let base = ws_three("wsprojects");

    for args in [
        vec!["-p", "@std/calc"],
        vec!["@std/calc"],
        vec!["--project", "@std/ca*"],
        vec!["--project", "ca*"],
        vec!["-p", "calc"],
    ] {
        let (code, text) = rnx_test(&base, &args);
        assert_eq!(code, 0, "{}: {text}", args.join(" "));
        assert!(text.contains("✓ test_add"), "{}: {text}", args.join(" "));
        assert!(!text.contains("test_plain"), "{}: {text}", args.join(" "));
        assert!(!text.contains("test_extra"), "{}: {text}", args.join(" "));
    }

    let (code, text) = rnx_test(&base, &["@std/calc", "test_add"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_add"), "{text}");

    let (code, text) = rnx_test(&base, &["--project", "@std/calc", "--project", "@std/pl*"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_add"), "{text}");
    assert!(text.contains("✓ test_plain"), "{text}");

    let (code, text) = rnx_test(&base, &["--project", "!@std/plain", "--project", "!@std/extra"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_add"), "{text}");
    assert!(!text.contains("test_plain"), "{text}");
    assert!(!text.contains("test_extra"), "{text}");

    let (code, text) = rnx_test(&base, &["--project", "@std/calc", "--project", "!@std/calc"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("no packages selected"), "{text}");

    let (code, text) = rnx_test(&base, &["--project", "@std/nope"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("unknown workspace member `@std/nope`"), "{text}");
}

fn proj_pass_fail(tag: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
    proj(
        tag,
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/math.rnx",
                "test fn test_add() {\n    assert(1 + 1 == 2, \"add broken\");\n}\ntest fn test_math() {\n    assert(1 == 2, \"math broken\");\n}\n",
            ),
        ],
    )
}

#[test]
fn test_rnx_test_reporters_json_tap_junit_dot() {
    let (_g, root) = proj_pass_fail("reporters");

    let (code, text) = rnx_test(&root, &["--reporter", "json"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("\"schema\":1"), "{text}");
    assert!(text.contains("\"status\":\"pass\""), "{text}");
    assert!(text.contains("\"status\":\"fail\""), "{text}");
    assert!(text.contains("\"message\":\"math broken\""), "{text}");

    let (code, text) = rnx_test(&root, &["--reporter", "tap"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("TAP version 13"), "{text}");
    assert!(text.contains("ok 1 - tests/math.rnx > test_add"), "{text}");
    assert!(text.contains("not ok 2 - tests/math.rnx > test_math"), "{text}");
    assert!(text.contains("1..2"), "{text}");

    let (code, text) = rnx_test(&root, &["--reporter", "junit"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("<testsuite"), "{text}");
    assert!(text.contains("<failure message=\"math broken\">"), "{text}");
    assert!(text.contains("name=\"test_add\""), "{text}");

    let (code, text) = rnx_test(&root, &["--reporter", "dot"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains(".F"), "{text}");
    assert!(text.contains("tests: 1 passed, 1 failed in "), "{text}");
}

#[test]
fn test_rnx_test_reporter_output_file_pairing() {
    let (_g, root) = proj_pass_fail("repofile");
    let (code, text) = rnx_test(&root, &["--reporter", "json", "--output-file", "results.json"]);
    assert_eq!(code, 1, "{text}");
    let written = std::fs::read_to_string(root.join("results.json")).expect("results.json written");
    assert!(written.contains("\"schema\":1"), "{written}");
    assert!(written.contains("\"status\":\"fail\""), "{written}");
    assert!(!text.contains("\"schema\":1"), "{text}");
}

#[test]
fn test_rnx_test_throw_is_per_test_failure() {
    let (_g, root) = proj(
        "throw",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/booms.rnx",
                "fn boom(): Int throws {\n    throw \"kaboom\";\n}\ntest fn test_a_throws() throws {\n    let v = boom();\n    assert(v == 0, \"unreachable\");\n}\ntest fn test_b_passes() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    for backend in ["interpreter", "cranelift", "llvm"] {
        let (code, text) = rnx_test(&root, &["--backend", backend]);
        assert_eq!(code, 1, "{backend}: {text}");
        assert!(text.contains("✗ test_a_throws"), "{backend}: {text}");
        assert!(text.contains("kaboom"), "{backend}: {text}");
        assert!(text.contains("✓ test_b_passes"), "{backend}: {text}");
        assert!(
            text.contains("tests: 1 passed, 1 failed in "),
            "{backend}: {text}"
        );
    }
}

#[test]
fn test_rnx_test_crash_isolation_between_files() {
    let (_g, root) = proj(
        "crash",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/aaa.rnx",
                "test fn test_aaa_pass() {\n    assert(true, \"no\");\n}\n",
            ),
            (
                "tests/zzz.rnx",
                "fn boom(): Int {\n    return 1 / 0;\n}\ntest fn test_zzz_divzero() {\n    let v = boom();\n    assert(v == 0, \"unreachable\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--backend", "interpreter"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✓ test_aaa_pass"), "{text}");
    assert!(text.contains("tests/zzz.rnx"), "{text}");
    assert!(text.contains("tests: 1 passed, 1 failed in "), "{text}");
}

#[test]
fn test_rnx_test_timeout_kills_infinite_loop() {
    let (_g, root) = proj(
        "timeout",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/aaa.rnx",
                "test fn test_ok() {\n    assert(true, \"no\");\n}\n",
            ),
            (
                "tests/zzz.rnx",
                "test fn test_loops() {\n    let x = 0;\n    while x >= 0 {\n        x = x + 1;\n        assert(x > 0, \"looping\");\n    }\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--backend", "interpreter", "--timeout", "700"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✓ test_ok"), "{text}");
    assert!(text.contains("timed out"), "{text}");
    assert!(text.contains("tests: 1 passed, 1 failed in "), "{text}");
}

#[test]
fn test_rnx_test_retry_flaky_accounting() {
    let (_g, root) = proj(
        "flaky",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/flaky.rnx",
                "import fs from \"@std/fs\";\nimport { Env } from \"@std/env\";\ntest fn test_flaky_once() {\n    let base = Env.cwd() + \"/.rnx-test-flaky\";\n    let path = base + \"/counter.txt\";\n    let first = !fs.exists(path);\n    if !fs.exists(base) {\n        assert(fs.mkdirAll(base).isOk(), \"mkdir\");\n    }\n    assert(fs.writeText(path, \"1\", .Overwrite).isOk(), \"write counter\");\n    assert(!first, \"first attempt fails by design\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--retries", "2"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_flaky_once"), "{text}");
    let stored = std::fs::read_to_string(root.join(".rnx-cache").join("test-results.json"))
        .expect("results stored");
    assert!(stored.contains("\"flaky\":true"), "{stored}");
    assert!(stored.contains("\"attempts\":2"), "{stored}");
    assert!(stored.contains("\"status\":\"pass\""), "{stored}");

    let (_g2, root2) = proj(
        "flaky2",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/flaky.rnx",
                "import fs from \"@std/fs\";\nimport { Env } from \"@std/env\";\ntest fn test_flaky_once() {\n    let base = Env.cwd() + \"/.rnx-test-flaky\";\n    let path = base + \"/counter.txt\";\n    let first = !fs.exists(path);\n    if !fs.exists(base) {\n        assert(fs.mkdirAll(base).isOk(), \"mkdir\");\n    }\n    assert(fs.writeText(path, \"1\", .Overwrite).isOk(), \"write counter\");\n    assert(!first, \"first attempt fails by design\");\n}\ntest fn test_always_passes() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root2, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✗ test_flaky_once"), "{text}");
    let (code, text) = rnx_test(&root2, &["--rerun-failed"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_flaky_once"), "{text}");
    assert!(!text.contains("test_always_passes"), "{text}");
}

#[test]
fn test_rnx_test_bail_stops_after_n_failures() {
    let (_g, root) = proj(
        "bail",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/aaa.rnx",
                "test fn test_a_fail() {\n    assert(false, \"a broken\");\n}\n",
            ),
            (
                "tests/zzz.rnx",
                "test fn test_z_fail() {\n    assert(false, \"z broken\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--bail", "1"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✗ test_a_fail"), "{text}");
    assert!(!text.contains("test_z_fail"), "{text}");
    assert!(text.contains("tests: 0 passed, 1 failed in "), "{text}");
}

#[test]
fn test_rnx_test_shuffle_determinism() {
    let (_g, root) = proj(
        "shuffle",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/many.rnx",
                "test fn test_alpha() {\n    assert(true, \"no\");\n}\ntest fn test_beta() {\n    assert(true, \"no\");\n}\ntest fn test_gamma() {\n    assert(true, \"no\");\n}\ntest fn test_delta() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    let names_of = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| l.contains("tests/many.rnx > "))
            .map(str::to_string)
            .collect()
    };
    let (code1, text1) = rnx_test(&root, &["--list", "--shuffle", "--seed", "42"]);
    assert_eq!(code1, 0, "{text1}");
    assert!(text1.contains("shuffle seed: 42"), "{text1}");
    let (code2, text2) = rnx_test(&root, &["--list", "--shuffle", "--seed", "42"]);
    assert_eq!(code2, 0, "{text2}");
    assert_eq!(names_of(&text1), names_of(&text2), "same seed, same order");
    assert_eq!(names_of(&text1).len(), 4, "{text1}");

    let (code, text) = rnx_test(&root, &["--shuffle", "--seed", "42"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 4 passed, 0 failed in "), "{text}");
}

#[test]
fn test_rnx_test_expecteq_diff_rides_events() {
    let (_g, root) = proj(
        "expecteq",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/eq.rnx",
                "import { expectEq } from \"@std/testing\";\ntest fn test_ints_match() {\n    expectEq(2 + 2, 4, \"arithmetic\");\n    expectEq(true, true, \"bools\");\n}\ntest fn test_text_diff() {\n    expectEq(\"line one\\nline 2\\n\", \"line one\\nline two\\n\", \"round-trip text\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--reporter", "json"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("\"status\":\"pass\""), "{text}");
    assert!(text.contains("expectEq failed: round-trip text"), "{text}");
    assert!(text.contains("- line two"), "{text}");
    assert!(text.contains("+ line 2"), "{text}");

    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✓ test_ints_match"), "{text}");
    assert!(text.contains("✗ test_text_diff"), "{text}");
    assert!(text.contains("- line two"), "{text}");
    assert!(text.contains("+ line 2"), "{text}");
}

#[test]
fn test_rnx_test_workspace_flag_lists_all_members() {
    let base = ws_three("wsflag");
    let (code, text) = rnx_test(&base, &["--workspace", "--list"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("test_add"), "{text}");
    assert!(text.contains("test_plain"), "{text}");
    assert!(text.contains("test_extra"), "{text}");

    let (code, text) = rnx_test(&base, &["--workspace"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_add"), "{text}");
    assert!(text.contains("✓ test_plain"), "{text}");
    assert!(text.contains("✓ test_extra"), "{text}");
}

#[test]
fn test_rnx_test_lifecycle_hooks_attrs_and_helpers() {
    let (_g, root) = proj(
        "lifecycle",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/setup.rnx",
                "import fs from \"@std/fs\";\nimport { Env } from \"@std/env\";\nfn logDir(): String {\n    return Env.cwd() + \"/.rnx-test-life\";\n}\nfn appendLog(text: String) {\n    fs.mkdirAll(logDir());\n    let path = logDir() + \"/log.txt\";\n    let current = fs.readText(path).unwrapOr(\"\");\n    fs.writeText(path, current + text, .Overwrite);\n}\nfn setup() {\n    fs.removeAll(logDir());\n    appendLog(\"setup;\");\n}\n",
            ),
            (
                "tests/life.rnx",
                "import fs from \"@std/fs\";\nimport { Spy, expectEq, expectThrow } from \"@std/testing\";\nimport { tempDir } from \"@std/testing/snapshot\";\nimport { Env } from \"@std/env\";\nfn logPath(): String {\n    return Env.cwd() + \"/.rnx-test-life/log.txt\";\n}\nfn appendLog(text: String) {\n    let path = logPath();\n    let current = fs.readText(path).unwrapOr(\"\");\n    fs.writeText(path, current + text, .Overwrite);\n}\nfn mustPath(path: String): String throws {\n    if path == \"\" {\n        throw \"empty path\";\n    }\n    return path;\n}\n#[BeforeAll]\nfn boot() {\n    appendLog(\"beforeAll;\");\n}\n#[BeforeEach]\nfn seed() {\n    appendLog(\"beforeEach;\");\n}\n#[AfterEach]\nfn sweep() {\n    appendLog(\"afterEach;\");\n}\n#[AfterAll]\nfn teardown() {\n    appendLog(\"afterAll;\");\n}\ntest fn a_first() {\n    appendLog(\"a;\");\n    assert(fs.exists(logPath()), \"log exists\");\n}\n#[Serial]\ntest fn b_serial() {\n    appendLog(\"b;\");\n    assert(true, \"serial runs\");\n}\n#[Concurrent]\ntest fn c_concurrent() {\n    assert(true, \"concurrent runs in its own worker\");\n}\n#[Ignore(\"needs a mounted volume; run manually\")]\ntest fn d_ignored() {\n    assert(false, \"never runs\");\n}\n#[ShouldThrow(\"empty path\")]\ntest fn e_shouldThrowMatches() {\n    mustPath(\"\");\n}\ntest fn f_helpers() {\n    expectThrow(() => {\n        try {\n            mustPath(\"\");\n        } catch (e) {\n            return \"${e}\";\n        }\n        return \"\";\n    }, \"empty path\", \"blank rejected\");\n    let hits: Array<String> = [];\n    let spy = new Spy<String>(() => {\n        hits.push(\"hit\");\n        return \"done\";\n    });\n    expectEq(spy.call(), \"done\", \"spy forwards\");\n    expectEq(spy.fnValue()(), \"done\", \"spy fnValue forwards\");\n    expectEq(spy.calls(), 2, \"spy counted\");\n    expectEq(spy.results().length(), 2, \"spy recorded results\");\n    assert(tempDir().length() > 0, \"tempDir returns a path\");\n}\ntest fn z_readsLog() {\n    let log = fs.readText(logPath()).unwrapOr(\"\");\n    assert(log.contains(\"setup;beforeAll;\"), \"setup then beforeAll: \" + log);\n    assert(log.contains(\"beforeEach;a;afterEach;\"), \"hook order around a: \" + log);\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--jobs", "1"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ a_first"), "{text}");
    assert!(text.contains("✓ b_serial"), "{text}");
    assert!(text.contains("✓ c_concurrent"), "{text}");
    assert!(text.contains("- d_ignored"), "{text}");
    assert!(text.contains("✓ e_shouldThrowMatches"), "{text}");
    assert!(text.contains("✓ f_helpers"), "{text}");
    assert!(text.contains("tests: 6 passed, 0 failed, 1 skipped in "), "{text}");
    let log = std::fs::read_to_string(root.join(".rnx-test-life").join("log.txt"))
        .expect("hook log written");
    assert!(log.starts_with("setup;beforeAll;"), "{log}");
    assert!(log.ends_with("afterAll;"), "{log}");

    let (code, text) = rnx_test(&root, &["d_ignored", "--reporter", "json"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("\"status\":\"skip\""), "{text}");
    assert!(text.contains("\"reason\":\"needs a mounted volume"), "{text}");
    assert!(text.contains("\"skipped\":1"), "{text}");

    let (code, text) = rnx_test(&root, &["d_ignored", "--reporter", "tap"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("ok 1 - tests/life.rnx > d_ignored # SKIP needs a mounted volume"), "{text}");

    let (code, text) = rnx_test(&root, &["--list", "--json"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("\"name\":\"b_serial\",\"ignored\":false,\"serial\":true"), "{text}");
    assert!(text.contains("\"name\":\"d_ignored\",\"ignored\":true,\"serial\":false"), "{text}");

    let (code, text) = rnx_test(&root, &["--list"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("[serial]"), "{text}");
    assert!(text.contains("[ignored: needs a mounted volume; run manually]"), "{text}");
}

#[test]
fn test_rnx_test_shouldthrow_pass_and_fail_shapes() {
    let (_g, root) = proj(
        "shouldthrow",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/throws.rnx",
                "fn mustPath(path: String): String throws {\n    if path == \"\" {\n        throw \"empty path\";\n    }\n    return path;\n}\n#[ShouldThrow(\"empty path\")]\ntest fn a_matches() {\n    mustPath(\"\");\n}\n#[ShouldThrow(\"other text\")]\ntest fn b_mismatch() {\n    mustPath(\"\");\n}\n#[ShouldThrow]\ntest fn c_noThrow() {\n    mustPath(\"fine\");\n}\n#[ShouldThrow]\ntest fn d_assertCounts() {\n    assert(false, \"assert instead of throw\");\n}\ntest fn e_plain() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✓ a_matches"), "{text}");
    assert!(text.contains("✗ b_mismatch"), "{text}");
    assert!(text.contains("expected thrown message to contain \"other text\": empty path"), "{text}");
    assert!(text.contains("✗ c_noThrow"), "{text}");
    assert!(text.contains("expected test to throw but it completed"), "{text}");
    assert!(text.contains("✓ d_assertCounts"), "{text}");
    assert!(text.contains("tests: 3 passed, 2 failed in "), "{text}");
}

#[test]
fn test_rnx_test_hook_failure_semantics() {
    let (_g, root) = proj(
        "hookfail",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/hooks.rnx",
                "import fs from \"@std/fs\";\nimport { Env } from \"@std/env\";\nfn logDir(): String {\n    return Env.cwd() + \"/.rnx-test-hookfail\";\n}\nfn appendLog(text: String) {\n    fs.mkdirAll(logDir());\n    let path = logDir() + \"/log.txt\";\n    let current = fs.readText(path).unwrapOr(\"\");\n    fs.writeText(path, current + text, .Overwrite);\n}\n#[BeforeAll]\nfn boot() {\n    appendLog(\"beforeAll-fails;\");\n    assert(false, \"boot broken\");\n}\n#[BeforeEach]\nfn seed() {\n    appendLog(\"beforeEach;\");\n}\n#[AfterEach]\nfn sweep() {\n    appendLog(\"afterEach;\");\n}\n#[AfterAll]\nfn teardown() {\n    appendLog(\"afterAll;\");\n}\ntest fn a_one() {\n    appendLog(\"a;\");\n    assert(true, \"never reached\");\n}\ntest fn b_two() {\n    appendLog(\"b;\");\n    assert(true, \"never reached\");\n}\n",
            ),
            (
                "tests/hooks2.rnx",
                "import fs from \"@std/fs\";\nimport { Env } from \"@std/env\";\nfn logDir(): String {\n    return Env.cwd() + \"/.rnx-test-hookfail\";\n}\nfn appendLog2(text: String) {\n    fs.mkdirAll(logDir());\n    let path = logDir() + \"/log2.txt\";\n    let current = fs.readText(path).unwrapOr(\"\");\n    fs.writeText(path, current + text, .Overwrite);\n}\n#[BeforeEach]\nfn seedBad() {\n    appendLog2(\"beforeEach-throws;\");\n    throw \"seed exploded\";\n}\n#[AfterEach]\nfn sweep2() {\n    appendLog2(\"afterEach;\");\n}\n#[AfterAll]\nfn teardownBad() {\n    appendLog2(\"afterAll-throws;\");\n    assert(false, \"teardown broken\");\n}\ntest fn a_body() {\n    appendLog2(\"body;\");\n    assert(true, \"never reached\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--jobs", "1"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✗ a_one"), "{text}");
    assert!(text.contains("✗ b_two"), "{text}");
    assert!(text.contains("BeforeAll failed:"), "{text}");
    assert!(text.contains("✗ a_body"), "{text}");
    assert!(text.contains("BeforeEach failed: seed exploded"), "{text}");
    assert!(text.contains("✗ teardownBad"), "{text}");
    assert!(text.contains("AfterAll failed:"), "{text}");
    assert!(text.contains("tests: 0 passed, 4 failed in "), "{text}");
    let log1 = std::fs::read_to_string(root.join(".rnx-test-hookfail").join("log.txt"))
        .expect("log1 written");
    assert_eq!(
        log1,
        "beforeAll-fails;afterAll;beforeAll-fails;afterAll;",
        "{log1}"
    );
    let log2 = std::fs::read_to_string(root.join(".rnx-test-hookfail").join("log2.txt"))
        .expect("log2 written");
    assert_eq!(log2, "beforeEach-throws;afterEach;afterAll-throws;", "{log2}");
}

#[test]
fn test_rnx_test_snapshots_update_round_trip() {
    let (_g, root) = proj(
        "snapshots",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/snaps.rnx",
                "import { assertFileSnapshot, assertInlineSnapshot, assertSnapshot } from \"@std/testing/snapshot\";\nimport { ByteBuffer } from \"@std/bytes\";\ntest fn a_text() {\n    assertSnapshot(\"roundtrip-text\", \"line one\\nline two\\n\");\n}\ntest fn b_file() {\n    assertFileSnapshot(\"tests/goldens/frame.bytes\", ByteBuffer.fromArray([1, 2, 3]));\n}\ntest fn c_inline() {\n    assertInlineSnapshot(\"alpha-\" + \"beta\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("snapshot `roundtrip-text` not found"), "{text}");
    assert!(text.contains("file snapshot not found"), "{text}");
    assert!(text.contains("inline snapshot has no stored value"), "{text}");
    assert!(text.contains("run `rnx test -u` to create it"), "{text}");

    let (code, text) = rnx_test(&root, &["-u"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("snapshots updated: 2 written"), "{text}");
    assert!(text.contains("inline snapshots updated: 1 rewritten"), "{text}");
    let snap = std::fs::read_to_string(
        root.join("tests/__snapshots__/roundtrip-text.snap"),
    )
    .expect("text snapshot written");
    assert_eq!(snap, "line one\nline two\n");
    let golden = std::fs::read(root.join("tests/goldens/frame.bytes"))
        .expect("file golden written");
    assert_eq!(golden, vec![1, 2, 3]);
    let source = std::fs::read_to_string(root.join("tests/snaps.rnx"))
        .expect("inline source rewritten");
    assert!(source.contains("assertInlineSnapshot(\"alpha-beta\")"), "{source}");

    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 3 passed, 0 failed in "), "{text}");

    std::fs::write(
        root.join("tests/__snapshots__/roundtrip-text.snap"),
        "tampered\n",
    )
    .unwrap();
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("snapshot `roundtrip-text` mismatch"), "{text}");
    assert!(text.contains("- tampered"), "{text}");

    let (code, text) = rnx_test(&root, &["--update-snapshots"]);
    assert_eq!(code, 0, "{text}");
    let snap = std::fs::read_to_string(
        root.join("tests/__snapshots__/roundtrip-text.snap"),
    )
    .expect("text snapshot restored");
    assert_eq!(snap, "line one\nline two\n");
}

#[test]
fn test_rnx_test_bench_smoke() {
    let (_g, root) = proj(
        "benchsmoke",
        "calc",
        &[
            (
                "src/main.rnx",
                "import { blackBox } from \"@std/testing\";\nbench \"smoke-bench\" {\n    blackBox(40 + 2);\n}\nfn Main(): Int {\n    return 0;\n}\n",
            ),
            (
                "tests/t.rnx",
                "test fn test_ok() {\n    assert(true, \"ok\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("ns/iter"), "{text}");

    let (code, text) = rnx_test(&root, &["--bench"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_ok"), "{text}");
    assert!(text.contains("bench smoke_bench"), "{text}");
    assert!(text.contains("ns/iter"), "{text}");
}

fn proj_related(tag: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
    proj(
        tag,
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "src/base.rnx",
                "fn base(): Int {\n    return 40;\n}\n",
            ),
            (
                "src/lib.rnx",
                "import { base } from \"./base\";\nfn add(a: Int, b: Int): Int {\n    return a + b + base();\n}\n",
            ),
            (
                "src/other.rnx",
                "fn sub(a: Int, b: Int): Int {\n    return a - b;\n}\n",
            ),
            (
                "tests/a.rnx",
                "import { add } from \"../src/lib\";\ntest fn test_a() {\n    assert(add(1, 1) == 42, \"add broken\");\n}\n",
            ),
            (
                "tests/b.rnx",
                "import { sub } from \"../src/other\";\ntest fn test_b() {\n    assert(sub(5, 3) == 2, \"sub broken\");\n}\n",
            ),
            (
                "tests/c.rnx",
                "test fn test_c() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    )
}

#[test]
fn test_rnx_test_related_selection() {
    let (_g, root) = proj_related("related");

    let (code, text) = rnx_test(&root, &["--related", "src/base.rnx"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_a"), "{text}");
    assert!(!text.contains("test_b"), "{text}");
    assert!(!text.contains("test_c"), "{text}");
    assert!(text.contains("tests: 1 passed, 0 failed in "), "{text}");

    let (code, text) = rnx_test(&root, &["--related", "src/other.rnx"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_b"), "{text}");
    assert!(!text.contains("test_a"), "{text}");

    let (code, text) = rnx_test(&root, &["--related", "tests/a.rnx", "--list"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests/a.rnx > test_a"), "{text}");
    assert!(!text.contains("test_b"), "{text}");

    let (code, text) = rnx_test(&root, &["--related", "src/main.rnx"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("no tests related to the changed files"), "{text}");
}

fn git_ok(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn test_rnx_test_changed_since_selection() {
    if std::process::Command::new("git").arg("--version").output().is_err() {
        eprintln!("skip: git unavailable");
        return;
    }
    let (_g, root) = proj_related("changedsince");
    git_ok(&root, &["init", "-q"]);
    git_ok(&root, &["add", "-A"]);
    git_ok(
        &root,
        &[
            "-c", "user.email=t@example.com", "-c", "user.name=t", "commit", "-q", "-m", "seed",
        ],
    );
    std::fs::write(
        root.join("src/lib.rnx"),
        "import { base } from \"./base\";\nfn add(a: Int, b: Int): Int {\n    return a + b + base() + 0;\n}\n",
    )
    .unwrap();

    let (code, text) = rnx_test(&root, &["--changed-since", "HEAD"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("✓ test_a"), "{text}");
    assert!(!text.contains("✓ test_b"), "{text}");
    assert!(!text.contains("✓ test_c"), "{text}");

    let (code, text) = rnx_test(&root, &["--changed-since", "no-such-ref"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("--related"), "{text}");

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let out = std::process::Command::new(rnx)
        .arg("test")
        .arg("--changed-since")
        .arg("HEAD")
        .current_dir(&root)
        .env("PATH", "/nonexistent-rnx-test-dir")
        .output()
        .unwrap();
    assert_eq!(out.status.code().unwrap(), 1);
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("needs `git` on PATH"), "{text}");
    assert!(text.contains("--related"), "{text}");
}

#[test]
fn test_rnx_test_watch_reruns_related_only() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let (_g, root) = proj_related("watch");
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let mut cmd = std::process::Command::new(rnx);
    cmd.arg("test")
        .arg("--watch")
        .current_dir(&root)
        .env("RNX_TEST_WATCH", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child =
        crate::scratch::ChildGuard::spawn(&mut cmd).expect("spawn watch");
    let mut stdin = child.stdin.take().expect("watch stdin");
    let stdout = child.stdout.take().expect("watch stdout");
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(line.trim_end_matches(['\n', '\r']).to_string()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut text = String::new();
    let wait_for = |needle: &str, text: &mut String, rx: &mpsc::Receiver<String>| {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !text.contains(needle) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for `{needle}`:\n{text}"
            );
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    text.push_str(&line);
                    text.push('\n');
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("watch exited while waiting for `{needle}`:\n{text}")
                }
            }
        }
    };
    wait_for("Waiting for file changes", &mut text, &rx);
    assert!(text.contains("✓ test_a"), "{text}");
    assert!(text.contains("✓ test_b"), "{text}");
    assert!(text.contains("tests: 3 passed, 0 failed in "), "{text}");

    std::fs::write(
        root.join("src/lib.rnx"),
        "import { base } from \"./base\";\n// touched by the watch test\nfn add(a: Int, b: Int): Int {\n    return a + b + base();\n}\n",
    )
    .unwrap();
    wait_for("changed:", &mut text, &rx);
    {
        let deadline = Instant::now() + Duration::from_secs(120);
        while text.matches("Waiting for file changes").count() < 2 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the rerun:\n{text}"
            );
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    text.push_str(&line);
                    text.push('\n');
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("watch exited during the rerun:\n{text}")
                }
            }
        }
    }
    let segments: Vec<&str> = text.splitn(2, "changed:").collect();
    let after_change = segments.get(1).copied().unwrap_or("");
    assert!(after_change.contains("✓ test_a"), "{text}");
    assert!(after_change.contains("tests: 1 passed, 0 failed in "), "{text}");
    assert!(!after_change.contains("✓ test_b"), "{text}");

    writeln!(stdin, "q").unwrap();
    let _ = stdin.flush();
    let status = child.wait().expect("watch exit");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn test_rnx_test_coverage_numbers_and_threshold() {
    let (_g, root) = proj(
        "coverage",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "src/lib.rnx",
                "fn used(x: Int): Int {\n    return x + 1;\n}\nfn unused(x: Int): Int {\n    let a = x + 1;\n    let b = a + 2;\n    return b + 3;\n}\n",
            ),
            (
                "tests/t.rnx",
                "import { used } from \"../src/lib\";\ntest fn test_used() {\n    assert(used(41) == 42, \"used broken\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &["--coverage"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("% Coverage report from interpreter counters"), "{text}");
    let lib_row = text
        .lines()
        .find(|line| line.starts_with("src/lib.rnx"))
        .expect("lib coverage row");
    assert!(lib_row.contains("5-7"), "unused lines 5-7 uncovered: {lib_row}");
    assert!(
        text.contains("coverage: interpreter counters only"),
        "{text}"
    );
    let lcov = std::fs::read_to_string(root.join(".rnx-cache/coverage/lcov.info"))
        .expect("lcov written");
    assert!(lcov.contains("SF:src/lib.rnx"), "{lcov}");
    assert!(lcov.contains("DA:2,1"), "{lcov}");
    assert!(lcov.contains("DA:6,0"), "{lcov}");
    let json = std::fs::read_to_string(root.join(".rnx-cache/coverage/coverage.json"))
        .expect("coverage json written");
    assert!(json.contains("\"schema\":1"), "{json}");
    assert!(json.contains("\"uncovered_lines\":[5,6,7]"), "{json}");

    let (code, text) = rnx_test(&root, &["--coverage", "--coverage-threshold", "100"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("does not meet threshold (100%)"), "{text}");

    let (code, text) = rnx_test(&root, &["--backend", "cranelift", "--coverage"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("% Coverage report from interpreter counters"), "{text}");
}

#[test]
fn test_rnx_test_concurrent_failure_attribution_in_order() {
    let (_g, root) = proj(
        "concserial",
        "calc",
        &[
            ("src/main.rnx", MAIN),
            (
                "tests/conc.rnx",
                "#[Concurrent]\ntest fn test_a_passes() {\n    assert(true, \"no\");\n}\n#[Concurrent]\ntest fn test_b_fails() {\n    assert(1 == 2, \"b broken\");\n}\n#[Concurrent]\ntest fn test_c_passes() {\n    assert(true, \"no\");\n}\n",
            ),
        ],
    );
    let (code, text) = rnx_test(&root, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("✓ test_a_passes"), "{text}");
    assert!(text.contains("✗ test_b_fails"), "{text}");
    assert!(text.contains("b broken"), "{text}");
    assert!(text.contains("✓ test_c_passes"), "{text}");
    assert!(text.contains("tests: 2 passed, 1 failed in "), "{text}");
    let a_at = text.find("test_a_passes").expect("a listed");
    let b_at = text.find("test_b_fails").expect("b listed");
    let c_at = text.find("test_c_passes").expect("c listed");
    assert!(a_at < b_at && b_at < c_at, "results keep file order: {text}");
}

#[test]
fn test_rnx_test_concurrent_tests_actually_overlap() {
    if std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) < 2 {
        eprintln!("skip: needs at least 2 cores");
        return;
    }
    let body = |name: &str| {
        format!(
            "test fn {name}_waits() {{\n    let start = Date.now().getTime();\n    mark(\"{name}\");\n    assert(waitAll(), \"barrier timed out\");\n    sleep(new Duration(1500000000)).wait();\n    let end = Date.now().getTime();\n    fs.writeText(sharedDir() + \"/{name}-span\", \"${{start}}:${{end}}\", .Overwrite);\n    assert(end - start >= 1400, \"slept past the barrier\");\n}}\n"
        )
    };
    let src = format!(
        "import fs from \"@std/fs\";\nimport {{ Date, Duration, sleep }} from \"@std/time\";\nimport {{ Env }} from \"@std/env\";\nfn sharedDir(): String {{\n    return Env.cwd() + \"/.rnx-conc-mark\";\n}}\nfn mark(name: String) {{\n    fs.mkdirAll(sharedDir());\n    fs.writeText(sharedDir() + \"/\" + name, \"x\", .Overwrite);\n}}\nfn allMarked(): Bool {{\n    return fs.exists(sharedDir() + \"/a\") && fs.exists(sharedDir() + \"/b\") && fs.exists(sharedDir() + \"/c\") && fs.exists(sharedDir() + \"/d\");\n}}\nfn waitAll(): Bool {{\n    let deadline = Date.now().getTime() + 30000;\n    while Date.now().getTime() < deadline {{\n        if allMarked() {{\n            return true;\n        }}\n        sleep(new Duration(10000000)).wait();\n    }}\n    return false;\n}}\n{}{}{}{}",
        body("a"),
        body("b"),
        body("c"),
        body("d"),
    );
    let (_g, root) = proj(
        "concbarrier",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/conc.rnx", &src)],
    );
    let (code, text) = rnx_test(&root, &["--jobs", "4"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 4 passed, 0 failed in "), "{text}");
    let mut max_start = i64::MIN;
    let mut min_end = i64::MAX;
    for name in ["a", "b", "c", "d"] {
        let span = std::fs::read_to_string(root.join(".rnx-conc-mark").join(format!("{name}-span")))
            .expect("span written");
        let (start, end) = span.trim().split_once(':').expect("span shape");
        max_start = max_start.max(start.trim().parse().expect("start ms"));
        min_end = min_end.min(end.trim().parse().expect("end ms"));
    }
    assert!(
        max_start < min_end,
        "all four intervals share an instant ({max_start} < {min_end})"
    );
}

#[test]
fn test_rnx_test_concurrent_wall_time_beats_serial() {
    let bodies = |serial_group: bool| {
        let mut src = String::from(
            "import { Duration, sleep } from \"@std/time\";\n",
        );
        for name in ["a", "b", "c", "d"] {
            if serial_group {
                src.push_str("#[Serial]\n");
            }
            src.push_str(&format!(
                "test fn {name}_sleeps() {{\n    sleep(new Duration(1200000000)).wait();\n    assert(true, \"no\");\n}}\n"
            ));
        }
        src
    };
    let (_g1, serial_root) = proj(
        "concserialwall",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/conc.rnx", &bodies(true))],
    );
    let (_g2, conc_root) = proj(
        "concwall",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/conc.rnx", &bodies(false))],
    );
    let started = std::time::Instant::now();
    let (code, text) = rnx_test(&serial_root, &["--jobs", "4"]);
    let serial_elapsed = started.elapsed();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 4 passed, 0 failed in "), "{text}");

    let started = std::time::Instant::now();
    let (code, text) = rnx_test(&conc_root, &["--jobs", "4"]);
    let conc_elapsed = started.elapsed();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 4 passed, 0 failed in "), "{text}");

    if std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) >= 2 {
        assert!(
            conc_elapsed + std::time::Duration::from_millis(1000) < serial_elapsed,
            "concurrent wall {conc_elapsed:?} should beat serial wall {serial_elapsed:?} by over a second"
        );
    }
}

#[test]
fn test_rnx_test_serial_group_shares_state_in_order() {
    let src = "import fs from \"@std/fs\";\nimport { tempDir } from \"@std/testing/snapshot\";\nimport { Env } from \"@std/env\";\nfn groupDirRel(): String {\n    return Env.cwd() + \"/.rnx-group\";\n}\nfn groupDir(): String {\n    return fs.readText(groupDirRel() + \"/dir.txt\").unwrapOr(\"\");\n}\nfn appendLog(text: String) {\n    fs.mkdirAll(groupDirRel());\n    let current = fs.readText(groupDirRel() + \"/log.txt\").unwrapOr(\"\");\n    fs.writeText(groupDirRel() + \"/log.txt\", current + text, .Overwrite);\n}\n#[Serial]\ntest fn a_create() {\n    let dir = tempDir();\n    fs.mkdirAll(groupDirRel());\n    fs.writeText(groupDirRel() + \"/dir.txt\", dir, .Overwrite);\n    fs.writeText(dir + \"/note.txt\", \"created\", .Overwrite);\n    appendLog(\"a;\");\n    assert(fs.readText(dir + \"/note.txt\").unwrapOr(\"\") == \"created\", \"created\");\n}\n#[Serial]\ntest fn b_update() {\n    let dir = groupDir();\n    assert(dir != \"\", \"group dir recorded\");\n    appendLog(\"b;\");\n    assert(fs.readText(dir + \"/note.txt\").unwrapOr(\"\") == \"created\", \"update observes create\");\n    fs.writeText(dir + \"/note.txt\", \"updated\", .Overwrite);\n}\n#[Serial]\ntest fn c_delete() {\n    let dir = groupDir();\n    appendLog(\"c;\");\n    assert(fs.readText(dir + \"/note.txt\").unwrapOr(\"\") == \"updated\", \"delete observes update\");\n    fs.removeAll(dir);\n    assert(!fs.exists(dir + \"/note.txt\"), \"deleted\");\n}\ntest fn d_parallel_isolated() {\n    let dir = tempDir();\n    assert(!fs.exists(dir + \"/note.txt\"), \"fresh temp dir\");\n    assert(true, \"isolated\");\n}\n";
    let (_g, root) = proj(
        "serialgroup",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/group.rnx", src)],
    );
    let (code, text) = rnx_test(&root, &["--jobs", "4"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 4 passed, 0 failed in "), "{text}");
    let log = std::fs::read_to_string(root.join(".rnx-group").join("log.txt"))
        .expect("group log written");
    assert_eq!(log, "a;b;c;", "{log}");
    let dir = std::fs::read_to_string(root.join(".rnx-group").join("dir.txt"))
        .expect("group dir recorded");
    assert!(!std::path::Path::new(dir.trim()).join("note.txt").exists());
}

#[test]
fn test_rnx_test_serial_group_overlaps_parallel_work() {
    if std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) < 2 {
        eprintln!("skip: needs at least 2 cores");
        return;
    }
    let grouped = "import { Duration, sleep } from \"@std/time\";\n#[Serial]\ntest fn a_group_one() {\n    sleep(new Duration(3000000000)).wait();\n    assert(true, \"one\");\n}\n#[Serial]\ntest fn b_group_two() {\n    sleep(new Duration(3000000000)).wait();\n    assert(true, \"two\");\n}\ntest fn c_parallel_sleep() {\n    sleep(new Duration(3000000000)).wait();\n    assert(true, \"parallel\");\n}\n";
    let all_serial = "import { Duration, sleep } from \"@std/time\";\n#[Serial]\ntest fn a_group_one() {\n    sleep(new Duration(3000000000)).wait();\n    assert(true, \"one\");\n}\n#[Serial]\ntest fn b_group_two() {\n    sleep(new Duration(3000000000)).wait();\n    assert(true, \"two\");\n}\n#[Serial]\ntest fn c_parallel_sleep() {\n    sleep(new Duration(3000000000)).wait();\n    assert(true, \"parallel\");\n}\n";
    let (_g1, grouped_root) = proj(
        "groupoverlap",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/sleeps.rnx", grouped)],
    );
    let (_g2, serial_root) = proj(
        "groupoverlapall",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/sleeps.rnx", all_serial)],
    );
    let started = std::time::Instant::now();
    let (code, text) = rnx_test(&grouped_root, &["--jobs", "4"]);
    let grouped_elapsed = started.elapsed();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 3 passed, 0 failed in "), "{text}");

    let started = std::time::Instant::now();
    let (code, text) = rnx_test(&serial_root, &["--jobs", "4"]);
    let serial_elapsed = started.elapsed();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 3 passed, 0 failed in "), "{text}");

    assert!(
        grouped_elapsed + std::time::Duration::from_millis(1200) < serial_elapsed,
        "group wall {grouped_elapsed:?} should beat all-serial wall {serial_elapsed:?} by over 1200 ms"
    );
}

#[test]
fn test_rnx_test_two_serial_groups_are_independent() {
    let src = "import fs from \"@std/fs\";\nimport { tempDir } from \"@std/testing/snapshot\";\nimport { Env } from \"@std/env\";\nfn groupsDir(): String {\n    return Env.cwd() + \"/.rnx-two-groups\";\n}\nfn savePath(name: String, path: String) {\n    fs.mkdirAll(groupsDir());\n    fs.writeText(groupsDir() + \"/\" + name + \".txt\", path, .Overwrite);\n}\nfn loadPath(name: String): String {\n    return fs.readText(groupsDir() + \"/\" + name + \".txt\").unwrapOr(\"\");\n}\n#[Serial]\ntest fn a_first_group() {\n    let dir = tempDir();\n    savePath(\"g1\", dir);\n    fs.writeText(dir + \"/token.txt\", \"one\", .Overwrite);\n    assert(fs.readText(dir + \"/token.txt\").unwrapOr(\"\") == \"one\", \"first group token\");\n}\ntest fn b_between_parallel() {\n    let dir = tempDir();\n    assert(!fs.exists(dir + \"/token.txt\"), \"parallel test starts empty\");\n    assert(true, \"between\");\n}\n#[Serial]\ntest fn c_second_group() {\n    let dir = tempDir();\n    savePath(\"g2\", dir);\n    assert(!fs.exists(dir + \"/token.txt\"), \"second group starts empty\");\n    fs.writeText(dir + \"/token.txt\", \"two\", .Overwrite);\n}\n#[Serial]\ntest fn d_second_group_reads_own() {\n    let dir = loadPath(\"g2\");\n    assert(dir != \"\", \"second group dir recorded\");\n    assert(fs.readText(dir + \"/token.txt\").unwrapOr(\"\") == \"two\", \"second group sees its own token\");\n    assert(dir != loadPath(\"g1\"), \"groups use different dirs\");\n}\n";
    let (_g, root) = proj(
        "twogroups",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/groups.rnx", src)],
    );
    let (code, text) = rnx_test(&root, &["--jobs", "4"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 4 passed, 0 failed in "), "{text}");
    let g1 = std::fs::read_to_string(root.join(".rnx-two-groups").join("g1.txt"))
        .expect("first group dir recorded");
    let g2 = std::fs::read_to_string(root.join(".rnx-two-groups").join("g2.txt"))
        .expect("second group dir recorded");
    assert_ne!(g1.trim(), g2.trim());
}

#[test]
fn test_rnx_test_parallel_tests_get_isolated_sandboxes() {
    let src = "import fs from \"@std/fs\";\nimport { Duration, sleep } from \"@std/time\";\nfn writeAndCheck(content: String) {\n    assert(fs.writeText(\"shared.txt\", content, .Overwrite).isOk(), \"write shared.txt\");\n    sleep(new Duration(300000000)).wait();\n    assert(fs.readText(\"shared.txt\").unwrap() == content, \"own content survives parallel writes\");\n}\ntest fn a_writes_alpha() {\n    writeAndCheck(\"alpha\");\n}\ntest fn b_writes_beta() {\n    writeAndCheck(\"beta\");\n}\n";
    let (_g, root) = proj(
        "sandboxparallel",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/sandbox.rnx", src)],
    );
    let (code, text) = rnx_test(&root, &["--jobs", "2"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 2 passed, 0 failed in "), "{text}");
    assert!(
        !root.join("shared.txt").exists(),
        "relative writes stay in the sandbox, not the package root"
    );
}

#[test]
fn test_rnx_test_serial_group_shares_one_sandbox_and_cleans_up() {
    let src = "import fs from \"@std/fs\";\nimport { Env } from \"@std/env\";\n#[Serial]\ntest fn a_writes_group_file() {\n    assert(Env.get(\"RNX_TEST_SANDBOX\") != \"\", \"sandbox env set for serial unit\");\n    fs.writeText(Env.cwd() + \"/sandbox-path.txt\", Env.get(\"RNX_TEST_SANDBOX\"), .Overwrite);\n    assert(fs.writeText(\"group.txt\", \"from-a\", .Overwrite).isOk(), \"write group.txt\");\n}\n#[Serial]\ntest fn b_reads_group_file() {\n    assert(fs.readText(\"group.txt\").unwrap() == \"from-a\", \"serial group shares one sandbox\");\n}\ntest fn c_parallel_starts_empty() {\n    assert(!fs.exists(\"group.txt\"), \"parallel unit has its own sandbox\");\n}\n";
    let (_g, root) = proj(
        "sandboxserial",
        "calc",
        &[("src/main.rnx", MAIN), ("tests/sandbox.rnx", src)],
    );
    let (code, text) = rnx_test(&root, &["--jobs", "2"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tests: 3 passed, 0 failed in "), "{text}");
    let sandbox = std::fs::read_to_string(root.join("sandbox-path.txt"))
        .expect("serial test recorded its sandbox path");
    assert!(
        !std::path::Path::new(sandbox.trim()).exists(),
        "sandbox directory removed after the unit completes: {}",
        sandbox.trim()
    );
    assert!(
        !root.join("group.txt").exists(),
        "relative writes stay in the sandbox, not the package root"
    );
}

#[test]
fn test_rnx_test_html_reporter() {
    let (_g, root) = proj_pass_fail("htmlrep");
    let (code, text) = rnx_test(&root, &["--reporter", "html"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("<table>"), "{text}");
    assert!(text.contains("test_math"), "{text}");
    assert!(text.contains("math broken"), "{text}");
}

#[test]
fn test_rnx_test_github_actions_auto_reporter() {
    let (_g, root) = proj_pass_fail("ghauto");
    let summary_path = root.join("gh-summary.md");
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let out = std::process::Command::new(rnx)
        .arg("test")
        .current_dir(&root)
        .env("GITHUB_ACTIONS", "true")
        .env("GITHUB_STEP_SUMMARY", &summary_path)
        .output()
        .unwrap();
    assert_eq!(out.status.code().unwrap(), 1);
    let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
    assert!(text.contains("::error"), "{text}");
    assert!(text.contains("test_math"), "{text}");
    let summary = std::fs::read_to_string(&summary_path).expect("step summary written");
    assert!(summary.contains("### rnx test"), "{summary}");
    assert!(summary.contains("test_math"), "{summary}");
}
