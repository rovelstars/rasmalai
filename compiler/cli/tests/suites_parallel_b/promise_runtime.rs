fn resolve_src(src: &str, tag: &str) -> (lir::instr::Module, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("promise-{tag}"));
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

#[test]
fn resolve_and_reject_unwrap_via_wait() {
    check_all_backends(
        "fn Main(): Int {\n\
        let a: Result<Int, String> = Promise.resolve(41).wait();\n\
        println!(a.unwrap());\n\
        let b: Result<Int, String> = Promise.reject<Int>(\"boom\").wait();\n\
        switch b {\n\
        case .Ok(v): println!(v); pass;\n\
        case .Err(e): println!(e); pass;\n\
        }\n\
        return 0;\n\
        }\n",
        0,
        &["41".to_string(), "boom".to_string()],
        "resolve",
    );
}

#[test]
fn then_catch_finally_chains() {
    check_all_backends(
        "fn Main(): Int {\n\
        let a: Result<Int, String> = Promise.resolve(20).then<Int>((v) => v + 1).wait();\n\
        println!(a.unwrap());\n\
        let b: Result<Int, String> = Promise.reject<Int>(\"x\").catchReject<Int>((e) => 99).wait();\n\
        println!(b.unwrap());\n\
        let c: Result<Int, String> = Promise.resolve(7).finallyDo(() => println!(\"fin\")).wait();\n\
        println!(c.unwrap());\n\
        return 0;\n\
        }\n",
        0,
        &[
            "21".to_string(),
            "99".to_string(),
            "fin".to_string(),
            "7".to_string(),
        ],
        "chains",
    );
}

#[test]
fn all_preserves_index_order() {
    check_all_backends(
        "fn Main(): Int {\n\
        let ps: Array<Promise<Int>> = [Promise.resolve(1), Promise.resolve(2), Promise.resolve(3)];\n\
        let all: Result<Array<Int>, String> = Promise.all<Int>(ps).wait();\n\
        let got = all.unwrap();\n\
        println!(got[0]);\n\
        println!(got[1]);\n\
        println!(got[2]);\n\
        return 0;\n\
        }\n",
        0,
        &["1".to_string(), "2".to_string(), "3".to_string()],
        "all",
    );
}

#[test]
fn race_settles_first() {
    check_all_backends(
        "fn Main(): Int {\n\
        let ps: Array<Promise<Int>> = [Promise.resolve(1), Promise.resolve(2)];\n\
        println!(Promise.race<Int>(ps).wait().unwrap());\n\
        return 0;\n\
        }\n",
        0,
        &["1".to_string()],
        "race",
    );
}

#[test]
fn all_settled_keeps_values_and_reasons() {
    check_all_backends(
        "fn Main(): Int {\n\
        let ps: Array<Promise<Int>> = [Promise.resolve(5), Promise.reject<Int>(\"bad\")];\n\
        let all: Result<Array<PromiseResult<Int>>, String> = Promise.allSettled<Int>(ps).wait();\n\
        let got: Array<PromiseResult<Int>> = all.unwrap();\n\
        println!(got[0].status);\n\
        let v0 = got[0].value;\n\
        if v0 == null {\n\
        println!(-1);\n\
        } else {\n\
        println!(v0);\n\
        }\n\
        println!(got[1].status);\n\
        println!(got[1].reason);\n\
        return 0;\n\
        }\n",
        0,
        &[
            "fulfilled".to_string(),
            "5".to_string(),
            "rejected".to_string(),
            "bad".to_string(),
        ],
        "allsettled",
    );
}

#[test]
fn any_first_success_and_aggregate_failure() {
    check_all_backends(
        "fn Main(): Int {\n\
        let mixed: Array<Promise<Int>> = [Promise.reject<Int>(\"no\"), Promise.resolve(5)];\n\
        let first: Result<Int, String> = Promise.any<Int>(mixed).wait();\n\
        println!(first.unwrap());\n\
        let doomed: Array<Promise<Int>> = [Promise.reject<Int>(\"a\"), Promise.reject<Int>(\"b\")];\n\
        let last: Result<Int, String> = Promise.any<Int>(doomed).wait();\n\
        switch last {\n\
        case .Ok(v): println!(v); pass;\n\
        case .Err(e): println!(e); pass;\n\
        }\n\
        return 0;\n\
        }\n",
        0,
        &[
            "5".to_string(),
            "AggregateError: all promises rejected".to_string(),
        ],
        "any",
    );
}

