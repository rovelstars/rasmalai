fn resolve_src(src: &str, tag: &str) -> (lir::instr::Module, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("collsort-{tag}"));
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

const SORT: &str = "import { sortBy } from \"@std/collections\";\n";

#[test]
fn collections_sort_int_ascending_and_descending() {
    check_all_backends(
        &format!("{SORT}fn Main(): Int {{\n\
        let xs = [3, 1, 2, 1];\n\
        let asc: Array<Int> = sortBy(xs, (a: Int, b: Int): Int => a - b);\n\
        assert(asc.length() == 4, \"asc len\");\n\
        assert(asc[0] == 1 && asc[1] == 1 && asc[2] == 2 && asc[3] == 3, \"asc values\");\n\
        let desc: Array<Int> = sortBy(xs, (a: Int, b: Int): Int => b - a);\n\
        assert(desc[0] == 3 && desc[1] == 2 && desc[2] == 1 && desc[3] == 1, \"desc values\");\n\
        println!(asc.join(\",\"));\n\
        println!(desc.join(\",\"));\n\
        return 0;\n\
        }}\n"),
        0,
        &["1,1,2,3".to_string(), "3,2,1,1".to_string()],
        "intasc",
    );
}

#[test]
fn collections_sort_by_does_not_mutate_input() {
    check_all_backends(
        &format!("{SORT}fn Main(): Int {{\n\
        let xs = [3, 1, 2];\n\
        let sorted: Array<Int> = sortBy(xs, (a: Int, b: Int): Int => a - b);\n\
        assert(xs.length() == 3 && xs[0] == 3 && xs[1] == 1 && xs[2] == 2, \"input unchanged\");\n\
        sorted.push(9);\n\
        assert(xs.length() == 3, \"result is a separate array\");\n\
        println!(xs.join(\",\"), sorted.join(\",\"));\n\
        return 0;\n\
        }}\n"),
        0,
        &["3,1,2 1,2,3,9".to_string()],
        "nomutate",
    );
}

#[test]
fn collections_sort_assign_back_updates_variable() {
    check_all_backends(
        &format!("{SORT}fn Main(): Int {{\n\
        let xs = [2, 3, 1];\n\
        let out: Array<Int> = sortBy(xs, (a: Int, b: Int): Int => a - b);\n\
        assert(out.length() == 3 && out[0] == 1 && out[1] == 2 && out[2] == 3, \"returned array sorted\");\n\
        xs = sortBy(xs, (a: Int, b: Int): Int => a - b);\n\
        assert(xs[0] == 1 && xs[1] == 2 && xs[2] == 3, \"assign back updates variable\");\n\
        println!(xs.join(\",\"));\n\
        return 0;\n\
        }}\n"),
        0,
        &["1,2,3".to_string()],
        "assignback",
    );
}

#[test]
fn collections_sort_strings() {
    check_all_backends(
        &format!(
            "{SORT}fn cmpStr(a: String, b: String): Int {{\n\
        if a < b {{\n\
        return -1;\n\
        }}\n\
        if a > b {{\n\
        return 1;\n\
        }}\n\
        return 0;\n\
        }}\n\
        fn Main(): Int {{\n\
        let words = [\"pear\", \"apple\", \"kiwi\", \"apple\"];\n\
        let sorted: Array<String> = sortBy(words, (a: String, b: String): Int => cmpStr(a, b));\n\
        assert(sorted.length() == 4, \"len\");\n\
        assert(sorted[0] == \"apple\" && sorted[1] == \"apple\" && sorted[2] == \"kiwi\" && sorted[3] == \"pear\", \"words\");\n\
        println!(sorted.join(\",\"));\n\
        return 0;\n\
        }}\n"
        ),
        0,
        &["apple,apple,kiwi,pear".to_string()],
        "strings",
    );
}

#[test]
fn collections_sort_objects_by_field_is_stable() {
    check_all_backends(
        &format!(
            "{SORT}class Task {{\n\
        let deadline: Int;\n\
        let tag: Int;\n\
        init(deadline: Int, tag: Int) {{\n\
        this.deadline = deadline;\n\
        this.tag = tag;\n\
        }}\n\
        }}\n\
        fn Main(): Int {{\n\
        let tasks: Array<Task> = [new Task(5, 0), new Task(1, 1), new Task(3, 2), new Task(1, 3), new Task(5, 4), new Task(3, 5)];\n\
        let sorted: Array<Task> = sortBy(tasks, (a: Task, b: Task): Int => a.deadline - b.deadline);\n\
        assert(sorted.length() == 6, \"len\");\n\
        assert(sorted[0].deadline == 1 && sorted[0].tag == 1, \"first\");\n\
        assert(sorted[1].deadline == 1 && sorted[1].tag == 3, \"tie keeps input order\");\n\
        assert(sorted[2].deadline == 3 && sorted[2].tag == 2, \"third\");\n\
        assert(sorted[3].deadline == 3 && sorted[3].tag == 5, \"tie keeps input order 2\");\n\
        assert(sorted[4].deadline == 5 && sorted[4].tag == 0, \"fifth\");\n\
        assert(sorted[5].deadline == 5 && sorted[5].tag == 4, \"tie keeps input order 3\");\n\
        let i = 0;\n\
        while i < sorted.length() {{\n\
        println!(sorted[i].deadline, sorted[i].tag);\n\
        i = i + 1;\n\
        }}\n\
        return 0;\n\
        }}\n"
        ),
        0,
        &[
            "1 1".to_string(),
            "1 3".to_string(),
            "3 2".to_string(),
            "3 5".to_string(),
            "5 0".to_string(),
            "5 4".to_string(),
        ],
        "objects",
    );
}

