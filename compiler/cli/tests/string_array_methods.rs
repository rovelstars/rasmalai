#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

fn resolve_src(src: &str, tag: &str) -> (lir::instr::Module, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("strarr-{tag}"));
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

const SCRIPT: &str = "fn Main(): Int {\n\
    let text = \"  hello world  \";\n\
    assert(text.trim() == \"hello world\", \"trim\");\n\
    assert(text.trim().slice(0, 5) == \"hello\", \"slice\");\n\
    assert(text.trim().indexOf(\"world\") == 6, \"index\");\n\
    assert(\"abc\".concat(\"def\") == \"abcdef\", \"concat\");\n\
    assert(\"abc\".charCodeAt(1) == 98, \"char\");\n\
    assert(\"hello\".length() == 5, \"len call\");\n\
    assert(\"hello\".length == 5, \"len prop\");\n\
    let arr = [1, 2, 3];\n\
    arr.push(4);\n\
    assert(arr.length() == 4, \"push len\");\n\
    assert(arr.length == 4, \"len prop\");\n\
    assert(arr.pop() == 4, \"pop\");\n\
    assert(arr.length() == 3, \"pop len\");\n\
    return 0;\n\
}\n";

#[test]
fn string_array_methods_all_backends() {
    check_all_backends(SCRIPT, 0, &[], "script");
}

#[test]
fn string_methods_print_output() {
    check_all_backends(
        "fn Main(): Int {\nprintln!(\"  hi  \".trim());\nprintln!(\"abcdef\".slice(2, 5));\nprintln!([].isEmpty());\nprintln!([1].len());\nreturn 0;\n}\n",
        0,
        &["hi".to_string(), "cde".to_string(), "true".to_string(), "1".to_string()],
        "print",
    );
}

const SPLIT_COUNTS_SRC: &str = "fn Main(): Int {\n    let line = \"abcdefghij\\n\";\n    assert(line.repeat(8000).split(\"\\n\").length() == 8001, \"small split count\");\n    assert(line.repeat(32000).split(\"\\n\").length() == 32001, \"big split count\");\n    let uni = \"h\u{e9}llo\u{25c6}world\".split(\"\u{25c6}\");\n    assert(uni.length() == 2 && uni[0] == \"h\u{e9}llo\", \"multibyte split\");\n    let chars = \"hey\".split(\"\");\n    assert(chars.length() == 3 && chars[1] == \"e\", \"empty delimiter splits chars\");\n    println!(\"split counts ok\");\n    return 0;\n}\n";

#[test]
fn string_split_counts_and_multibyte() {
    check_all_backends(SPLIT_COUNTS_SRC, 0, &["split counts ok".to_string()], "splitcounts");
}
