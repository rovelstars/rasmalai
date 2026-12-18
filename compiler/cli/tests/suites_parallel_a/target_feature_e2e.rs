use std::path::Path;
use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn vendor_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../stdlib/src")
}

fn write_package(dir: &Path, name: &str, src: &str) {
    std::fs::write(
        dir.join("Project.config"),
        format!(
            "export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\"\n    }},\n    entries: {{ main: \"src/main.rnx\" }}\n}}\n"
        ),
    )
    .unwrap();
    let src_dir = dir.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("main.rnx"), src).unwrap();
}

fn run_backend(src: &str, backend: &str) -> std::process::Output {
    let dir = crate::scratch::dir("target-feature-run");
    write_package(&dir, "tfpkg", src);
    Command::new(rnx())
        .args(["run", "--backend", backend])
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor_dir())
        .current_dir(&dir)
        .output()
        .unwrap()
}

fn combined(out: &std::process::Output) -> String {
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    text
}

// Variant order is the register number: Ymm0 must stay at index 16.
const YMM_SRC: &str = "enum Reg {\n    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,\n    R8, R9, R10, R11, R12, R13, R14, R15,\n    Ymm0, Ymm1\n}\n\nclass X86Asm {}\n\n#[TargetFeature(\"avx2\")]\nfn ymmWork(): Int {\n    unsafe {\n        X86Asm.mov(Reg.Rax, 41);\n        X86Asm.vmovdqu(Reg.Ymm0, Reg.Ymm1);\n        X86Asm.vpaddb(Reg.Ymm0, Reg.Ymm0, Reg.Ymm0);\n        return X86Asm.read(Reg.Rax);\n    }\n}\n\nfn Main(): Int {\n    if ymmWork() == 41 {\n        return 42;\n    }\n    return 7;\n}\n";

const UNKNOWN_SRC: &str = "#[TargetFeature(\"bogus123\")]\nfn featured(): Int {\n    return 41;\n}\n\nfn Main(): Int {\n    return featured();\n}\n";

#[test]
fn llvm_avx_ymm_with_target_feature() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(YMM_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(42), "{text}");
}

#[test]
fn cranelift_rejects_target_feature() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(YMM_SRC, "cranelift");
    let text = combined(&out);
    assert_ne!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("E108"), "{text}");
    assert!(text.contains("TargetFeature"), "{text}");
}

#[test]
fn unknown_target_feature_is_e108() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(UNKNOWN_SRC, "llvm");
    let text = combined(&out);
    assert_ne!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("E108"), "{text}");
    assert!(text.contains("bogus123"), "{text}");
}
