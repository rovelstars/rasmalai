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

fn build_emit_obj(dir: &Path, main: &Path, triple: &str) -> std::process::Output {
    let pack = crate::scratch::dir(&format!("target-cfg-pack-{triple}"));
    crate::pack_fixture::write_pack(&pack, triple, "target-cfg");
    let cache = crate::scratch::dir(&format!("target-cfg-cache-{triple}"));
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

fn run_backend(src: &str, backend: &str) -> std::process::Output {
    let dir = crate::scratch::dir("target-cfg-run");
    write_package(&dir, "tcfgpkg", src);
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

const X86_SRC: &str = "#[Target(.isX86_64)]\nfn hostOnly(): Int {\n    return 1;\n}\n\n#[Target(.isAarch64)]\nfn armOnly(): Int {\n    return 2;\n}\n\nfn Main(): Int {\n    if (Target.isAarch64) {\n        return armOnly() + undefinedFn();\n    }\n    switch (Target.os) {\n    case .Linux: return undefinedFn();\n    case .None: return hostOnly();\n    default: return hostOnly();\n    }\n}\n";

const ARM_SRC: &str = "#[Target(.isAarch64)]\nfn hostOnly(): Int {\n    return 1;\n}\n\n#[Target(.isX86_64)]\nfn x86Only(): Int {\n    return 2;\n}\n\nfn Main(): Int {\n    if (.isX86_64) {\n        return x86Only() + undefinedFn();\n    }\n    switch (.os) {\n    case .Linux: return undefinedFn();\n    case .None: return hostOnly();\n    default: return hostOnly();\n    }\n}\n";

const CPU_HAS_PRINT_SRC: &str = "fn Main(): Int {\n    if CPU.has(\"sse2\") {\n        println!(1);\n    } else {\n        println!(0);\n    }\n    return 0;\n}\n";

const CPU_HAS_SRC: &str = "fn Main(): Int {\n    if Target.isX86_64 && !CPU.has(\"sse2\") {\n        return 5;\n    }\n    if Target.isX86_64 && CPU.has(\"sve\") {\n        return 6;\n    }\n    if Target.isAarch64 && CPU.has(\"avx2\") {\n        return 7;\n    }\n    if CPU.has(\"avx2\") && !CPU.has(\"avx-os\") {\n        println!(42);\n        return 0;\n    }\n    println!(42);\n    return 0;\n}\n";

fn assert_prints_01(out: &std::process::Output, backend: &str) {
    let text = combined(out);
    assert_eq!(out.status.code(), Some(0), "{backend}: {text}");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let trimmed = stdout.trim();
    assert!(matches!(trimmed, "0" | "1"), "{backend}: stdout {stdout:?}");
}

fn assert_prints_42(out: &std::process::Output, backend: &str) {
    let text = combined(out);
    assert_eq!(out.status.code(), Some(0), "{backend}: {text}");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(stdout.trim(), "42", "{backend}: stdout {stdout:?}");
}

#[test]
fn target_cfg_e2e_x86_64_none_builds() {
    let dir = crate::scratch::dir("target-cfg-x86-none");
    write_package(&dir, "tcfgx86", X86_SRC);
    let main = dir.join("src").join("main.rnx");
    let out = build_emit_obj(&dir, &main, "x86_64-unknown-none");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
}

#[test]
fn target_cfg_e2e_aarch64_none_builds() {
    let dir = crate::scratch::dir("target-cfg-arm-none");
    write_package(&dir, "tcfgarm", ARM_SRC);
    let main = dir.join("src").join("main.rnx");
    let out = build_emit_obj(&dir, &main, "aarch64-unknown-none");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
}

#[test]
fn target_cfg_cpu_has_prints_digit_interpreter() {
    let out = run_backend(CPU_HAS_PRINT_SRC, "interpreter");
    assert_prints_01(&out, "interpreter");
}

#[test]
fn target_cfg_cpu_has_prints_digit_native_backends() {
    for backend in ["cranelift", "llvm"] {
        let out = run_backend(CPU_HAS_PRINT_SRC, backend);
        assert_prints_01(&out, backend);
    }
}

#[test]
fn target_cfg_cpu_has_consistent_all_backends() {
    for backend in ["interpreter", "cranelift", "llvm"] {
        let out = run_backend(CPU_HAS_SRC, backend);
        assert_prints_42(&out, backend);
    }
}

const CPU_HAS_FREESTANDING_SRC: &str = "fn Main(): Int {\n    if Target.isX86_64 && !CPU.has(\"sse4.2\") && CPU.has(\"avx2\") {\n        return 4;\n    }\n    if CPU.has(\"sse2\") {\n        return 42;\n    }\n    return 0;\n}\n";

#[test]
fn target_cfg_cpu_has_freestanding_x86_64_none_builds() {
    let dir = crate::scratch::dir("target-cfg-cpu-has-x86-none");
    write_package(&dir, "tcfgcpufhas", CPU_HAS_FREESTANDING_SRC);
    let main = dir.join("src").join("main.rnx");
    let out = build_emit_obj(&dir, &main, "x86_64-unknown-none");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
}

#[test]
fn target_cfg_cpu_has_freestanding_aarch64_none_builds() {
    let dir = crate::scratch::dir("target-cfg-cpu-has-arm-none");
    write_package(&dir, "tcfgcpufhasarm", CPU_HAS_FREESTANDING_SRC);
    let main = dir.join("src").join("main.rnx");
    let out = build_emit_obj(&dir, &main, "aarch64-unknown-none");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
}
