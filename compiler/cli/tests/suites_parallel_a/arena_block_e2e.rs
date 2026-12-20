fn resolve_src(src: &str, tag: &str) -> (lir::instr::Module, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("arena-block-{tag}"));
    let main = dir.join("main.rnx");
    std::fs::write(&main, src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let c = frontend::semantic::check_with_files(&m, &frontend::modules::merged_decl_files(&g));
    assert!(c.iter().all(|x| x.code.is_warning()), "{c:?}");
    let mut out = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    lir::opt::optimize_lir(&mut out, 1, "Main");
    let v = lir::verify::verify(&out);
    assert!(v.is_empty(), "{v:?}");
    (out, dir)
}

fn check_all_backends(src: &str, want: i64, want_out: &[String], tag: &str) {
    let (module, dir) = resolve_src(src, tag);
    let leaked: &'static lir::instr::Module = Box::leak(Box::new(module));
    let mut machine = runtime::machine::Machine::new(leaked);
    let r = machine.call("Main", vec![]).unwrap_or_else(|e| panic!("interpreter {tag}: {e:?}"));
    match r {
        runtime::value::Value::Int(v) if v == want => {}
        other => panic!("interpreter {tag}: {other:?}"),
    }
    let got = machine.output.concat();
    let want_out: Vec<String> = want_out.to_vec();
    assert_eq!(got, want_out.join("\n") + if want_out.is_empty() { "" } else { "\n" }, "interpreter {tag} stdout");

    let mut jit = cranelift::jit::Jit::compile(leaked).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), want, "cranelift {tag}");
    assert_eq!(llvm::codegen::execute(leaked, "Main").unwrap(), want, "llvm {tag}");

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg(dir.join("main.rnx"))
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bin = String::from_utf8_lossy(&build.stdout).lines().rev().find_map(|l| l.strip_prefix("artifact: ")).map(|s| s.trim().trim_end_matches(" (fresh)").to_string()).expect("build prints artifact path");
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(run.status.code().unwrap(), want as i32, "aot {tag} exit");
    let suffix = if want_out.is_empty() { "" } else { "\n" };
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        want_out.join("\n") + suffix,
        "aot {tag} stdout"
    );
}

