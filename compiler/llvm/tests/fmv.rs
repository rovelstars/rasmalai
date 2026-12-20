#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

use llvm::codegen::{
    baseline_cpu_for, emit_object, emit_object_with_debug_versions, host_triple_str, release_ir,
    version_target_for, version_target_for_versions, CpuVersions, OptLevel,
};

fn lir_of(src: &str, tag: &str) -> lir::instr::Module {
    let dir = crate::scratch::dir(&format!("fmv-{tag}"));
    std::fs::write(dir.join("main.rnx"), src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&dir.join("main.rnx")).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let mut out = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    lir::opt::optimize_lir(&mut out, 1, "Main");
    out
}

#[test]
fn baseline_cpu_is_portable_per_arch() {
    assert_eq!(baseline_cpu_for("x86_64-unknown-linux-gnu"), ("x86-64".to_string(), String::new()));
    assert_eq!(baseline_cpu_for("x86_64-pc-windows-msvc"), ("x86-64".to_string(), String::new()));
    assert_eq!(baseline_cpu_for("aarch64-apple-darwin"), ("generic".to_string(), String::new()));
    assert_eq!(baseline_cpu_for("aarch64-unknown-linux-gnu"), ("generic".to_string(), String::new()));
}

#[test]
fn version_target_covers_x86_64_and_aarch64_only() {
    let x86 = version_target_for(Some("x86_64-unknown-linux-gnu"), true).expect("x86-64 gets versions");
    assert_eq!(x86, "x86_64-unknown-linux-gnu");
    let arm = version_target_for(Some("aarch64-unknown-linux-gnu"), true).expect("aarch64 gets versions");
    assert_eq!(arm, "aarch64-unknown-linux-gnu");
    assert_eq!(version_target_for(Some("riscv64gc-unknown-linux-gnu"), true), None);
    assert_eq!(version_target_for(Some("x86_64-unknown-linux-gnu"), false), None);
    assert_eq!(version_target_for(None, false), None);
    assert_eq!(
        version_target_for_versions(Some("x86_64-unknown-linux-gnu"), true, CpuVersions::Baseline),
        None,
        "strip mode never versions"
    );
    assert_eq!(
        version_target_for_versions(Some("x86_64-unknown-linux-gnu"), true, CpuVersions::Fat),
        Some("x86_64-unknown-linux-gnu".to_string())
    );
    if std::env::consts::ARCH == "x86_64" || std::env::consts::ARCH == "aarch64" {
        assert!(version_target_for(None, true).is_some(), "host versions in release");
    } else {
        assert_eq!(version_target_for(None, true), None);
    }
    assert!(!host_triple_str().is_empty(), "host triple known");
}

const LOOP_SRC: &str = "fn sum_to(n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        s = s + i;\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return sum_to(100);\n}\n";

fn has_x86_clone_syms(ir: &str, name: &str) -> bool {
    [".b0", ".v2set", ".v3set", ".v4set"].iter().all(|s| ir.contains(&format!("{name}{s}")))
}

#[test]
fn release_ir_versions_loop_functions_on_x86_64() {
    let lir = lir_of(LOOP_SRC, "ir");
    let ir = release_ir(&lir, "fmv_ir", Some("x86_64-unknown-linux-gnu")).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        has_x86_clone_syms(&ir, "Main") || has_x86_clone_syms(&ir, "sum_to"),
        "missing bundle bodies:\n{ir}"
    );
    assert!(ir.contains("rnx_cpu_features"), "stub must probe the feature mask:\n{ir}");
    assert!(ir.contains("dispatch_cache"), "stub caches its target in an atomic global:\n{ir}");
    assert!(ir.contains("\"target-cpu\"=\"x86-64-v3\""), "v3set pins its CPU:\n{ir}");
    assert!(ir.contains("\"target-cpu\"=\"x86-64-v2\""), "v2set pins its CPU:\n{ir}");
    assert!(ir.contains("\"target-cpu\"=\"x86-64-v4\""), "v4set pins its CPU:\n{ir}");
    assert!(!ir.contains("rnx_cpu_tier"), "tier probe is gone:\n{ir}");
}