#[test]
fn with_resolvers_settles_from_worker_thread() {
    check_all_backends(
        "import { AtomicInt } from \"@std/sync\";\n\
        fn settler(wr: PromiseWithResolvers<Int>): Int {\n\
        wr.resolve(42);\n\
        AtomicInt.byId(70001).set(1);\n\
        return 0;\n\
        }\n\
        fn Main(): Int {\n\
        AtomicInt.byId(70001).set(0);\n\
        let wr = Promise.withResolvers<Int>();\n\
        let h = Thread.spawn((): Int => settler(wr));\n\
        let r: Result<Int, String> = wr.promise.wait();\n\
        h.join();\n\
        println!(r.unwrap());\n\
        println!(AtomicInt.byId(70001).get());\n\
        return 0;\n\
        }\n",
        0,
        &["42".to_string(), "1".to_string()],
        "resolvers",
    );
}

#[test]
fn wait_blocks_until_settlement() {
    check_all_backends(
        "import { Clock } from \"@std/time\";\n\
        fn settler(wr: PromiseWithResolvers<Int>): Int {\n\
        let t0 = Clock.mono().toMillis();\n\
        while Clock.mono().toMillis() - t0 < 200 {\n\
        }\n\
        wr.resolve(9);\n\
        return 0;\n\
        }\n\
        fn Main(): Int {\n\
        let wr = Promise.withResolvers<Int>();\n\
        let h = Thread.spawn((): Int => settler(wr));\n\
        let t0 = Clock.mono().toMillis();\n\
        let r: Result<Int, String> = wr.promise.wait();\n\
        let dt = Clock.mono().toMillis() - t0;\n\
        h.join();\n\
        println!(r.unwrap());\n\
        assert(dt >= 100, \"wait returned before settlement\");\n\
        return 0;\n\
        }\n",
        0,
        &["9".to_string()],
        "blocking",
    );
}

#[test]
fn wait_survives_past_former_five_second_cap() {
    let (module, _dir) = resolve_src(
        "import { Clock } from \"@std/time\";\n\
         fn settler(wr: PromiseWithResolvers<Int>): Int {\n\
         let t0 = Clock.mono().toMillis();\n\
         while Clock.mono().toMillis() - t0 < 5200 {\n\
         }\n\
         wr.resolve(77);\n\
         return 0;\n\
         }\n\
         fn Main(): Int {\n\
         let wr = Promise.withResolvers<Int>();\n\
         let h = Thread.spawn((): Int => settler(wr));\n\
         let r: Result<Int, String> = wr.promise.wait();\n\
         h.join();\n\
         println!(r.unwrap());\n\
         return 0;\n\
         }\n",
        "longwait",
    );
    let leaked: &'static lir::instr::Module = Box::leak(Box::new(module));
    let mut machine = runtime::machine::Machine::new(leaked);
    let r = machine.call("Main", vec![]).unwrap_or_else(|e| panic!("interpreter longwait: {e:?}"));
    match r {
        runtime::value::Value::Int(v) if v == 0 => {}
        other => panic!("interpreter longwait: {other:?}"),
    }
    assert_eq!(machine.output.concat(), "77\n");
}

#[test]
fn timeout_via_race_rejects_with_reason() {
    check_all_backends(
        "fn Main(): Int {\n\
         let wr = Promise.withResolvers<Int>();\n\
         let ps: Array<Promise<Int>> = [wr.promise, Promise.timeout<Int>(250)];\n\
         let r: Result<Int, String> = Promise.race<Int>(ps).wait();\n\
         switch r {\n\
         case .Ok(v): println!(\"unexpected\", v); pass;\n\
         case .Err(e): println!(e); pass;\n\
         }\n\
         return 0;\n\
         }\n",
        0,
        &["Promise timed out after 250ms".to_string()],
        "timeout",
    );
}

#[test]
fn timeout_nonpositive_rejects_immediately() {
    check_all_backends(
        "fn Main(): Int {\n\
         let a: Result<Int, String> = Promise.timeout<Int>(0).wait();\n\
         switch a {\n\
         case .Ok(v): println!(\"bad\"); pass;\n\
         case .Err(e): println!(e); pass;\n\
         }\n\
         let b: Result<Int, String> = Promise.timeout<Int>(-5).wait();\n\
         switch b {\n\
         case .Ok(v): println!(\"bad\"); pass;\n\
         case .Err(e): println!(e); pass;\n\
         }\n\
         return 0;\n\
         }\n",
        0,
        &[
            "Promise timeout requires a positive duration in milliseconds (got 0)".to_string(),
            "Promise timeout requires a positive duration in milliseconds (got -5)".to_string(),
        ],
        "timeout-zero",
    );
}

