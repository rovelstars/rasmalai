use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn fresh_dir(tag: &str) -> crate::scratch::Scratch {
    crate::scratch::dir(&format!("regex-{tag}"))
}

fn run_backend(dir: &std::path::Path, src: &str, backend: Option<&str>) -> std::process::Output {
    let prog = dir.join("main.rnx");
    std::fs::write(&prog, src).unwrap();
    let mut cmd = Command::new(rnx());
    cmd.arg("run").env("NO_COLOR", "1");
    if let Some(b) = backend {
        cmd.arg("--backend").arg(b);
    }
    cmd.arg(&prog);
    cmd.output().unwrap()
}

fn expect_backends(tag: &str, src: &str, want: &str) {
    for backend in [Some("interpreter"), Some("cranelift"), Some("llvm")] {
        let dir = fresh_dir(&format!("{tag}-{}", backend.unwrap_or("interp")));
        let out = run_backend(&dir, src, backend);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{tag} {:?} failed: {stderr}", backend);
        assert_eq!(stdout, want, "{tag} {:?} stdout mismatch", backend);
    }
}

fn expect_failure_everywhere(tag: &str, src: &str, want_err: &str) {
    for backend in [Some("interpreter"), Some("cranelift"), Some("llvm")] {
        let dir = fresh_dir(&format!("{tag}-{}", backend.unwrap_or("interp")));
        let out = run_backend(&dir, src, backend);
        assert!(!out.status.success(), "{tag} {:?} unexpectedly succeeded", backend);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let combined = format!("{stdout}{stderr}");
        assert!(
            combined.contains(want_err),
            "{tag} {:?} missing `{want_err}` in: {combined}",
            backend
        );
    }
}

const MATCH_AND_GROUPS: &str = r#"import { Pattern } from "@std/regex";

fn Main(): Int {
    static let ORDER_ID: Pattern = Pattern.compile("(?<id>\\d+)");
    println!(ORDER_ID.isMatch("order 42 shipped"));
    println!(ORDER_ID.isMatch("no digits"));
    let m = "order 42 shipped".search(ORDER_ID);
    println!(m?.text, m?.start, m?.end);
    println!(m?.groupNamed("id") ?? "none");
    println!(m?.group(1) ?? "none");
    println!(m?.group(9) == null);
    println!(ORDER_ID.captureCount(), ORDER_ID.groupNames().join(","));
    let all = ORDER_ID.findMatches("a1 b22 c333");
    println!(all.length(), all[2].text);
    let limited = ORDER_ID.findMatches("a1 b22 c333", 2);
    println!(limited.length());
    let none = ORDER_ID.search("plain");
    println!(none == null);
    return 0;
}
"#;

#[test]
fn regex_match_and_groups() {
    expect_backends(
        "match",
        MATCH_AND_GROUPS,
        "true\nfalse\n42 6 8\n42\n42\ntrue\n1 id\n3 333\n2\ntrue\n",
    );
}

const REPLACE_AND_SPLIT: &str = r#"import { Pattern, RegexMatch } from "@std/regex";

fn Main(): Int {
    let pair = Pattern.compile("(\\w+)@(\\w+)");
    println!(pair.replaceFirst("user@host x@y", "$2/$1"));
    println!(pair.replaceAllMatches("user@host x@y", "$$"));
    let digits = Pattern.compile("\\d+");
    println!(digits.replaceAllBy("a1 b22", (m: RegexMatch): String => "[" + m.text + "]"));
    let spaces = Pattern.compile("\\s+");
    println!(spaces.splitMatches("a  b c").join("|"));
    println!(Pattern.compile(",").splitMatches("a,b,c", 2).join("|"));
    let lit = Pattern.literalText("a.b");
    println!(lit.isMatch("a.b"), lit.isMatch("axb"));
    println!("abc123".replaceAllMatches(digits, "X"));
    println!("a  b".splitMatches(spaces).join("|"));
    return 0;
}
"#;

#[test]
fn regex_replace_and_split() {
    expect_backends(
        "replace",
        REPLACE_AND_SPLIT,
        "host/user x@y\n$ $\na[1] b[22]\na|b|c\na|b,c\ntrue false\nabcX\na|b\n",
    );
}

const OPTIONAL_AND_UNICODE: &str = r#"import { Pattern } from "@std/regex";

fn Main(): Int {
    let opt = Pattern.compile("(a)(b)?");
    let m = opt.search("xa");
    println!(m?.group(2) == null);
    println!(m?.group(1) ?? "none");
    let word = Pattern.compile("(?<word>b.r)");
    let w = word.search("aé bor");
    println!(w?.start, w?.end, w?.groupNamed("word") ?? "none");
    println!("héllo42".matches(word) == false);
    println!("héllo".indexOf("llo"));
    return 0;
}
"#;

#[test]
fn regex_optional_groups_and_unicode_spans() {
    expect_backends("unicode", OPTIONAL_AND_UNICODE, "true\na\n3 6 bor\ntrue\n2\n");
}

const TRY_COMPILE: &str = r#"import { Pattern } from "@std/regex";

fn Main(): Int {
    let bad = "[unclosed";
    let r = Pattern.tryCompile(bad);
    println!(r.isErr(), r.isOk());
    switch r {
        case .Err(e): println!(e.slice(0, 16)); pass;
        case .Ok(p): println!(p.isMatch("x")); pass;
    }
    let good = Pattern.tryCompile("\\d+");
    println!(good.isOk());
    println!(good.unwrap().search("abc123")?.text);
    return 0;
}
"#;

#[test]
fn regex_try_compile_reports_errors() {
    expect_backends("trycompile", TRY_COMPILE, "true false\ninvalid regex: r\ntrue\n123\n");
}

const BAD_DYNAMIC: &str = r#"import { Pattern } from "@std/regex";

fn Main(): Int {
    let bad = "[unclosed";
    let p = Pattern.compile(bad);
    println!(p.isMatch("x"));
    return 0;
}
"#;

#[test]
fn regex_compile_aborts_on_bad_dynamic_pattern() {
    expect_failure_everywhere("baddynamic", BAD_DYNAMIC, "invalid regex");
}