#[test]
fn release_ir_versions_loop_functions_on_aarch64() {
    let lir = lir_of(LOOP_SRC, "irarm");
    let ir = release_ir(&lir, "fmv_irarm", Some("aarch64-unknown-linux-gnu")).unwrap_or_else(|e| panic!("{e}"));
    assert!(ir.contains(".base"), "missing baseline clone:\n{ir}");
    assert!(ir.contains(".sve"), "missing sve clone:\n{ir}");
    assert!(ir.contains("\"target-features\"=\"+sve\""), "sve clone pins +sve:\n{ir}");
    assert!(ir.contains("rnx_cpu_features"), "stub must probe the feature mask:\n{ir}");
    assert!(!ir.contains(".v3set"), "no x86 bundles on aarch64:\n{ir}");
}

#[test]
fn release_ir_stays_single_version_without_a_bundle_triple() {
    let lir = lir_of(LOOP_SRC, "irplain");
    let ir = release_ir(&lir, "fmv_plain", Some("riscv64gc-unknown-linux-gnu")).unwrap_or_else(|e| panic!("{e}"));
    assert!(!ir.contains(".v3set"), "unsupported target must stay single-version:\n{ir}");
    assert!(!ir.contains("dispatch_cache"), "no dispatch cache without versions:\n{ir}");
}

#[test]
fn release_object_carries_bundle_clones_on_x86_64() {
    let lir = lir_of(LOOP_SRC, "obj");
    let bytes = emit_object(&lir, "fmv_obj", "Main", OptLevel::Release, None).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(!bytes.is_empty(), "empty object");
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    if std::env::consts::ARCH == "x86_64" {
        assert!(has(b".b0"), "release object has no baseline clone ({} bytes)", bytes.len());
        assert!(has(b".v2set"), "higher clones must not dedupe to baseline ({} bytes)", bytes.len());
        assert!(has(b".v3set"), "higher clones must not dedupe to baseline ({} bytes)", bytes.len());
        assert!(has(b".v4set"), "higher clones must not dedupe to baseline ({} bytes)", bytes.len());
        assert!(has(b"rnx_cpu_features"), "release object has no feature probe ({} bytes)", bytes.len());
        assert!(!has(b".resolver"), "no ifunc resolvers: dispatch is a plain stub");
        assert!(!has(b"rnx_cpu_tier"), "release object has no tier probe");
    } else if std::env::consts::ARCH == "aarch64" {
        assert!(has(b".base"), "release object has no baseline clone ({} bytes)", bytes.len());
        assert!(has(b"rnx_cpu_features"), "release object has no feature probe ({} bytes)", bytes.len());
    } else {
        assert!(!has(b".b0"), "non-bundle host must stay baseline-only");
    }
}

#[test]
fn baseline_mode_object_has_no_clones_or_dispatch() {
    let lir = lir_of(LOOP_SRC, "objbase");
    let bytes = emit_object_with_debug_versions(
        &lir,
        "fmv_objbase",
        "Main",
        OptLevel::Release,
        None,
        None,
        CpuVersions::Baseline,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    assert!(!has(b".v3set"), "baseline mode must not clone");
    assert!(!has(b"dispatch_cache"), "baseline mode must not dispatch");
}

#[test]
fn dev_object_has_no_clones() {
    let lir = lir_of(LOOP_SRC, "objdev");
    let bytes = emit_object(&lir, "fmv_objdev", "Main", OptLevel::Dev, None).unwrap_or_else(|e| panic!("{e:?}"));
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    assert!(!has(b".v3set"), "dev object must stay single-version baseline");
    assert!(!has(b".sve"), "dev object must stay single-version baseline");
}

const FLOAT_SRC: &str = "fn scale(x: Float): Float {\n    return x * 2.0 + 1.0;\n}\nfn Main(): Int {\n    return Int(scale(20.0));\n}\n";

#[test]
fn release_ir_versions_loopless_float_functions_on_x86_64() {
    let lir = lir_of(FLOAT_SRC, "float");
    let ir = release_ir(&lir, "fmv_float", Some("x86_64-unknown-linux-gnu")).unwrap_or_else(|e| panic!("{e}"));
    assert!(ir.contains(".v3set"), "float arithmetic must clone without a loop:\n{ir}");
    assert!(ir.contains("dispatch_cache"), "float clones dispatch through the cache:\n{ir}");
}

#[cfg(target_arch = "x86_64")]
const TARGET_FEATURE_SRC: &str = "#[TargetFeature(\"avx2\")]\nfn tf(n: Int): Int {\n    let s = 0;\n    let i = 0;\n    while i < n {\n        s = s + i;\n        i = i + 1;\n    }\n    return s;\n}\nfn Main(): Int {\n    return tf(10);\n}\n";

#[cfg(target_arch = "x86_64")]
#[test]
fn release_ir_excludes_target_feature_functions_from_clones() {
    let lir = lir_of(TARGET_FEATURE_SRC, "tf");
    let ir = release_ir(&lir, "fmv_tf", Some("x86_64-unknown-linux-gnu")).unwrap_or_else(|e| panic!("{e}"));
    assert!(!ir.contains("tf.b0"), "TargetFeature functions must not clone:\n{ir}");
    assert!(!ir.contains("tf.v3set"), "TargetFeature functions must not clone:\n{ir}");
    assert!(ir.contains("+avx2"), "manual feature attribute stays on the function:\n{ir}");
}

const VECTOR_SRC: &str = "fn Main(): Int {\n    let a = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0];\n    let n = a.length();\n    let i = 0;\n    while i < n {\n        a[i] = a[i] * 2.0 + 1.0;\n        i = i + 1;\n    }\n    return Int(a[0] + a[15]);\n}\n";

fn symbol_section<'a>(dis: &'a str, sym: &str) -> Option<&'a str> {
    let header = format!("<{sym}>:");
    let start = dis.find(&header)?;
    let rest = &dis[start..];
    let next = rest[1..].find("\n0000000").map(|i| i + 1);
    Some(match next {
        Some(end) => &rest[..end],
        None => rest,
    })
}

