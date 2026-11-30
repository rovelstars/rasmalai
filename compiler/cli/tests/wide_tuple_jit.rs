#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::process::Command;

const SOURCE: &str = "\
fn four(): (Int, Int, Int, Int) {\n\
    return (1, 2, 3, 4);\n\
}\n\
fn Main(): Int {\n\
    let (a, b, c, d) = four();\n\
    println!(a + b + c + d);\n\
    return 0;\n\
}\n";

#[test]
fn wide_tuple_return_compiles_in_both_jit_backends() {
    let dir = crate::scratch::dir("wide-tuple-jit");
    let source = dir.join("main.rnx");
    std::fs::write(&source, SOURCE).unwrap();
    for backend in ["cranelift", "llvm"] {
        let output = Command::new(env!("CARGO_BIN_EXE_rnx"))
            .args(["run", "--backend", backend])
            .arg(&source)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend} failed: {stderr}");
        assert_eq!(stdout, "10\n", "{backend} stdout mismatch: {stdout}");
    }
}
