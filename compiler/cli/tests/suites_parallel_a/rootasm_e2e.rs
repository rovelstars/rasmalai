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

const THREAD_JOIN_UNWRAP_SRC: &str = "import { Thread } from \"@std/sync\";\n\nfn worker(): Int {\n    return 40 + 2;\n}\n\nfn Main(): Int {\n    let handle = Thread.spawn(worker);\n    let value = handle.join().unwrap();\n    println!(\"joined:\", value);\n    if value == 42 {\n        return 42;\n    }\n    return 1;\n}\n";

#[test]
fn thread_join_unwrap_runs_on_default_backend() {
    let dir = crate::scratch::dir("thread-join-unwrap");
    write_package(&dir, "joinunwrap", THREAD_JOIN_UNWRAP_SRC);
    let out = Command::new(rnx())
        .args(["run"])
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor_dir())
        .current_dir(&dir)
        .output()
        .unwrap();
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(42), "{text}");
    assert!(text.contains("joined: 42"), "{text}");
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

fn build_emit_obj(dir: &Path, main: &Path, triple: &str) -> std::process::Output {
    let pack = crate::scratch::dir(&format!("asmforms-pack-{triple}"));
    crate::pack_fixture::write_pack(&pack, triple, "asmforms");
    let cache = crate::scratch::dir(&format!("asmforms-cache-{triple}"));
    Command::new(rnx())
        .arg("build")
        .arg(main)
        .arg("--emit-obj")
        .arg("--target")
        .arg(triple)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor_dir())
        .env("RNX_SYSROOT", pack.path())
        .env("RNX_CACHE_HOME", cache.path())
        .current_dir(dir)
        .output()
        .unwrap()
}

const MEM_LOCK_SRC: &str = r##"import {
    fn malloc(n: Int): Int
} from native "c";

enum Reg {
    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,
    R8, R9, R10, R11, R12, R13, R14, R15,
    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,
    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,
    None
}

class X86Asm {}

fn myMalloc(): Int {
    unsafe {
        return malloc(64);
    }
}

