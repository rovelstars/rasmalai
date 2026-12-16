use cli::{RunOutcome, run_source};
use diagnostics::Code;
use std::path::PathBuf;
use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn write_prog(dir: &std::path::Path, body: &str) -> PathBuf {
    let p = dir.join("main.rnx");
    std::fs::write(&p, body).unwrap();
    p
}

fn run_both_backends(src: &str, tag: &str) -> (String, String) {
    let dir = crate::scratch::dir(tag);
    let prog = write_prog(&dir, src);
    let mut outs = Vec::new();
    for backend in ["cranelift", "llvm"] {
        let out = Command::new(rnx())
            .arg("run")
            .arg("--backend")
            .arg(backend)
            .arg(&prog)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{backend} {tag}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outs.push(String::from_utf8(out.stdout).unwrap());
    }
    (outs[0].clone(), outs[1].clone())
}

fn compile_failure(src: &str) -> Vec<diagnostics::Diagnostic> {
    match run_source(src, "Main", Vec::new()) {
        cli::RunResult {
            outcome: RunOutcome::Compile(failure),
            ..
        } => failure.diags,
        _ => panic!("expected compile failure"),
    }
}

#[test]
fn union_e2e_config_switch_both_backends() {
    let src = "fn describe(v: String | Int | Bool): String {\n    switch v {\n    case .String(s): return \"text:\" + s;\n    case .Int(n): return \"int\";\n    case .Bool(b): return \"bool\";\n    }\n}\nfn Main(): Int {\n    println!(describe(\"cfg\"));\n    println!(describe(42));\n    println!(describe(true));\n    return 0;\n}\n";
    let (cran, llvm) = run_both_backends(src, "union-cfg");
    assert_eq!(cran, "text:cfg\nint\nbool\n", "cranelift");
    assert_eq!(llvm, cran, "llvm");
}

#[test]
fn union_e2e_is_narrowing_both_backends() {
    let src = "fn show(x: Int | String): Int {\n    if x is Int { return x + 1; }\n    if x is String { return x.length; }\n    return 0;\n}\nfn Main(): Int {\n    println!(show(41));\n    println!(show(\"abcd\"));\n    return 0;\n}\n";
    let (cran, llvm) = run_both_backends(src, "union-is");
    assert_eq!(cran, "42\n4\n", "cranelift");
    assert_eq!(llvm, cran, "llvm");
}

#[test]
fn union_e2e_switch_is_patterns_both_backends() {
    let src = "fn show(x: Int | String): Int {\n    switch x {\n    case is Int: return x + 10;\n    case is String: return x.length;\n    }\n}\nfn Main(): Int {\n    println!(show(5));\n    println!(show(\"abc\"));\n    return 0;\n}\n";
    let (cran, llvm) = run_both_backends(src, "union-switchis");
    assert_eq!(cran, "15\n3\n", "cranelift");
    assert_eq!(llvm, cran, "llvm");
}

#[test]
fn union_e2e_array_of_unions_both_backends() {
    let src = "fn Main(): Int {\n    let xs: Array<Int | Float> = [1, 2.5, 3];\n    let total = 0.0;\n    for v in xs {\n    switch v {\n    case .Int(n): total = total + Float(n); pass;\n    case .Float(f): total = total + f; pass;\n    }\n    }\n    println!(total);\n    return 0;\n}\n";
    let (cran, llvm) = run_both_backends(src, "union-array");
    assert_eq!(cran, "6.5\n", "cranelift");
    assert_eq!(llvm, cran, "llvm");
}

#[test]
fn union_e2e_map_member_both_backends() {
    let src = "import { Map } from \"@std/collections\";\nfn show(v: String | Map<String, Int>): Int {\n    switch v {\n    case .String(s): return s.length;\n    case .Map(m): return m.len();\n    }\n}\nfn Main(): Int {\n    let m = new Map<String, Int>();\n    m.set(\"a\", 1);\n    println!(show(\"hello\"));\n    println!(show(m));\n    return 0;\n}\n";
    let (cran, llvm) = run_both_backends(src, "union-map");
    assert_eq!(cran, "5\n1\n", "cranelift");
    assert_eq!(llvm, cran, "llvm");
}

#[test]
fn union_switch_missing_case_errors() {
    let src = "fn show(x: Int | String): Int {\n    switch x {\n    case .Int(n): return n;\n    }\n}\nfn Main(): Int { return show(1); }\n";
    let diags = compile_failure(src);
    assert!(
        diags.iter().any(|d| d.code == Code::E108 && d.message.contains("non-exhaustive")),
        "{diags:?}"
    );
}

#[test]
fn union_non_member_assignment_errors_e205() {
    let src = "fn Main(): Int {\n    let x: Int | String = 42;\n    x = true;\n    return 0;\n}\n";
    let diags = compile_failure(src);
    assert!(diags.iter().any(|d| d.code == Code::E205), "{diags:?}");
}
