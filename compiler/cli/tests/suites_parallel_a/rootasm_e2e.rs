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
    let dir = crate::scratch::dir("rootasm-run");
    write_package(&dir, "rootasmpkg", src);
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

// Variant order is the register number: Rax must stay at index 0 and
// None at index 32, matching the @std/hardware/asm/x86_64 Reg enum.
const ROOTASM_SRC: &str = "enum Reg {\n    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,\n    R8, R9, R10, R11, R12, R13, R14, R15,\n    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,\n    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,\n    None\n}\n\nclass X86Asm {}\n\n#[RootASM]\nunsafe fn fortyOne(): Int {\n    X86Asm.mov(Reg.Rax, 41);\n    X86Asm.ret();\n}\n\nfn Main(): Int {\n    unsafe {\n        return fortyOne();\n    }\n}\n";

#[test]
fn llvm_rootasm_returns_value() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(ROOTASM_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(41), "{text}");
}

const LABEL_LOOP_SRC: &str = "enum Reg {\n    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,\n    R8, R9, R10, R11, R12, R13, R14, R15,\n    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,\n    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,\n    None\n}\n\nclass X86Asm {}\n\n#[RootASM]\nunsafe fn countTo41(): Int {\n    X86Asm.mov(Reg.Rax, 0);\n    X86Asm.mov(Reg.Rcx, 41);\n    label(again);\n    X86Asm.add(Reg.Rax, 1);\n    X86Asm.cmp(Reg.Rax, Reg.Rcx);\n    X86Asm.jne(again);\n    X86Asm.ret();\n}\n\nfn Main(): Int {\n    unsafe {\n        return countTo41();\n    }\n}\n";

#[test]
fn llvm_rootasm_label_loop() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(LABEL_LOOP_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(41), "{text}");
}

const SYM_CALL_SRC: &str = "enum Reg {\n    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,\n    R8, R9, R10, R11, R12, R13, R14, R15,\n    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,\n    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,\n    None\n}\n\nclass X86Asm {}\n\n#[RootASM]\nunsafe fn fortyOne(): Int {\n    X86Asm.mov(Reg.Rax, 41);\n    X86Asm.ret();\n}\n\nfn Main(): Int {\n    unsafe {\n        X86Asm.call(sym(fortyOne));\n        return X86Asm.read(Reg.Rax);\n    }\n}\n";

#[test]
fn llvm_sym_call() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(SYM_CALL_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(41), "{text}");
}

const IMPLICIT_SRC: &str = "enum Reg {\n    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,\n    R8, R9, R10, R11, R12, R13, R14, R15,\n    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,\n    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,\n    None\n}\n\nclass X86Asm {}\n\nfn Main(): Int {\n    unsafe {\n        X86Asm.mov(Reg.Rax, 100);\n        X86Asm.mov(Reg.Rdx, 0);\n        X86Asm.mov(Reg.Rdi, 7);\n        X86Asm.div(Reg.Rdi);\n        println!(\"div:\", X86Asm.read(Reg.Rax), X86Asm.read(Reg.Rdx));\n        X86Asm.mov(Reg.Rax, 6);\n        X86Asm.mov(Reg.Rcx, 7);\n        X86Asm.mul(Reg.Rcx);\n        println!(\"mul:\", X86Asm.read(Reg.Rax), X86Asm.read(Reg.Rdx));\n        X86Asm.mov(Reg.Rax, 6);\n        X86Asm.imul(Reg.Rax, Reg.Rcx);\n        println!(\"imul2:\", X86Asm.read(Reg.Rax));\n        X86Asm.mov(Reg.Rax, 4294967295);\n        X86Asm.cdqe();\n        println!(\"cdqe:\", X86Asm.read(Reg.Rax));\n        X86Asm.rdtscp();\n        println!(\"rdtscp:\", X86Asm.read(Reg.Rax) != 0);\n        X86Asm.mov(Reg.Rax, 39);\n        X86Asm.syscall();\n        println!(\"getpid:\", X86Asm.read(Reg.Rax) > 0);\n    }\n    return 0;\n}\n";

#[test]
fn llvm_implicit_operands() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(IMPLICIT_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("div: 14 2"), "{text}");
    assert!(text.contains("mul: 42 0"), "{text}");
    assert!(text.contains("imul2: 42"), "{text}");
    assert!(text.contains("cdqe: -1"), "{text}");
    assert!(text.contains("rdtscp: true"), "{text}");
    assert!(text.contains("getpid: true"), "{text}");
}

const ROOTASM_DIV_SRC: &str = "enum Reg {\n    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,\n    R8, R9, R10, R11, R12, R13, R14, R15,\n    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,\n    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,\n    None\n}\n\nclass X86Asm {}\n\n#[RootASM]\nunsafe fn divSmall(): Int {\n    X86Asm.mov(Reg.Rax, 100);\n    X86Asm.mov(Reg.Rdx, 0);\n    X86Asm.mov(Reg.Rdi, 7);\n    X86Asm.div(Reg.Rdi);\n    X86Asm.ret();\n}\n\nfn Main(): Int {\n    unsafe {\n        return divSmall();\n    }\n}\n";

#[test]
fn llvm_rootasm_implicit_div() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(ROOTASM_DIV_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(14), "{text}");
}

#[test]
fn cranelift_rejects_rootasm() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(ROOTASM_SRC, "cranelift");
    let text = combined(&out);
    assert_ne!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("E108"), "{text}");
    assert!(text.contains("RootASM"), "{text}");
}