fn Main(): Int {
    unsafe {
        X86Asm.call(sym(myMalloc));
        X86Asm.mov(Reg.Rbx, Reg.Rax);
        X86Asm.mov(Reg.Rax, 41);
        X86Asm.mov(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.lock_inc(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.mov(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        println!("loaded:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rcx, 1);
        X86Asm.lock_xadd(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rcx);
        println!("xadd-old:", X86Asm.read(Reg.Rcx));
        X86Asm.mov(Reg.Rax, 43);
        X86Asm.mov(Reg.Rdx, 99);
        X86Asm.cmpxchg(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rdx);
        println!("cmpxchg-rax:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        println!("mem-now:", X86Asm.read(Reg.Rax));
        X86Asm.clflush(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.pause();
        X86Asm.mov(Reg.Rax, 0);
        X86Asm.add(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        println!("add-mem:", X86Asm.read(Reg.Rax));
        X86Asm.xchg(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rcx);
        println!("xchg-rcx:", X86Asm.read(Reg.Rcx));
    }
    return 0;
}
"##;

#[test]
fn llvm_new_x86_mem_lock_forms_run() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(MEM_LOCK_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("loaded: 42"), "{text}");
    assert!(text.contains("xadd-old: 42"), "{text}");
    assert!(text.contains("cmpxchg-rax: 43"), "{text}");
    assert!(text.contains("mem-now: 99"), "{text}");
    assert!(text.contains("add-mem: 99"), "{text}");
    assert!(text.contains("xchg-rcx: 99"), "{text}");
}

const X86_SYSTEM_FORMS_SRC: &str = r##"enum Reg {
    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,
    R8, R9, R10, R11, R12, R13, R14, R15,
    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,
    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,
    None
}

class X86Asm {}

fn allForms(): Int {
    unsafe {
        X86Asm.mov(Reg.Rbx, 4096);
        X86Asm.vmxon(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.vmxoff();
        X86Asm.vmclear(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.vmptrld(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.vmptrst(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.vmread(Reg.Rax, Reg.Rcx);
        X86Asm.vmread(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.vmwrite(Reg.Rdx, Reg.Rsi);
        X86Asm.vmwrite(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rsi);
        X86Asm.vmcall();
        X86Asm.vmlaunch();
        X86Asm.vmresume();
        X86Asm.invept(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.invvpid(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.invpcid(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.sysenter();
        X86Asm.sysexit();
        X86Asm.int(3);
        X86Asm.clflushopt(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.clwb(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.rdfsbase(Reg.Rax);
        X86Asm.wrgsbase(Reg.Rax);
        X86Asm.rdpid(Reg.Rax);
        X86Asm.sub(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.adc(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.sbb(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.and(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.or(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.xor(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.cmp(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.test(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.dec(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.not(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.neg(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.xadd(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.lock_dec(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.lock_sub(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.lock_adc(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.lock_sbb(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.lock_and(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.lock_or(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.lock_xor(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        return X86Asm.read(Reg.Rax);
    }
}

fn Main(): Int {
    return allForms();
}
"##;

#[test]
fn llvm_new_x86_system_forms_compile() {
    let dir = crate::scratch::dir("asmforms-x86");
    write_package(&dir, "asmformsx86", X86_SYSTEM_FORMS_SRC);
    let main = dir.join("src").join("main.rnx");
    let out = build_emit_obj(&dir, &main, "x86_64-unknown-linux-gnu");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
}

const A64_FORMS_SRC: &str = r##"enum Reg {
    X0, X1, X2, X3, X4, X5, X6, X7,
    X8, X9, X10, X11, X12, X13, X14, X15,
    X16, X17, X18, X19, X20, X21, X22, X23,
    X24, X25, X26, X27, X28, X29, X30, Sp,
    V0, V1, V2, V3, V4, V5, V6, V7,
    V8, V9, V10, V11, V12, V13, V14, V15,
    None
}

class A64Asm {}

fn allForms(): Int {
    unsafe {
        A64Asm.mov(Reg.X1, 4096);
        A64Asm.dsb(15);
        A64Asm.dmb(11);
        A64Asm.isb();
        A64Asm.smc(0);
        A64Asm.hvc(0);
        A64Asm.hlt(1);
        A64Asm.sevl();
        A64Asm.ldxr(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stxr(Reg.X2, Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldaxr(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stlxr(Reg.X2, Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldar(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stlr(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldxrb(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stxrb(Reg.X2, Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldaxrb(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stlxrb(Reg.X2, Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldarb(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stlrb(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldxrh(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stxrh(Reg.X2, Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldaxrh(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stlxrh(Reg.X2, Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.ldarh(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        A64Asm.stlrh(Reg.X0, A64Asm.mem(Reg.X1, Reg.None, 1, 0));
        return A64Asm.read(Reg.X0);
    }
}

fn Main(): Int {
    return allForms();
}
"##;

#[test]
fn llvm_new_a64_atomic_barrier_forms_compile() {
    let dir = crate::scratch::dir("asmforms-a64");
    write_package(&dir, "asmformsaa64", A64_FORMS_SRC);
    let main = dir.join("src").join("main.rnx");
    let out = build_emit_obj(&dir, &main, "aarch64-unknown-linux-gnu");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
}

const SHIFT_BY_CL_SRC: &str = r##"import {
    fn malloc(n: Int): Int
} from native "c";

enum Reg {
    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,
    R8, R9, R10, R11, R12, R13, R14, R15,
    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,
    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,
    None
}

class X86Asm {}

fn myMalloc(): Int {
    unsafe {
        return malloc(64);
    }
}

fn Main(): Int {
    unsafe {
        X86Asm.mov(Reg.Rax, 1);
        X86Asm.mov(Reg.Rcx, 4);
        X86Asm.shl(Reg.Rax);
        println!("shl-cl:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 256);
        X86Asm.mov(Reg.Rcx, 4);
        X86Asm.shr(Reg.Rax);
        println!("shr-cl:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 256);
        X86Asm.neg(Reg.Rax);
        X86Asm.mov(Reg.Rcx, 4);
        X86Asm.sar(Reg.Rax);
        println!("sar-cl:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 12);
        X86Asm.mov(Reg.Rcx, 2);
        X86Asm.rol(Reg.Rax);
        println!("rol-cl:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 12);
        X86Asm.mov(Reg.Rcx, 2);
        X86Asm.ror(Reg.Rax);
        println!("ror-cl:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 1);
        X86Asm.shl(Reg.Rax, 4);
        println!("shl-imm:", X86Asm.read(Reg.Rax));
        X86Asm.call(sym(myMalloc));
        X86Asm.mov(Reg.Rbx, Reg.Rax);
        X86Asm.mov(Reg.Rax, 5);
        X86Asm.mov(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.mov(Reg.Rcx, 3);
        X86Asm.shl(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.mov(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        println!("shl-mem-cl:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 41);
        X86Asm.mov(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        X86Asm.mov(Reg.Rax, 41);
        X86Asm.mov(Reg.Rcx, 99);
        X86Asm.lock_cmpxchg(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rcx);
        println!("lockcmpxchg-ok-rax:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        println!("lockcmpxchg-mem:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 50);
        X86Asm.mov(Reg.Rcx, 77);
        X86Asm.lock_cmpxchg(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rcx);
        println!("lockcmpxchg-fail-rax:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        println!("lockcmpxchg-still:", X86Asm.read(Reg.Rax));
        X86Asm.mov(Reg.Rax, 7);
        X86Asm.mov(Reg.Rcx, 0);
        X86Asm.cpuid();
        let leaf7Ecx = X86Asm.read(Reg.Rcx);
        if (leaf7Ecx & 24) == 24 {
            X86Asm.mov(Reg.Rcx, 0);
            X86Asm.rdpkru();
            println!("rdpkru-edx:", X86Asm.read(Reg.Rdx));
            println!("rdpkru-eax-nonneg:", X86Asm.read(Reg.Rax) >= 0);
            X86Asm.mov(Reg.Rcx, 0);
            X86Asm.mov(Reg.Rdx, 0);
            X86Asm.wrpkru();
            X86Asm.mov(Reg.Rcx, 0);
            X86Asm.rdpkru();
            println!("wrpkru-edx:", X86Asm.read(Reg.Rdx));
        } else {
            println!("rdpkru: skipped");
        }
    }
    return 0;
}
"##;

#[test]
fn llvm_shift_by_cl_and_lock_cmpxchg_run() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let out = run_backend(SHIFT_BY_CL_SRC, "llvm");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("shl-cl: 16"), "{text}");
    assert!(text.contains("shr-cl: 16"), "{text}");
    assert!(text.contains("sar-cl: -16"), "{text}");
    assert!(text.contains("rol-cl: 48"), "{text}");
    assert!(text.contains("ror-cl: 3"), "{text}");
    assert!(text.contains("shl-imm: 16"), "{text}");
    assert!(text.contains("shl-mem-cl: 40"), "{text}");
    assert!(text.contains("lockcmpxchg-ok-rax: 41"), "{text}");
    assert!(text.contains("lockcmpxchg-mem: 99"), "{text}");
    assert!(text.contains("lockcmpxchg-fail-rax: 99"), "{text}");
    assert!(text.contains("lockcmpxchg-still: 99"), "{text}");
    assert!(
        text.contains("rdpkru-edx: 0") || text.contains("rdpkru: skipped"),
        "{text}"
    );
    if text.contains("rdpkru-edx: 0") {
        assert!(text.contains("rdpkru-eax-nonneg: true"), "{text}");
        assert!(text.contains("wrpkru-edx: 0"), "{text}");
    }
}

const X86_IMPLICIT_PRIVILEGED_SRC: &str = r##"enum Reg {
    Rax, Rcx, Rdx, Rbx, Rsp, Rbp, Rsi, Rdi,
    R8, R9, R10, R11, R12, R13, R14, R15,
    Ymm0, Ymm1, Ymm2, Ymm3, Ymm4, Ymm5, Ymm6, Ymm7,
    Ymm8, Ymm9, Ymm10, Ymm11, Ymm12, Ymm13, Ymm14, Ymm15,
    None
}

class X86Asm {}

fn allForms(): Int {
    unsafe {
        X86Asm.mov(Reg.Rbx, 4096);
        X86Asm.mov(Reg.Rax, 4096);
        X86Asm.mov(Reg.Rcx, 0);
        X86Asm.mov(Reg.Rdx, 0);
        X86Asm.monitor();
        X86Asm.mwait();
        X86Asm.mov(Reg.Rcx, 0);
        X86Asm.mov(Reg.Rdx, 1);
        X86Asm.mov(Reg.Rax, 3);
        X86Asm.xsetbv();
        X86Asm.mov(Reg.Rcx, 0);
        X86Asm.rdpmc();
        X86Asm.mov(Reg.Rcx, 0);
        X86Asm.rdpkru();
        X86Asm.mov(Reg.Rcx, 0);
        X86Asm.mov(Reg.Rdx, 0);
        X86Asm.wrpkru();
        X86Asm.mov(Reg.Rax, 7);
        X86Asm.mov(Reg.Rdx, 0);
        X86Asm.xsave(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.xrstor(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.xsaveopt(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.xsavec(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.xsaves(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.xrstors(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.mov(Reg.Rcx, 1);
        X86Asm.shr(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.sar(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.rol(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.ror(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0));
        X86Asm.mov(Reg.Rax, 0);
        X86Asm.lock_cmpxchg(X86Asm.mem(Reg.Rbx, Reg.None, 1, 0), Reg.Rax);
        return X86Asm.read(Reg.Rax);
    }
}

fn Main(): Int {
    return allForms();
}
"##;

#[test]
fn llvm_new_x86_implicit_privileged_forms_compile() {
    let dir = crate::scratch::dir("asmforms-x86-implicit");
    write_package(&dir, "asmformsx86implicit", X86_IMPLICIT_PRIVILEGED_SRC);
    let main = dir.join("src").join("main.rnx");
    let out = build_emit_obj(&dir, &main, "x86_64-unknown-linux-gnu");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
}
