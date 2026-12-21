use llvm::codegen::{
    ObjectCache, OptLevel, cgu_concurrency_with_limits, cgu_memory_concurrency, emit_object,
    emit_objects, emit_objects_cached, plan_cgus, planned_cgu_count, should_use_cgus, unit_hash,
};

fn lowered(src: &str) -> lir::instr::Module {
    let mut module = frontend::modules::ModuleGraph::from_source(src).unwrap();
    assert!(frontend::desugar::desugar(&mut module).is_empty());
    lir::lower::lower(&module).unwrap()
}

fn tiny_module() -> lir::instr::Module {
    use lir::instr::{Block, Function, LirType, Module, Terminator};
    let mut module = Module::default();
    for name in ["TinyA", "TinyB", "TinyMain"] {
        module.functions.push(Function {
            name: std::sync::Arc::from(name),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: false,
            section: std::sync::Arc::from(""),
            align: 0,
            asm_export: None,
            locals: Vec::new(),
            blocks: vec![Block { instrs: Vec::new(), term: Terminator::Ret(Vec::new()) }],
        });
    }
    module
}

fn is_elf(bytes: &[u8]) -> bool {
    bytes.len() > 4 && bytes[0] == 0x7f && bytes[1] == b'E' && bytes[2] == b'L' && bytes[3] == b'F'
}

fn contains(bytes: &[u8], s: &str) -> bool {
    bytes.windows(s.len()).any(|w| w == s.as_bytes())
}

fn index_of(lir: &lir::instr::Module, name: &str) -> usize {
    lir.functions.iter().position(|f| &*f.name == name).unwrap()
}

#[test]
fn requested_jobs_do_not_change_partition() {
    let src = "fn Add(a: Int, b: Int): Int { return a + b; } fn Main(): Int { return Add(2, 3); }";
    let lir = lowered(src);
    let plan_len = plan_cgus(&lir, 1, OptLevel::Dev).units.len();
    let one = emit_objects(&lir, "cgu_single", "Main", OptLevel::Dev, None, None, 1).unwrap();
    assert_eq!(one.len(), plan_len);
    for obj in &one {
        assert!(is_elf(obj));
    }
    let zero = emit_objects(&lir, "cgu_single", "Main", OptLevel::Dev, None, None, 0).unwrap();
    assert_eq!(zero, one);
    let wide = emit_objects(&lir, "cgu_single", "Main", OptLevel::Dev, None, None, 16).unwrap();
    assert_eq!(wide, one);
}

#[test]
fn below_threshold_falls_back_to_single_object() {
    let lir = tiny_module();
    assert!(lir.functions.len() < 64);
    let single = emit_object(&lir, "cgu_tiny", "TinyMain", OptLevel::Dev, None).unwrap();
    let out = emit_objects(&lir, "cgu_tiny", "TinyMain", OptLevel::Dev, None, None, 8).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0], single);
}

fn unit_of(plan: &llvm::codegen::CguPlan, lir: &lir::instr::Module, name: &str) -> usize {
    let idx = index_of(lir, name);
    plan.units
        .iter()
        .position(|members| members.contains(&idx))
        .unwrap()
}

#[test]
fn multi_unit_objects_are_valid_elf() {
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!("fn CguH{i:03}(): Int {{ return {i}; }} "));
    }
    src.push_str("fn Main(): Int { return CguH000() + CguH199(); } ");
    let lir = lowered(&src);
    assert!(lir.functions.len() >= 64);
    let plan = plan_cgus(&lir, 4, OptLevel::Dev);
    assert!(plan.units.len() > 1);
    let main_unit = unit_of(&plan, &lir, "Main");
    let low_unit = unit_of(&plan, &lir, "CguH000");
    assert_ne!(low_unit, main_unit, "test needs Main and CguH000 in different units");

    let first = emit_objects(&lir, "cgu_multi", "Main", OptLevel::Dev, None, None, 4).unwrap();
    assert_eq!(first.len(), plan.units.len());
    for obj in &first {
        assert!(!obj.is_empty());
        assert!(is_elf(obj));
    }
    assert_ne!(first[0], first[1]);
    assert!(contains(&first[0], "rnx_entry_main"));
    for (unit, members) in plan.units.iter().enumerate() {
        for &idx in members {
            let name = &lir.functions[idx].name;
            assert!(contains(&first[unit], name), "unit {unit} misses {name}");
        }
    }
    assert!(contains(&first[main_unit], "CguH000"));
    assert!(contains(&first[main_unit], "CguH199"));

    let second = emit_objects(&lir, "cgu_multi", "Main", OptLevel::Dev, None, None, 4).unwrap();
    assert_eq!(first, second);

    let wide = emit_objects(&lir, "cgu_multi", "Main", OptLevel::Dev, None, None, 8).unwrap();
    assert_eq!(wide.len(), plan.units.len());
    assert_eq!(wide, first, "partition must not depend on requested jobs");
    for obj in &wide {
        assert!(!obj.is_empty());
        assert!(is_elf(obj));
    }
}