fn lower_err(src: &str, tag: &str) -> diagnostics::Diagnostic {
    let dir = crate::scratch::dir(&format!("arena-block-{tag}"));
    let main = dir.join("main.rnx");
    std::fs::write(&main, src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let c = frontend::semantic::check_with_files(&m, &frontend::modules::merged_decl_files(&g));
    assert!(c.iter().all(|x| x.code.is_warning()), "{c:?}");
    match lir::lower::lower(&m) {
        Ok(_) => panic!("expected lowering failure for {tag}"),
        Err(e) => e,
    }
}

const P_CLASS: &str = "class P {\n\
let v: Int;\n\
let tag: Int;\n\
init(v: Int, tag: Int) { this.v = v; this.tag = tag; }\n\
deinit { println!(\"drop {this.tag} {this.v}\"); }\n\
}\n";









#[test]
fn arena_block_basic_all_backends() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        fn getv(p: P): Int {{ return p.v + p.tag; }}\n\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        let before = a.alloc(24, 8);\n\
        a.reset();\n\
        arena a {{\n\
        let p = new P(40, 2);\n\
        let q = new P(1, 1);\n\
        println!(\"sum {{}}\", getv(p) + q.v);\n\
        }}\n\
        println!(\"after block\");\n\
        println!(\"reuse {{}}\", a.alloc(24, 8) == before);\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(
        &src,
        0,
        &[
            "sum 43".to_string(),
            "drop 1 1".to_string(),
            "drop 2 40".to_string(),
            "after block".to_string(),
            "reuse true".to_string(),
        ],
        "basic",
    );
}

#[test]
fn arena_block_genref_invalidated() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        class Holder {{\n\
        let g: GenRef<P>;\n\
        init(g: GenRef<P>) {{ this.g = g; }}\n\
        fn getV(): Int {{\n\
        let v = this.g.get();\n\
        if v == null {{ return -1; }}\n\
        return v.v;\n\
        }}\n\
        }}\n\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        let heap = new P(9, 0);\n\
        let holder = new Holder(GenRef.of(heap));\n\
        println!(\"before {{}}\", holder.getV());\n\
        arena a {{\n\
        let p = new P(7, 5);\n\
        holder.g = GenRef.of(p);\n\
        println!(\"inside {{}}\", holder.getV());\n\
        }}\n\
        println!(\"after {{}}\", holder.getV());\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(
        &src,
        0,
        &[
            "before 9".to_string(),
            "inside 7".to_string(),
            "drop 5 7".to_string(),
            "after -1".to_string(),
            "drop 0 9".to_string(),
        ],
        "genref",
    );
}

#[test]
fn arena_block_nested() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        let b = new FrameArena(4096);\n\
        arena a {{\n\
        let p = new P(1, 1);\n\
        arena b {{\n\
        let q = new P(2, 2);\n\
        println!(\"inner {{}}\", p.v + q.v);\n\
        }}\n\
        println!(\"mid {{}}\", p.v);\n\
        }}\n\
        println!(\"done\");\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(
        &src,
        0,
        &[
            "inner 3".to_string(),
            "drop 2 2".to_string(),
            "mid 1".to_string(),
            "drop 1 1".to_string(),
            "done".to_string(),
        ],
        "nested",
    );
}

#[test]
fn arena_block_loop_allocations() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        let sum = 0;\n\
        arena a {{\n\
        let i = 0;\n\
        while i < 1000 {{\n\
        let p = new P(i, 0);\n\
        sum = sum + p.v;\n\
        i = i + 1;\n\
        }}\n\
        }}\n\
        println!(\"sum {{}}\", sum);\n\
        return sum;\n\
        }}\n"
    );
    let (module, dir) = resolve_src(&src, "loop");
    let leaked: &'static lir::instr::Module = Box::leak(Box::new(module));
    let mut machine = runtime::machine::Machine::new(leaked);
    let r = machine.call("Main", vec![]).expect("interpreter loop");
    assert_eq!(r, runtime::value::Value::Int(499500), "interpreter loop sum");
    let out = machine.output.concat();
    assert_eq!(out.matches("drop 0 ").count(), 1000, "interpreter exit walk count");
    assert!(out.ends_with("sum 499500\n"), "interpreter loop tail");

    let mut jit = cranelift::jit::Jit::compile(leaked).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), 499500, "cranelift loop sum");
    assert_eq!(llvm::codegen::execute(leaked, "Main").unwrap(), 499500, "llvm loop sum");

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg(dir.join("main.rnx"))
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bin = String::from_utf8_lossy(&build.stdout).lines().rev().find_map(|l| l.strip_prefix("artifact: ")).map(|s| s.trim().trim_end_matches(" (fresh)").to_string()).expect("build prints artifact path");
    let run = std::process::Command::new(&bin).output().unwrap();
    let stdout = String::from_utf8(run.stdout).unwrap();
    assert_eq!(stdout.matches("drop 0 ").count(), 1000, "aot exit walk count");
    assert!(stdout.ends_with("sum 499500\n"), "aot loop tail");
}

#[test]
fn arena_block_throw_runs_exit() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        let before = a.alloc(24, 8);\n\
        a.reset();\n\
        try {{\n\
        arena a {{\n\
        let p = new P(3, 3);\n\
        println!(\"in {{}}\", p.v);\n\
        throw 7;\n\
        }}\n\
        }} catch (err) {{\n\
        println!(\"caught\");\n\
        }}\n\
        println!(\"reuse {{}}\", a.alloc(24, 8) == before);\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(
        &src,
        0,
        &[
            "in 3".to_string(),
            "drop 3 3".to_string(),
            "caught".to_string(),
            "reuse true".to_string(),
        ],
        "throw",
    );
}

#[test]
fn arena_block_throwing_call_runs_exit() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        fn boom(): Int throws {{ throw 5; }}\n\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        try {{\n\
        arena a {{\n\
        let p = new P(4, 4);\n\
        println!(\"in {{}}\", p.v);\n\
        let r = boom();\n\
        println!(\"never {{}}\", r);\n\
        }}\n\
        }} catch (err) {{\n\
        println!(\"caught\");\n\
        }}\n\
        println!(\"done\");\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(
        &src,
        0,
        &[
            "in 4".to_string(),
            "drop 4 4".to_string(),
            "caught".to_string(),
            "done".to_string(),
        ],
        "throwing-call",
    );
}

#[test]
fn arena_block_escape_return_rejected() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        fn f(a: FrameArena): P {{\n\
        arena a {{\n\
        let p = new P(1, 1);\n\
        return p;\n\
        }}\n\
        }}\n\
        fn Main(): Int {{ return 0; }}\n"
    );
    let d = lower_err(&src, "escape-return");
    assert_eq!(d.code.as_str(), "E108", "{d:?}");
    assert!(d.message.contains("frame object escapes its arena block"), "{d:?}");
    assert!(d.hint.as_deref().unwrap_or_default().contains("frame object escapes its arena block"), "{d:?}");
}

#[test]
fn arena_block_escape_store_rejected() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        class Holder {{ let child: P? = null; }}\n\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        let h = new Holder();\n\
        arena a {{\n\
        let p = new P(1, 1);\n\
        h.child = p;\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    let d = lower_err(&src, "escape-store");
    assert_eq!(d.code.as_str(), "E108", "{d:?}");
    assert!(d.message.contains("frame object escapes its arena block"), "{d:?}");
}

#[test]
fn arena_block_escape_capture_rejected() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        {P_CLASS}\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        arena a {{\n\
        let p = new P(1, 1);\n\
        let c = (): Int => {{ return p.v; }};\n\
        println!(\"{{}}\", c());\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    let d = lower_err(&src, "escape-capture");
    assert_eq!(d.code.as_str(), "E108", "{d:?}");
    assert!(d.message.contains("frame object escapes its arena block"), "{d:?}");
}

#[test]
fn arena_block_freestanding_emit_obj() {
    let dir = crate::scratch::dir("arena-block-freestanding");
    std::fs::write(
        dir.join("Project.config"),
        "export default {\n    project: {\n        name: \"arenafs\",\n        version: \"0.1.0\"\n    },\n    entries: { main: \"src/main.rnx\" }\n}\n",
    )
    .unwrap();
    let src_dir = dir.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let main = src_dir.join("main.rnx");
    std::fs::write(
        &main,
        "import { FrameArena } from \"@std/alloc\";\n\
class P {\n\
let v: Int;\n\
init(v: Int) { this.v = v; }\n\
}\n\
fn Main(): Int {\n\
let a = new FrameArena(4096);\n\
let total = 0;\n\
arena a {\n\
let p = new P(3);\n\
total = total + p.v;\n\
}\n\
return total;\n\
}\n",
    )
    .unwrap();
    let pack = crate::scratch::dir("arena-block-freestanding-pack-x86_64-unknown-none");
    crate::pack_fixture::write_pack(&pack, "x86_64-unknown-none", "arena-block");
    let cache = crate::scratch::dir("arena-block-freestanding-cache-x86_64-unknown-none");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rnx"))
        .arg("build")
        .arg(&main)
        .arg("--emit-obj")
        .arg("--target")
        .arg("x86_64-unknown-none")
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../stdlib/src"))
        .env("RNX_SYSROOT", pack.path())
        .env("RNX_CACHE_HOME", cache.path())
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn arena_block_escape_spawn_rejected() {
    let src = format!(
        "import {{ FrameArena }} from \"@std/alloc\";\n\
        import {{ Thread }} from \"@std/sync\";\n\
        {P_CLASS}\
        fn Main(): Int {{\n\
        let a = new FrameArena(4096);\n\
        arena a {{\n\
        let p = new P(1, 1);\n\
        let t = Thread.spawn((): Int => {{ return p.v; }});\n\
        println!(\"{{}}\", t.join());\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    let d = lower_err(&src, "escape-spawn");
    assert_eq!(d.code.as_str(), "E108", "{d:?}");
    assert!(d.message.contains("frame object escapes its arena block"), "{d:?}");
}