#[test]
fn vectorizable_clone_bodies_are_retained_and_widened_on_x86_64() {
    if std::env::consts::ARCH != "x86_64" {
        return;
    }
    let lir = lir_of(VECTOR_SRC, "vecobj");
    let fat = emit_object(&lir, "fmv_vec", "Main", OptLevel::Release, None).unwrap_or_else(|e| panic!("{e:?}"));
    let has = |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    for suffix in [".b0", ".v2set", ".v3set", ".v4set"] {
        let sym = format!("Main{suffix}");
        assert!(has(&fat, sym.as_bytes()), "fat object missing distinct clone {sym} ({} bytes)", fat.len());
    }
    let baseline = emit_object_with_debug_versions(
        &lir,
        "fmv_vec_base",
        "Main",
        OptLevel::Release,
        None,
        None,
        CpuVersions::Baseline,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(
        fat.len() > baseline.len(),
        "fat object ({} bytes) must exceed baseline ({} bytes): clones retained as distinct bodies",
        fat.len(),
        baseline.len()
    );
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        let dir = crate::scratch::dir("fmv-vec-objdump");
        let obj_path = dir.join("vec.o");
        std::fs::write(&obj_path, &fat).unwrap();
        let dis = ["objdump", "llvm-objdump"].iter().find_map(|tool| {
            let out = std::process::Command::new(tool).arg("-d").arg(&obj_path).output();
            match out {
                Ok(out) if out.status.success() => Some(String::from_utf8_lossy(&out.stdout).into_owned()),
                _ => None,
            }
        });
        if let Some(dis) = dis {
            let base = symbol_section(&dis, "Main.b0").unwrap_or_else(|| panic!("no Main.b0 disassembly:\n{dis}"));
            let v3 = symbol_section(&dis, "Main.v3set").unwrap_or_else(|| panic!("no Main.v3set disassembly:\n{dis}"));
            assert!(!base.contains("ymm"), "baseline clone must stay 128-bit:\n{base}");
            assert!(v3.contains("ymm"), "v3set clone must widen to ymm registers:\n{v3}");
        }
    }
}

const FLAT_SRC: &str = "fn Main(): Int {\n    return 42;\n}\n";

#[test]
fn release_ir_leaves_loopless_int_functions_single_version() {
    let lir = lir_of(FLAT_SRC, "flat");
    let ir = release_ir(&lir, "fmv_flat", Some("x86_64-unknown-linux-gnu")).unwrap_or_else(|e| panic!("{e}"));
    assert!(!ir.contains(".v3set"), "loopless int code must stay single-version:\n{ir}");
    assert!(!ir.contains("dispatch_cache"), "no dispatch cache without clones:\n{ir}");
    assert!(!ir.contains("call i64 @rnx_cpu_features"), "no probe call without clones:\n{ir}");
}