#[test]
fn multi_unit_main_entry_renamed_everywhere() {
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!("fn CguH{i:03}(): Int {{ return {i}; }} "));
    }
    src.push_str("fn main(): Int { return CguH199(); } ");
    let lir = lowered(&src);
    assert!(lir.functions.len() >= 64);
    let plan = plan_cgus(&lir, 4, OptLevel::Dev);
    let def_unit = unit_of(&plan, &lir, "main");
    assert_ne!(def_unit, 0, "test needs user main outside unit 0");

    let out = emit_objects(&lir, "cgu_main", "main", OptLevel::Dev, None, None, 4).unwrap();
    assert_eq!(out.len(), plan.units.len());
    for obj in &out {
        assert!(!obj.is_empty());
        assert!(is_elf(obj));
    }
    assert!(contains(&out[0], "rnx_entry_main"));
    assert!(contains(&out[def_unit], "__rnx_user_main"));
    assert!(contains(&out[0], "__rnx_user_main"));
}

fn big_module() -> lir::instr::Module {
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!("fn CguD{i:03}(): Int {{ return {i} * 3 + 1; }} "));
    }
    src.push_str("fn Main(): Int { return CguD000() + CguD199(); } ");
    let lir = lowered(&src);
    assert!(lir.functions.len() >= 64);
    lir
}

// Units reuse pooled contexts with one machine each; every repeated
// parallel emission must still produce byte-identical objects, on both
// the unoptimized and the O3 paths.
#[test]
fn shared_setup_byte_identical_across_runs() {
    let lir = big_module();
    let plan_len = plan_cgus(&lir, 8, OptLevel::Dev).units.len();
    let first = emit_objects(&lir, "cgu_det", "Main", OptLevel::Dev, None, None, 8).unwrap();
    assert_eq!(first.len(), plan_len);
    for obj in &first {
        assert!(is_elf(obj));
    }
    for _ in 0..2 {
        let again = emit_objects(&lir, "cgu_det", "Main", OptLevel::Dev, None, None, 8).unwrap();
        assert_eq!(again, first);
    }
    let rel_first = emit_objects(&lir, "cgu_det", "Main", OptLevel::Release, None, None, 8).unwrap();
    assert_eq!(rel_first.len(), plan_len);
    for obj in &rel_first {
        assert!(is_elf(obj));
    }
    let rel_again = emit_objects(&lir, "cgu_det", "Main", OptLevel::Release, None, None, 8).unwrap();
    assert_eq!(rel_again, rel_first);

    use std::cell::RefCell;
    use std::collections::HashMap;
    let map: RefCell<HashMap<String, Vec<u8>>> = RefCell::new(HashMap::new());
    let cache = ObjectCache {
        module_hash: "m",
        toolchain_hash: "t",
        lookup: &|k: &str| map.borrow().get(k).cloned(),
        store: &|k: &str, v: &[u8]| {
            map.borrow_mut().insert(k.to_string(), v.to_vec());
        },
    };
    let miss = emit_objects_cached(&lir, "cgu_det", "Main", OptLevel::Dev, None, None, 8, Some(&cache))
        .unwrap();
    assert_eq!(miss, first);
    let hit = emit_objects_cached(&lir, "cgu_det", "Main", OptLevel::Dev, None, None, 8, Some(&cache))
        .unwrap();
    assert_eq!(hit, first);
}

// Concurrent emissions share the process-wide context pool; pooled
// contexts are handed out owned, never aliased, so parallel builds
// agree byte-for-byte with a sequential one.
#[test]
fn concurrent_builds_share_pool_safely() {
    let lir = big_module();
    let seq = emit_objects(&lir, "cgu_race", "Main", OptLevel::Dev, None, None, 4).unwrap();
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for _ in 0..8 {
            handles.push(s.spawn(|| {
                emit_objects(&lir, "cgu_race", "Main", OptLevel::Dev, None, None, 4).unwrap()
            }));
        }
        for h in handles {
            assert_eq!(h.join().unwrap(), seq);
        }
    });
}

