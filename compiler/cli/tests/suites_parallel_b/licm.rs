use lir::instr::{ArithOp, Instr, NumKind};

static LOWER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lower_src(src: &str) -> lir::instr::Module {
    let _guard = LOWER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = if src.contains("println!") || src.contains("print!") {
        let mut m = frontend::modules::ModuleGraph::from_source(src)
            .unwrap_or_else(|e| panic!("{e}"));
        let mut opts = frontend::macros::MacroOptions::new(
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        );
        let expanded = frontend::macros::expand_syntax(&mut m, &mut opts);
        assert!(expanded.iter().all(|d| d.code.is_warning()), "{expanded:?}");
        m
    } else {
        frontend::parser::Parser::parse_module(src).unwrap_or_else(|e| panic!("{e}"))
    };
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"))
}

fn fn_by_name<'a>(module: &'a lir::instr::Module, name: &str) -> &'a lir::instr::Function {
    module
        .functions
        .iter()
        .find(|f| &*f.name == name)
        .unwrap_or_else(|| panic!("no function `{name}`"))
}

fn loop_blocks(func: &lir::instr::Function) -> std::sync::Arc<lir::licm::BlockSet> {
    let dom = lir::licm::compute_dominators(func);
    let loops = lir::licm::find_natural_loops(func, &dom);
    assert_eq!(loops.len(), 1);
    loops.into_iter().next().unwrap().blocks
}

fn adds_in(func: &lir::instr::Function, blocks: &lir::licm::BlockSet) -> usize {
    blocks
        .iter()
        .flat_map(|b| func.blocks[b].instrs.iter())
        .filter(|i| matches!(i, Instr::Arith { op: ArithOp::Add, .. }))
        .count()
}

const INV_SRC: &str = "fn Main(): Int {\n    let sum = 0;\n    let i = 0;\n    let a = 10;\n    let b = 20;\n    while i < 100 {\n        let inv = a + b;\n        sum = sum + inv;\n        i = i + 1;\n    }\n    return sum;\n}\n";

#[test]
fn test_licm_hoists_invariant_arithmetic() {
    let mut module = lower_src(INV_SRC);
    lir::opt::inline_call_sites(&mut module);
    {
        let main = fn_by_name(&module, "Main");
        let body = loop_blocks(main);
        assert!(adds_in(main, &body) >= 3);
    }
    for f in &mut module.functions {
        lir::licm::loop_invariant_code_motion(f);
    }
    let main = fn_by_name(&module, "Main");
    let body = loop_blocks(main);
    assert_eq!(adds_in(main, &body), 2);
    let outside: usize = (0..main.blocks.len())
        .filter(|b| !body.contains(&b))
        .flat_map(|b| main.blocks[b].instrs.iter())
        .filter(|i| matches!(i, Instr::Arith { op: ArithOp::Add, kind: NumKind::Int, .. }))
        .count();
    assert!(outside >= 1);
    let out = cli::run_source(INV_SRC, "Main", vec![]);
    match out.outcome {
        cli::RunOutcome::Value(runtime::value::Value::Int(3000)) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_licm_preserves_variant_expressions() {
    let mut module = lower_src(INV_SRC);
    lir::opt::optimize_lir(&mut module, 1, "Main");
    let main = fn_by_name(&module, "Main");
    let body = loop_blocks(main);
    let mut loop_defs = vec![false; main.locals.len()];
    for b in body.iter() {
        for ins in &main.blocks[b].instrs {
            match ins {
                Instr::Const { dst, .. }
                | Instr::Copy { dst, .. }
                | Instr::Arith { dst, .. } => {
                    if (*dst) as usize >= loop_defs.len() {
                        loop_defs.resize((*dst) as usize + 1, false);
                    }
                    loop_defs[(*dst) as usize] = true;
                }
                _ => {}
            }
        }
    }
    for b in body.iter() {
        for ins in &main.blocks[b].instrs {
            if let Instr::Arith { lhs, rhs, .. } = ins {
                assert!(
                    loop_defs.get((*lhs) as usize).copied().unwrap_or(false)
                        || loop_defs.get((*rhs) as usize).copied().unwrap_or(false),
                    "{ins:?}"
                );
            }
        }
    }
}

const NESTED_SRC: &str = "fn Main(): Int {\n    let total = 2;\n    let i = 0;\n    let k = 8;\n    while i < 2 {\n        let j = 0;\n        while j < 2 {\n            let inv = k + 1;\n            total = total + inv + i + j;\n            j = j + 1;\n        }\n        i = i + 1;\n    }\n    println!(\"licm success:\", total);\n    return total;\n}\n";

#[test]
fn test_cross_backend_licm_execution() {
    let out = cli::run_source(NESTED_SRC, "Main", vec![]);
    assert_eq!(out.output, vec!["licm success: 42\n".to_string()]);
    match out.outcome {
        cli::RunOutcome::Value(runtime::value::Value::Int(42)) => {}
        other => panic!("{other:?}"),
    }
    let mut for_jit = lower_src(NESTED_SRC);
    lir::opt::optimize_lir(&mut for_jit, 1, "Main");
    let mut jit = cranelift::jit::Jit::compile(&for_jit).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 42);
    assert_eq!(llvm::codegen::execute(&for_jit, "Main").unwrap(), 42);
    let dir = crate::scratch::dir("licm");
    let src_path = dir.join("nested.rnx");
    std::fs::write(&src_path, NESTED_SRC).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg(&src_path)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bin = String::from_utf8_lossy(&build.stdout).lines().rev().find_map(|l| l.strip_prefix("artifact: ")).map(|s| s.trim().trim_end_matches(" (fresh)").to_string()).expect("build prints artifact path");
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(run.status.code().unwrap(), 42);
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "licm success: 42\n");
}