#[test]
fn settled_reports_state_after_each_settlement_path() {
    check_all_backends(
        "fn Main(): Int {\n\
         let wr = Promise.withResolvers<Int>();\n\
         println!(wr.promise.settled());\n\
         wr.resolve(7);\n\
         println!(wr.promise.settled());\n\
         let bad = Promise.reject<Int>(\"x\");\n\
         println!(bad.settled());\n\
         let gone = Promise.withResolvers<Int>();\n\
         gone.promise.cancel(\"stop\");\n\
         println!(gone.promise.settled());\n\
         return 0;\n\
         }\n",
        0,
        &[
            "false".to_string(),
            "true".to_string(),
            "true".to_string(),
            "true".to_string(),
        ],
        "settled",
    );
}

#[test]
fn cancel_rejects_pending_and_is_noop_after_settlement() {
    check_all_backends(
        "fn Main(): Int {\n\
         let wr = Promise.withResolvers<Int>();\n\
         wr.promise.cancel(\"stopped\");\n\
         wr.resolve(5);\n\
         let a: Result<Int, String> = wr.promise.wait();\n\
         switch a {\n\
         case .Ok(v): println!(v); pass;\n\
         case .Err(e): println!(e); pass;\n\
         }\n\
         let done = Promise.resolve(7);\n\
         done.cancel(\"late\");\n\
         println!(done.wait().unwrapOr(-1));\n\
         return 0;\n\
         }\n",
        0,
        &["stopped".to_string(), "7".to_string()],
        "cancel",
    );
}

#[test]
fn bind_future_cancel_rejects_with_reason() {
    check_all_backends(
        "fn Main(): Int {\n\
         let wr = Promise.withResolvers<Int>();\n\
         wr.promise.bindFuture(987654321);\n\
         wr.promise.cancel(\"future stopped\");\n\
         wr.resolve(5);\n\
         let r: Result<Int, String> = wr.promise.wait();\n\
         switch r {\n\
         case .Ok(v): println!(\"unexpected\", v); pass;\n\
         case .Err(e): println!(e); pass;\n\
         }\n\
         return 0;\n\
         }\n",
        0,
        &["future stopped".to_string()],
        "bindcancel",
    );
}

#[test]
fn bind_future_fulfill_clears_without_cancel() {
    check_all_backends(
        "fn Main(): Int {\n\
         let wr = Promise.withResolvers<Int>();\n\
         wr.promise.bindFuture(987654322);\n\
         wr.resolve(9);\n\
         wr.promise.cancel(\"too late\");\n\
         println!(wr.promise.wait().unwrapOr(-1));\n\
         return 0;\n\
         }\n",
        0,
        &["9".to_string()],
        "bindfulfill",
    );
}

#[test]
fn deinit_releases_bound_future_safely() {
    check_all_backends(
        "fn makeBound(): Int {\n\
         let wr = Promise.withResolvers<Int>();\n\
         wr.promise.bindFuture(987654323);\n\
         return 0;\n\
         }\n\
         fn Main(): Int {\n\
         println!(makeBound());\n\
         let wr = Promise.withResolvers<Int>();\n\
         wr.promise.bindFuture(987654324);\n\
         wr.promise.cancel(\"done\");\n\
         println!(wr.promise.wait().unwrapOr(-1));\n\
         return 0;\n\
         }\n",
        0,
        &["0".to_string(), "-1".to_string()],
        "binddeinit",
    );
}

#[test]
fn settled_promises_have_no_sync_guard_or_task_list() {
    check_all_backends(
        "fn Main(): Int {\n\
         let ok = Promise.resolve(4);\n\
         println!(ok._syncId == 0, ok._tasks == null, ok._handlers == null, ok._rejectHandlers == null);\n\
         let bad = Promise.reject<Int>(\"x\");\n\
         println!(bad._syncId == 0, bad._tasks == null);\n\
         let wr = Promise.withResolvers<Int>();\n\
         println!(wr.promise._syncId != 0, wr.promise._tasks == null);\n\
         wr.promise.then<Int>((v: Int): Int => v + 1);\n\
         println!(wr.promise._tasks != null);\n\
         wr.resolve(1);\n\
         println!(wr.promise._tasks == null, wr.promise.wait().unwrapOr(0));\n\
         return 0;\n\
         }\n",
        0,
        &[
            "true true true true".to_string(),
            "true true".to_string(),
            "true true".to_string(),
            "true".to_string(),
            "true 1".to_string(),
        ],
        "guardfields",
    );
}