fn named_module(names: &[&str]) -> lir::instr::Module {
    use lir::instr::{Block, Function, LirType, Module, Terminator};
    let mut module = Module::default();
    for name in names {
        module.functions.push(Function {
            name: std::sync::Arc::from(*name),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: false,
            section: std::sync::Arc::from(""),
            align: 0,
            asm_export: None,
            locals: Vec::new(),
            blocks: vec![Block { instrs: Vec::new(), term: Terminator::Ret(Vec::new()) }],
        });
    }
    module
}

#[test]
fn planned_count_is_weight_aware() {
    assert!(!should_use_cgus(0, 0));
    assert!(!should_use_cgus(3, 3));
    assert!(!should_use_cgus(63, 100));
    assert!(!should_use_cgus(16, 511));
    assert!(!should_use_cgus(1, 100_000));
    assert!(should_use_cgus(64, 64));
    assert!(should_use_cgus(16, 512));
    assert!(should_use_cgus(4, 2048));
    assert_eq!(planned_cgu_count(0, 0), 1);
    assert_eq!(planned_cgu_count(3, 3), 1);
    assert_eq!(planned_cgu_count(16, 511), 1);
    assert_eq!(planned_cgu_count(64, 64), 4);
    assert_eq!(planned_cgu_count(16, 512), 2);
    assert_eq!(planned_cgu_count(4, 2048), 4);
    assert_eq!(planned_cgu_count(8, 3000), 8);
    assert_eq!(planned_cgu_count(50, 2000), 8);
    assert_eq!(planned_cgu_count(3200, 32_000), 16);
}

#[test]
fn concurrency_scales_with_jobs_and_limits() {
    assert_eq!(cgu_concurrency_with_limits(0, 16, 16, 16), 1);
    assert_eq!(cgu_concurrency_with_limits(1, 16, 16, 16), 1);
    assert_eq!(cgu_concurrency_with_limits(2, 16, 16, 16), 2);
    assert_eq!(cgu_concurrency_with_limits(8, 16, 16, 16), 8);
    assert_eq!(cgu_concurrency_with_limits(16, 16, 16, 16), 16);
    assert_eq!(cgu_concurrency_with_limits(64, 16, 16, 16), 16);
    assert_eq!(cgu_concurrency_with_limits(16, 4, 16, 16), 4);
    assert_eq!(cgu_concurrency_with_limits(16, 16, 4, 16), 4);
    assert_eq!(cgu_concurrency_with_limits(16, 16, 16, 2), 2);
    assert_eq!(cgu_concurrency_with_limits(16, 1, 16, 16), 1);
    let unit = 256 * 1024 * 1024u64;
    assert_eq!(cgu_memory_concurrency(None, unit), 16);
    assert_eq!(cgu_memory_concurrency(Some(4 * 1024 * 1024 * 1024), unit), 8);
    assert_eq!(cgu_memory_concurrency(Some(1024 * 1024 * 1024), unit), 2);
    assert_eq!(cgu_memory_concurrency(Some(100 * 1024 * 1024), unit), 1);
}

#[test]
fn plan_partitions_by_name_not_position() {
    let names: Vec<String> = (0..200).map(|i| format!("Fn{i:03}")).collect();
    let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let lir = named_module(&refs);
    let plan = plan_cgus(&lir, 4, OptLevel::Dev);
    let mut flat: Vec<usize> = plan.units.iter().flatten().copied().collect();
    flat.sort_unstable();
    assert_eq!(flat, (0..lir.functions.len()).collect::<Vec<_>>());

    let mut shifted_names: Vec<String> = vec!["AaaInserted".to_string()];
    shifted_names.extend(names.iter().cloned());
    let shifted_refs: Vec<&str> = shifted_names.iter().map(|s| s.as_str()).collect();
    let shifted = named_module(&shifted_refs);
    let shifted_plan = plan_cgus(&shifted, 4, OptLevel::Dev);
    assert_eq!(shifted_plan.units.len(), plan.units.len());

    let sets_of = |plan: &llvm::codegen::CguPlan, module: &lir::instr::Module| {
        let mut out = std::collections::BTreeMap::new();
        for members in &plan.units {
            let member_names: Vec<String> =
                members.iter().map(|&i| module.functions[i].name.to_string()).collect();
            for name in &member_names {
                out.insert(
                    name.clone(),
                    member_names
                        .iter()
                        .filter(|n| names.contains(n))
                        .cloned()
                        .collect::<std::collections::BTreeSet<_>>(),
                );
            }
        }
        out
    };
    let mut shifted_sets = sets_of(&shifted_plan, &shifted);
    shifted_sets.remove("AaaInserted");
    assert_eq!(shifted_sets, sets_of(&plan, &lir));

    let serial = plan_cgus(&lir, 1, OptLevel::Dev);
    assert_eq!(serial.units, plan.units);
    assert_eq!(serial.concurrency, 1);
}

