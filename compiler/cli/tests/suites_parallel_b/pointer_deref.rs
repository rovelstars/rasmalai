fn resolve_src(src: &str, tag: &str) -> (lir::instr::Module, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("ptrderef-{tag}"));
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

fn lower_err(src: &str, tag: &str) -> diagnostics::Diagnostic {
    let dir = crate::scratch::dir(&format!("ptrderef-{tag}"));
    let main = dir.join("main.rnx");
    std::fs::write(&main, src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let err = lir::lower::lower(&m).expect_err("expected lowering error");
    err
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

const PRELUDE: &str = "import { ByteBuffer } from \"@std/bytes\";\n";

#[test]
fn raw_read_write_volatile() {
    let src = format!(
        "{PRELUDE}\nfn Main(): Int {{\n\
        let buf = ByteBuffer.allocate(32);\n\
        unsafe {{\n\
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(buf.address());\n\
        ptr.write(42);\n\
        assert(ptr.read() == 42, \"rw\");\n\
        ptr.writeVolatile(999);\n\
        assert(ptr.readVolatile() == 999, \"vol\");\n\
        assert(buf.readInt32LE(0) == 999, \"visible\");\n\
        println!(\"raw-ok\");\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(&src, 0, &["raw-ok".to_string()], "raw");
}

#[test]
fn float_bool_pointees() {
    let src = format!(
        "{PRELUDE}\nfn Main(): Int {{\n\
        let buf = ByteBuffer.allocate(32);\n\
        unsafe {{\n\
        let fptr: Pointer<Float> = Pointer.fromAddress<Float>(buf.address());\n\
        fptr.write(1.5);\n\
        assert(fptr.read() == 1.5, \"float\");\n\
        let bptr: Pointer<Bool> = Pointer.fromAddress<Bool>(buf.address());\n\
        bptr.write(true);\n\
        assert(bptr.read() == true, \"bool\");\n\
        bptr.write(false);\n\
        assert(bptr.read() == false, \"bool2\");\n\
        println!(\"scalar-ok\");\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(&src, 0, &["scalar-ok".to_string()], "scalar");
}

#[test]
fn deref_sugar_and_arithmetic() {
    let src = format!(
        "{PRELUDE}\nfn Main(): Int {{\n\
        let buf = ByteBuffer.allocate(32);\n\
        unsafe {{\n\
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(buf.address());\n\
        *ptr = 42;\n\
        assert(*ptr == 42, \"sugar\");\n\
        *(ptr + 8) = 7;\n\
        assert(*(ptr + 8) == 7, \"arith\");\n\
        assert(buf.readInt32LE(8) == 7, \"visible\");\n\
        println!(\"sugar-ok\");\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(&src, 0, &["sugar-ok".to_string()], "sugar");
}

#[test]
fn read_outside_unsafe_is_e202() {
    let err = lower_err(
        "fn Main(): Int {\n\
        let p: Pointer<Int>;\n\
        unsafe {\n\
        p = Pointer.fromAddress<Int>(8);\n\
        }\n\
        let v = p.read();\n\
        return 0;\n\
        }\n",
        "e202read",
    );
    assert_eq!(err.code, diagnostics::Code::E202, "{err:?}");
    assert!(err.message.contains("unsafe"), "{err:?}");
}

#[test]
fn write_outside_unsafe_is_e202() {
    let err = lower_err(
        "fn Main(): Int {\n\
        let p: Pointer<Int>;\n\
        unsafe {\n\
        p = Pointer.fromAddress<Int>(8);\n\
        }\n\
        p.write(1);\n\
        return 0;\n\
        }\n",
        "e202write",
    );
    assert_eq!(err.code, diagnostics::Code::E202, "{err:?}");
}

#[test]
fn from_address_outside_unsafe_is_e202() {
    let err = lower_err(
        "fn Main(): Int {\n\
        let ptr = Pointer.fromAddress<Int>(8);\n\
        return 0;\n\
        }\n",
        "e202from",
    );
    assert_eq!(err.code, diagnostics::Code::E202, "{err:?}");
}

#[test]
fn untyped_pointer_read_needs_annotation() {
    let err = lower_err(
        "fn Main(): Int {\n\
        unsafe {\n\
        let ptr = Pointer.fromAddress(8);\n\
        let v = ptr.read();\n\
        }\n\
        return 0;\n\
        }\n",
        "untyped",
    );
    assert_eq!(err.code, diagnostics::Code::E108, "{err:?}");
    assert!(err.message.contains("Pointer<Int>"), "{err:?}");
}

#[test]
fn stack_token_read_fails_cleanly() {
    let (module, _dir) = resolve_src(
        "fn Main(): Int {\n\
        let x: Int = 5;\n\
        unsafe {\n\
        let p: Pointer<Int> = &x;\n\
        let v = p.read();\n\
        }\n\
        return 0;\n\
        }\n",
        "token",
    );
    let leaked: &'static lir::instr::Module = Box::leak(Box::new(module));
    let mut machine = runtime::machine::Machine::new(leaked);
    let r = machine.call("Main", vec![]);
    match r {
        Err(runtime::machine::ExecError::Fatal(m)) => assert!(m.contains("stack-local token"), "{m}"),
        other => panic!("expected clean stack-token failure, got {other:?}"),
    }
}

#[test]
fn address_of_local_rejected_on_jit() {
    let (module, _dir) = resolve_src(
        "fn Main(): Int {\n\
        let x: Int = 5;\n\
        unsafe {\n\
        let p = &x;\n\
        println!(p);\n\
        }\n\
        return 0;\n\
        }\n",
        "addrof",
    );
    let leaked: &'static lir::instr::Module = Box::leak(Box::new(module));
    let r = cranelift::jit::Jit::compile(leaked);
    match r {
        Err(e) => assert!(e.message.contains("stack local"), "{e}"),
        Ok(_) => panic!("expected jit rejection of address-of-local"),
    }
}

#[test]
fn volatile_scalar_widths() {
    let src = format!(
        "{PRELUDE}\nfn Main(): Int {{\n\
        let buf = ByteBuffer.allocate(64);\n\
        unsafe {{\n\
        let ip: Pointer<Int> = Pointer.fromAddress<Int>(buf.address());\n\
        ip.write(11);\n\
        ip.writeVolatile(42);\n\
        assert(ip.readVolatile() == 42, \"i64 volatile\");\n\
        let bp: Pointer<Byte> = Pointer.fromAddress<Byte>(buf.address() + 8);\n\
        bp.write(7);\n\
        bp.writeVolatile(250);\n\
        assert(bp.readVolatile() == 250, \"byte volatile\");\n\
        let boolp: Pointer<Bool> = Pointer.fromAddress<Bool>(buf.address() + 16);\n\
        boolp.write(false);\n\
        boolp.writeVolatile(true);\n\
        assert(boolp.readVolatile() == true, \"bool volatile\");\n\
        let fp: Pointer<Float> = Pointer.fromAddress<Float>(buf.address() + 24);\n\
        fp.write(0.5);\n\
        fp.writeVolatile(1.5);\n\
        assert(fp.readVolatile() == 1.5, \"float volatile\");\n\
        }}\n\
        println!(\"vol-widths\");\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(&src, 0, &["vol-widths".to_string()], "volwidths");
}

#[test]
fn atomic_int_ops() {
    let src = format!(
        "{PRELUDE}\nfn Main(): Int {{\n\
        let buf = ByteBuffer.allocate(32);\n\
        unsafe {{\n\
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(buf.address());\n\
        ptr.atomicStore(40);\n\
        assert(ptr.atomicLoad() == 40, \"atomic load\");\n\
        assert(ptr.atomicFetchAdd(2) == 40, \"fetchAdd returns previous\");\n\
        assert(ptr.atomicLoad() == 42, \"fetchAdd stores sum\");\n\
        assert(ptr.atomicCas(42, 7) == true, \"cas swaps on match\");\n\
        assert(ptr.atomicLoad() == 7, \"cas stored new value\");\n\
        assert(ptr.atomicCas(42, 9) == false, \"cas refuses on mismatch\");\n\
        assert(ptr.atomicLoad() == 7, \"failed cas leaves value\");\n\
        println!(\"atomic-int-ok\");\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(&src, 0, &["atomic-int-ok".to_string()], "atomicint");
}

#[test]
fn atomic_byte_ops() {
    let src = format!(
        "{PRELUDE}\nfn Main(): Int {{\n\
        let buf = ByteBuffer.allocate(32);\n\
        unsafe {{\n\
        let bp: Pointer<Byte> = Pointer.fromAddress<Byte>(buf.address() + 8);\n\
        bp.atomicStore(250);\n\
        assert(bp.atomicLoad() == 250, \"byte atomic load\");\n\
        assert(bp.atomicFetchAdd(10) == 250, \"byte fetchAdd returns previous\");\n\
        assert(bp.atomicLoad() == 4, \"byte fetchAdd wraps at 256\");\n\
        assert(bp.atomicCas(4, 200) == true, \"byte cas swaps on match\");\n\
        assert(bp.atomicCas(4, 1) == false, \"byte cas refuses on mismatch\");\n\
        assert(bp.atomicLoad() == 200, \"byte failed cas leaves value\");\n\
        println!(\"atomic-byte-ok\");\n\
        }}\n\
        return 0;\n\
        }}\n"
    );
    check_all_backends(&src, 0, &["atomic-byte-ok".to_string()], "atomicbyte");
}

#[test]
fn atomic_float_pointee_is_e108() {
    let err = lower_err(
        "fn Main(): Int {\n\
        let buf_addr = 8;\n\
        unsafe {\n\
        let ptr: Pointer<Float> = Pointer.fromAddress<Float>(buf_addr);\n\
        let v = ptr.atomicLoad();\n\
        }\n\
        return 0;\n\
        }\n",
        "atomicfloat",
    );
    assert_eq!(err.code, diagnostics::Code::E108, "{err:?}");
    assert!(err.message.contains("atomicLoad"), "{err:?}");
}

#[test]
fn atomic_outside_unsafe_is_e202() {
    let err = lower_err(
        "fn Main(): Int {\n\
        let p: Pointer<Int>;\n\
        unsafe {\n\
        p = Pointer.fromAddress<Int>(8);\n\
        }\n\
        let v = p.atomicLoad();\n\
        return 0;\n\
        }\n",
        "atomice202",
    );
    assert_eq!(err.code, diagnostics::Code::E202, "{err:?}");
}

#[test]
fn atomic_threaded_fetch_add() {
    let src = "import { ByteBuffer } from \"@std/bytes\";\n\
        import { Thread } from \"@std/sync\";\n\
        fn bump(addr: Int): Int {\n\
        unsafe {\n\
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(addr);\n\
        let i = 0;\n\
        while i < 1000 {\n\
        ptr.atomicFetchAdd(1);\n\
        i = i + 1;\n\
        }\n\
        }\n\
        return 0;\n\
        }\n\
        fn Main(): Int {\n\
        let buf = ByteBuffer.allocate(32);\n\
        let addr = buf.address();\n\
        unsafe {\n\
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(addr);\n\
        ptr.atomicStore(0);\n\
        }\n\
        let h1 = Thread.spawn((): Int => bump(addr));\n\
        let h2 = Thread.spawn((): Int => bump(addr));\n\
        h1.join();\n\
        h2.join();\n\
        unsafe {\n\
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(addr);\n\
        assert(ptr.atomicLoad() == 2000, \"threaded fetchAdd total\");\n\
        }\n\
        println!(\"atomic-threads-ok\");\n\
        return 0;\n\
        }\n";
    check_all_backends(src, 0, &["atomic-threads-ok".to_string()], "atomicthreads");
}