#[test]
fn concurrent_settle_first_wins_and_stays_settled() {
    check_all_backends(
        "import { Clock } from \"@std/time\";\n\
         fn settler(wr: PromiseWithResolvers<Int>, value: Int, delayMs: Int): Int {\n\
         let t0 = Clock.mono().toMillis();\n\
         while Clock.mono().toMillis() - t0 < delayMs {\n\
         }\n\
         if value >= 0 {\n\
         wr.resolve(value);\n\
         } else {\n\
         wr.reject(\"rej\");\n\
         }\n\
         return 0;\n\
         }\n\
         fn Main(): Int {\n\
         let rounds = 0;\n\
         let i = 0;\n\
         while i < 24 {\n\
         let wr = Promise.withResolvers<Int>();\n\
         let ha = Thread.spawn((): Int => settler(wr, 1, i % 3));\n\
         let hb = Thread.spawn((): Int => settler(wr, -1, (i + 1) % 3));\n\
         let first: Result<Int, String> = wr.promise.wait();\n\
         switch first {\n\
         case .Ok(v):\n\
         if v == 1 {\n\
         rounds = rounds + 1;\n\
         }\n\
         pass;\n\
         case .Err(e):\n\
         if e == \"rej\" {\n\
         rounds = rounds + 1;\n\
         }\n\
         pass;\n\
         }\n\
         ha.join();\n\
         hb.join();\n\
         wr.resolve(2);\n\
         wr.reject(\"late\");\n\
         let again: Result<Int, String> = wr.promise.wait();\n\
         switch again {\n\
         case .Ok(v):\n\
         if v == 1 {\n\
         rounds = rounds + 1;\n\
         }\n\
         pass;\n\
         case .Err(e):\n\
         if e == \"rej\" {\n\
         rounds = rounds + 1;\n\
         }\n\
         pass;\n\
         }\n\
         i = i + 1;\n\
         }\n\
         println!(rounds);\n\
         return 0;\n\
         }\n",
        0,
        &["48".to_string()],
        "concurrent-settle",
    );
}

#[test]
fn attach_race_runs_handler_exactly_once() {
    check_all_backends(
        "import { Clock } from \"@std/time\";\n\
         fn settler(wr: PromiseWithResolvers<Int>, delayMs: Int): Int {\n\
         let t0 = Clock.mono().toMillis();\n\
         while Clock.mono().toMillis() - t0 < delayMs {\n\
         }\n\
         wr.resolve(5);\n\
         return 0;\n\
         }\n\
         fn Main(): Int {\n\
         let done = 0;\n\
         let i = 0;\n\
         while i < 24 {\n\
         let counts: Array<Int> = [0];\n\
         let wr = Promise.withResolvers<Int>();\n\
         let h = Thread.spawn((): Int => settler(wr, i % 3));\n\
         let child: Promise<Int> = wr.promise.then<Int>((v: Int): Int => {\n\
         counts[0] = counts[0] + 1;\n\
         return v;\n\
         });\n\
         let r: Result<Int, String> = child.wait();\n\
         h.join();\n\
         if r.unwrapOr(0) == 5 && counts[0] == 1 {\n\
         done = done + 1;\n\
         }\n\
         i = i + 1;\n\
         }\n\
         println!(done);\n\
         return 0;\n\
         }\n",
        0,
        &["24".to_string()],
        "attach-race",
    );
}

fn check_src_fails(src: &str, tag: &str) -> String {
    let dir = crate::scratch::dir(&format!("promise-{tag}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Project.config"),
        "export default {\n    project: {\n        name: \"neg\",\n        version: \"0.1.0\"\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.rnx"), src).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let out = std::process::Command::new(rnx)
        .arg("check")
        .env("NO_COLOR", "1")
        .current_dir(&dir)
        .arg("src/main.rnx")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(1), "{text}");
    text
}

#[test]
fn wait_inside_async_is_e108() {
    let text = check_src_fails(
        "async fn f(): Int {\n    let p = Promise.resolve(1);\n    return p.wait();\n}\nfn Main(): Int {\n    return 0;\n}\n",
        "wait",
    );
    assert!(text.contains("E108"), "{text}");
    assert!(text.contains("wait()"), "{text}");
}