#[test]
fn unit_hash_ignores_function_position() {
    let a = named_module(&["Alpha", "Beta", "Gamma"]);
    let define_a: std::collections::BTreeSet<usize> = [0, 2].into_iter().collect();
    let hash_a = unit_hash(&a, Some(&define_a), "Alpha", OptLevel::Dev, None, None, false, "h");

    let b = named_module(&["Dummy", "Alpha", "Beta", "Gamma"]);
    let define_b: std::collections::BTreeSet<usize> = [1, 3].into_iter().collect();
    assert_eq!(
        hash_a,
        unit_hash(&b, Some(&define_b), "Alpha", OptLevel::Dev, None, None, false, "h")
    );

    let c = named_module(&["Gamma", "Beta", "Alpha"]);
    assert_eq!(
        hash_a,
        unit_hash(&c, Some(&define_a), "Alpha", OptLevel::Dev, None, None, false, "h")
    );

    let only_alpha: std::collections::BTreeSet<usize> = [0].into_iter().collect();
    assert_ne!(
        hash_a,
        unit_hash(&a, Some(&only_alpha), "Alpha", OptLevel::Dev, None, None, false, "h")
    );
}

#[test]
fn heavy_bodies_below_fn_threshold_still_split() {
    let mut src = String::new();
    // 8 heavies keeps the merged module (ambient prelude functions included)
    // below the old 64-function threshold this fixture must sit under.
    for i in 0..8 {
        src.push_str(&format!("fn Heavy{i}(x: Int): Int {{ let a = x let k = 0 while k < 40 {{ "));
        for _ in 0..30 {
            src.push_str("a = a + k a = a * 3 + 1 ");
        }
        src.push_str("k = k + 1 } return a } ");
    }
    src.push_str("fn Main(): Int { return Heavy0(1); } ");
    let lir = lowered(&src);
    assert!(lir.functions.len() < 64, "fixture must sit below the old fn threshold, count={}", lir.functions.len());
    let plan = plan_cgus(&lir, 8, OptLevel::Dev);
    assert!(plan.total_weight >= 512, "weight {} must clear the weight threshold", plan.total_weight);
    assert!(plan.units.len() > 1);
    let out = emit_objects(&lir, "cgu_heavy", "Main", OptLevel::Dev, None, None, 8).unwrap();
    assert_eq!(out.len(), plan.units.len());
    for obj in &out {
        assert!(is_elf(obj));
    }
}

#[test]
fn light_bodies_above_min_fn_count_stay_single() {
    let names: Vec<String> = (0..21).map(|i| format!("Fn{i:03}")).collect();
    let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let lir = named_module(&refs);
    assert!(lir.functions.len() >= 16);
    let plan = plan_cgus(&lir, 8, OptLevel::Dev);
    assert!(plan.total_weight < 512);
    assert_eq!(plan.units.len(), 1);
    let single = emit_object(&lir, "cgu_light", "Fn020", OptLevel::Dev, None).unwrap();
    let out = emit_objects(&lir, "cgu_light", "Fn020", OptLevel::Dev, None, None, 8).unwrap();
    assert_eq!(out, vec![single]);
}

#[test]
fn objects_bit_identical_across_requested_jobs() {
    let lir = big_module();
    let plan_len = plan_cgus(&lir, 1, OptLevel::Dev).units.len();
    let mut reference: Option<Vec<Vec<u8>>> = None;
    for jobs in [1usize, 2, 4, 8, 16] {
        let out = emit_objects(&lir, "cgu_jobs", "Main", OptLevel::Dev, None, None, jobs).unwrap();
        assert_eq!(out.len(), plan_len);
        if let Some(expected) = &reference {
            assert_eq!(&out, expected, "jobs={jobs} changed the objects");
        } else {
            reference = Some(out);
        }
    }
}