#[test]
fn test_opt_0_skips_licm() {
    let mut module = lower_src(INV_SRC);
    lir::opt::optimize_lir(&mut module, 0, "Main");
    let main = fn_by_name(&module, "Main");
    let body = loop_blocks(main);
    assert!(adds_in(main, &body) >= 3);
}

const ZERO_TRIP_SRC: &str = "fn fInt(n: Int): Int {\n    let a = 5;\n    let i = 0;\n    while i < n {\n        if i == 99 { a = 7; }\n        i = i + 1;\n    }\n    return a;\n}\nfn fBool(n: Int): Bool {\n    let a = true;\n    let i = 0;\n    while i < n {\n        if i == 99 { a = false; }\n        i = i + 1;\n    }\n    return a;\n}\nfn fStr(n: Int): String {\n    let a = \"keep\";\n    let i = 0;\n    while i < n {\n        if i == 99 { a = \"leak\"; }\n        i = i + 1;\n    }\n    return a;\n}\nfn Main(): Int {\n    println!(fInt(0));\n    println!(fBool(0));\n    println!(fStr(0));\n    println!(fInt(200));\n    return 0;\n}\n";

const ZERO_TRIP_WANT: [&str; 4] = ["5\n", "true\n", "keep\n", "7\n"];

#[test]
fn test_licm_does_not_hoist_outer_defined_stores() {
    let mut module = lower_src(
        "fn Main(): Int {\n    let a = 5;\n    let i = 0;\n    while i < 0 {\n        if i == 99 { a = 7; }\n        i = i + 1;\n    }\n    return a;\n}\n",
    );
    let snapshot = |main: &lir::instr::Function| -> Vec<String> {
        let dom = lir::licm::compute_dominators(main);
        let loops = lir::licm::find_natural_loops(main, &dom);
        assert_eq!(loops.len(), 1);
        let body = &loops.into_iter().next().unwrap().blocks;
        let ret_local = main
            .blocks
            .iter()
            .find_map(|b| match &b.term {
                lir::instr::Terminator::Ret(v) => v.first().copied(),
                _ => None,
            })
            .expect("Main returns a local");
        let mut out = Vec::new();
        for (bi, block) in main.blocks.iter().enumerate() {
            if body.contains(&bi) {
                continue;
            }
            for ins in &block.instrs {
                let writes_ret = match ins {
                    Instr::Copy { dst, .. } | Instr::Const { dst, .. } => *dst == ret_local,
                    _ => false,
                };
                if writes_ret {
                    out.push(format!("{ins:?}"));
                }
            }
        }
        out
    };
    let before = snapshot(fn_by_name(&module, "Main"));
    assert!(!before.is_empty());
    for f in &mut module.functions {
        lir::licm::loop_invariant_code_motion(f);
    }
    assert_eq!(snapshot(fn_by_name(&module, "Main")), before);
}

#[test]
fn test_cross_backend_zero_trip_loop_keeps_initial() {
    let out = cli::run_source(ZERO_TRIP_SRC, "Main", vec![]);
    let want: Vec<String> = ZERO_TRIP_WANT.iter().map(|s| s.to_string()).collect();
    assert_eq!(out.output, want);
    match out.outcome {
        cli::RunOutcome::Value(runtime::value::Value::Int(0)) => {}
        other => panic!("{other:?}"),
    }
    let mut for_jit = lower_src(ZERO_TRIP_SRC);
    lir::opt::optimize_lir(&mut for_jit, 1, "Main");
    let mut jit = cranelift::jit::Jit::compile(&for_jit).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 0);
    assert_eq!(llvm::codegen::execute(&for_jit, "Main").unwrap(), 0);
    let dir = crate::scratch::dir("licm");
    let src_path = dir.join("zerotrip.rnx");
    std::fs::write(&src_path, ZERO_TRIP_SRC).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg(&src_path)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bin = String::from_utf8_lossy(&build.stdout).lines().rev().find_map(|l| l.strip_prefix("artifact: ")).map(|s| s.trim().trim_end_matches(" (fresh)").to_string()).expect("build prints artifact path");
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(run.status.code().unwrap(), 0);
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "5\ntrue\nkeep\n7\n");
}