#[test]
fn collections_sort_empty_single_sorted_and_reverse() {
    check_all_backends(
        &format!("{SORT}fn Main(): Int {{\n\
        let empty: Array<Int> = [];\n\
        let sortedEmpty: Array<Int> = sortBy(empty, (a: Int, b: Int): Int => a - b);\n\
        assert(sortedEmpty.length() == 0, \"empty\");\n\
        let one = [7];\n\
        let sortedOne: Array<Int> = sortBy(one, (a: Int, b: Int): Int => a - b);\n\
        assert(sortedOne.length() == 1 && sortedOne[0] == 7, \"single\");\n\
        let already = [1, 2, 3, 4];\n\
        let sortedAlready: Array<Int> = sortBy(already, (a: Int, b: Int): Int => a - b);\n\
        assert(sortedAlready.join(\",\") == \"1,2,3,4\", \"already sorted\");\n\
        let reverse = [4, 3, 2, 1];\n\
        let sortedReverse: Array<Int> = sortBy(reverse, (a: Int, b: Int): Int => a - b);\n\
        assert(sortedReverse.join(\",\") == \"1,2,3,4\", \"reverse sorted\");\n\
        println!(\"edges-ok\");\n\
        return 0;\n\
        }}\n"),
        0,
        &["edges-ok".to_string()],
        "edges",
    );
}

#[test]
fn collections_sort_larger_reverse_array() {
    check_all_backends(
        &format!("{SORT}fn Main(): Int {{\n\
        let big: Array<Int> = [];\n\
        let n = 0;\n\
        while n < 50 {{\n\
        big.push(50 - n);\n\
        n = n + 1;\n\
        }}\n\
        let sorted: Array<Int> = sortBy(big, (a: Int, b: Int): Int => a - b);\n\
        assert(sorted.length() == 50, \"len\");\n\
        assert(sorted[0] == 1 && sorted[24] == 25 && sorted[49] == 50, \"spot values\");\n\
        let i = 1;\n\
        while i < sorted.length() {{\n\
        assert(sorted[i - 1] <= sorted[i], \"nondecreasing\");\n\
        i = i + 1;\n\
        }}\n\
        println!(sorted[0], sorted[49]);\n\
        return 0;\n\
        }}\n"),
        0,
        &["1 50".to_string()],
        "larger",
    );
}

#[test]
fn collections_sort_in_place_mutates_caller_array() {
    check_all_backends(
        &format!("import {{ sortInPlaceBy }} from \"@std/collections\";\nfn cmpStr(a: String, b: String): Int {{\n\
        if a < b {{ return -1; }}\n\
        if a > b {{ return 1; }}\n\
        return 0;\n\
        }}\n\
        fn Main(): Int {{\n\
        let xs = [3, 1, 2];\n\
        let out: Array<Int> = sortInPlaceBy(xs, (a: Int, b: Int): Int => a - b);\n\
        assert(out.length() == 3 && out[0] == 1 && out[1] == 2 && out[2] == 3, \"returned array sorted\");\n\
        assert(xs[0] == 1 && xs[1] == 2 && xs[2] == 3, \"caller array sorted without assign-back\");\n\
        let ss = [\"b\", \"a\"];\n\
        sortInPlaceBy(ss, (a: String, b: String): Int => cmpStr(a, b));\n\
        assert(ss[0] == \"a\" && ss[1] == \"b\", \"string array sorted in place\");\n\
        let empty: Array<Int> = [];\n\
        sortInPlaceBy(empty, (a: Int, b: Int): Int => a - b);\n\
        assert(empty.length() == 0, \"empty stays empty\");\n\
        println!(xs.join(\",\"), ss.join(\",\"));\n\
        return 0;\n\
        }}\n"),
        0,
        &["1,2,3 a,b".to_string()],
        "inplace",
    );
}
