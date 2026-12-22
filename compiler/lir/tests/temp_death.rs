use lir::instr::{Instr, Local};

#[path = "../src/test_support.rs"]
mod support;

fn compile(src: &str) -> lir::instr::Module {
    let m = support::resolve_for_lowering(src);
    let out = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    let v = lir::verify::verify(&out);
    assert!(v.is_empty(), "{v:?}");
    out
}

fn optimize(mut m: lir::instr::Module) -> lir::instr::Module {
    lir::opt::optimize_lir(&mut m, 1, "Main");
    let v = lir::verify::verify(&m);
    assert!(v.is_empty(), "{v:?}");
    m
}

fn main_func(m: &lir::instr::Module) -> &lir::instr::Function {
    m.functions.iter().find(|f| &*f.name == "Main").expect("Main")
}

fn releases(func: &lir::instr::Function) -> Vec<Local> {
    func.blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|i| match i {
            Instr::Release { obj, .. } => Some(*obj),
            _ => None,
        })
        .collect()
}

fn objnew_of(func: &lir::instr::Function, class: &str) -> Vec<Local> {
    func.blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|i| match i {
            Instr::ObjNew { dst, .. } => Some(*dst),
            _ => None,
        })
        .filter(|d| {
            matches!(
                func.locals.get(*d as usize),
                Some(lir::instr::LirType::Obj(n)) if n.contains(class)
            )
        })
        .collect()
}

fn getfield_dsts(func: &lir::instr::Function) -> Vec<Local> {
    func.blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter_map(|i| match i {
            Instr::GetField { dst, .. } | Instr::GetFieldByName { dst, .. } => Some(*dst),
            _ => None,
        })
        .collect()
}

fn defines(ins: &Instr, local: Local) -> bool {
    match ins {
        Instr::Call(call) => { let dsts = &call.dsts; let err = &call.err; dsts.contains(&local) || *err == Some(local) },
        Instr::Copy { dst, .. }
        | Instr::Cast { dst, .. }
        | Instr::GetField { dst, .. }
        | Instr::GetFieldByName { dst, .. }
        | Instr::ObjNew { dst, .. } => *dst == local,
        _ => false,
    }
}

fn def_count(func: &lir::instr::Function, local: Local) -> usize {
    func.blocks
        .iter()
        .flat_map(|b| b.instrs.iter())
        .filter(|ins| defines(ins, local))
        .count()
}

const NESTED: &str = r#"class D {
    let x: Int = 1
}
class F {
    let d: D
    init(d: D) { this.d = d }
}
fn Main(): Int {
    let i = 0
    while i < 3 {
        new F(new D())
        i += 1
    }
    return 0
}
"#;

#[test]
fn nested_inner_temp_gets_a_release() {
    let m = optimize(compile(NESTED));
    let main = main_func(&m);
    let inner = objnew_of(main, "D");
    assert!(!inner.is_empty(), "inner ObjNew lost");
    let rel = releases(main);
    for d in inner {
        assert!(rel.contains(&d), "inner temp {d} never released");
    }
}

const RETURNED: &str = r#"class Outer {
    let a: Int = 1
    deinit { println!("outer-drop") }
}
fn makeOuter(): Outer {
    println!("making")
    return new Outer()
}
fn Main(): Int {
    let o = makeOuter()
    let r = o.a
    println!("out")
    return r
}
"#;

#[test]
fn returned_temp_has_no_early_release() {
    let m = optimize(compile(RETURNED));
    let made = m
        .functions
        .iter()
        .find(|f| &*f.name == "makeOuter")
        .expect("makeOuter missing");
    let rel = releases(made);
    let obj = objnew_of(made, "Outer");
    assert!(!obj.is_empty(), "Outer ObjNew lost");
    for o in obj {
        assert!(
            !rel.contains(&o),
            "returned temp {o} released before return"
        );
    }
}

const PINNED: &str = r#"class Buf {
    let handle: Int = 7
    fn address(): Int {
        println!("addr")
        return this.handle
    }
    deinit { println!("buf-drop") }
}
fn sink(k: Int): Int { return k }
fn Main(): Int {
    let b = new Buf()
    let k = b.address()
    return sink(k)
}
"#;

#[test]
fn int_derived_buffer_temp_is_pinned() {
    let m = optimize(compile(PINNED));
    let main = main_func(&m);
    let bufs = objnew_of(main, "Buf");
    assert!(!bufs.is_empty(), "Buf ObjNew lost");
    // The buffer is only read to derive an Int, and function-scope
    // temporaries have no scope release, so any Release here would be the
    // death pass freeing a buffer whose derived address may still be live
    // (the real ByteBuffer.address case). Nothing in Main may be released.
    assert!(
        releases(main).is_empty(),
        "death pass released despite a live derived address: {:?}",
        releases(main)
    );
}

const RECEIVER: &str = r#"class Leaf {
    let n: Int = 0
    fn value(): Int { return this.n }
}
class Holder {
    let leaf: Leaf
    init() {
        let l = new Leaf()
        this.leaf = l
    }
}
fn Main(): Int {
    let h = new Holder()
    if h.leaf.value() == 0 {
        return 1
    }
    return 0
}
"#;

fn call_result_slot_site(m: &lir::instr::Module, caller: &str, callee: &str) -> Option<bool> {
    let callee_id = m.functions.iter().position(|f| &*f.name == callee)?;
    let func = m.functions.iter().find(|f| &*f.name == caller)?;
    let mut temp = None;
    for block in &func.blocks {
        for ins in &block.instrs {
            if let Instr::Call(call) = ins {
                if matches!(&call.target, lir::instr::CallTarget::Fn(id) if *id == callee_id) {
                    temp = call.dsts.first().copied();
                }
            }
        }
    }
    let temp = temp?;
    let mut site = None;
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, ins) in block.instrs.iter().enumerate() {
            if let Instr::Copy { dst, src, .. } = ins {
                if *src == temp {
                    site = Some((bi, ii, *dst));
                }
            }
        }
    }
    let (bi, ii, dst) = site?;
    let stack = vec![false; func.locals.len()];
    let (sites, ..) = lir::temp_sweep::release_old_sites(m, func, &stack, usize::MAX);
    sites.get(&(bi, ii, dst)).copied()
}

#[test]
fn parser_fresh_builtins_are_fresh() {
    for name in [
        "__rnx_bytes_to_array",
        "__rnx_string_slice",
        "__rnx_string_trim",
        "__rnx_string_split",
        "__rnx_string_from_char_code",
        "__rnx_array_slice",
        "__rnx_map_keys",
        "__rnx_map_values",
        "__rnx_gmap_keys",
        "__rnx_gmap_values",
    ] {
        assert!(lir::temp_sweep::fresh_builtin(name), "{name} must be fresh");
    }
}

const POP_SCALAR: &str = r#"fn Main(): Int {
    let xs: Array<Int> = [131941395333120]
    let v = xs.pop()
    println!(v)
    if v == 131941395333120 { return 0 }
    return 1
}
"#;

#[test]
fn pop_scalar_temp_is_not_released() {
    let m = optimize(compile(POP_SCALAR));
    let main = main_func(&m);
    let mut pop_dst = None;
    for block in &main.blocks {
        for ins in &block.instrs {
            if let Instr::Call(call) = ins {
                if matches!(&call.target, lir::instr::CallTarget::Builtin(n) if &**n == "__rnx_array_pop") {
                    pop_dst = call.dsts.first().copied();
                }
            }
        }
    }
    let pop_dst = pop_dst.expect("pop call lost");
    let rel = releases(main);
    let stack = vec![false; main.locals.len()];
    let (sites, _retains, _fresh, _any_str, ret_safe, _ever) =
        lir::temp_sweep::release_old_sites(&m, main, &stack, usize::MAX);
    let in_ret_safe = ret_safe.values().any(|s| s.contains(&pop_dst));
    let site_safe = sites
        .iter()
        .filter(|((_, _, l), _)| *l == pop_dst)
        .any(|(_, v)| *v);
    let has_release_box = main.blocks.iter().flat_map(|b| b.instrs.iter()).any(|ins| {
        matches!(ins, Instr::Call(call)
            if matches!(&call.target, lir::instr::CallTarget::Builtin(n) if &**n == "__rnx_any_release_box")
                && call.args.contains(&pop_dst))
    });
    assert!(
        !rel.contains(&pop_dst) && !in_ret_safe && !site_safe && has_release_box,
        "scalar pop temp {pop_dst} (ty {:?}) must be consumed by release_box, not released; releases={rel:?} ret_safe={in_ret_safe} site_safe={site_safe} release_box={has_release_box} locals={:?}",
        main.locals.get(pop_dst as usize),
        main.locals
    );
}

fn pop_dst_of(src: &str) -> (lir::instr::Module, Local) {
    let m = optimize(compile(src));
    let main = main_func(&m);
    let mut pop_dst = None;
    for block in &main.blocks {
        for ins in &block.instrs {
            if let Instr::Call(call) = ins {
                if matches!(&call.target, lir::instr::CallTarget::Builtin(n) if &**n == "__rnx_array_pop") {
                    pop_dst = call.dsts.first().copied();
                }
            }
        }
    }
    (m, pop_dst.expect("pop call lost"))
}

fn has_release_box_on(m: &lir::instr::Module, local: Local) -> bool {
    let main = main_func(m);
    main.blocks.iter().flat_map(|b| b.instrs.iter()).any(|ins| {
        matches!(ins, Instr::Call(call)
            if matches!(&call.target, lir::instr::CallTarget::Builtin(n) if &**n == "__rnx_any_release_box")
                && call.args.contains(&local))
    })
}

#[test]
fn pop_managed_temp_keeps_release_semantics() {
    let class_src = r#"class P { let x: Int init(x: Int) { this.x = x } }
fn Main(): Int { let ps: Array<P> = [new P(41)] let p = ps.pop() return p.x }
"#;
    let (m, dst) = pop_dst_of(class_src);
    assert!(
        !has_release_box_on(&m, dst),
        "managed pop temp must not be consumed by release_box"
    );
    let str_src = r#"fn Main(): Int { let ss: Array<String> = ["x"] let s = ss.pop() println!(s) return 0 }
"#;
    let (m, dst) = pop_dst_of(str_src);
    assert!(
        !has_release_box_on(&m, dst),
        "string pop temp owns a string reference and must not be consumed by release_box"
    );
}

const TRIM_OWS: &str = r#"fn trimOws(s: String): String {
    let start = 0;
    let end = s.length();
    while start < end {
        let c = s.charCodeAt(start);
        if c != 32 && c != 9 { break; }
        start = start + 1;
    }
    while end > start {
        let c = s.charCodeAt(end - 1);
        if c != 32 && c != 9 { break; }
        end = end - 1;
    }
    if start == 0 && end == s.length() { return s; }
    return s.slice(start, end);
}
"#;

#[test]
fn loop_value_copied_on_one_branch_still_releases_old() {
    let src = format!(
        r#"{TRIM_OWS}fn run(lines: Array<String>): Int {{
    let hostVal = "";
    let total = 0;
    let idx = 0;
    while idx < lines.length() {{
        let line = lines[idx];
        idx = idx + 1;
        let colon = line.indexOf(":");
        let value = trimOws(line.slice(colon + 1, line.length()));
        total = total + value.length();
        if line == "host: x" {{
            hostVal = value;
        }}
    }}
    return total + hostVal.length();
}}
fn Main(): Int {{
    return run(["a: 1", "host: x"]);
}}
"#
    );
    let m = optimize(compile(&src));
    assert_eq!(
        call_result_slot_site(&m, "run", "trimOws"),
        Some(true),
        "loop-carried value slot must release its previous value on overwrite"
    );
}

#[test]
fn continue_edge_loop_local_still_releases_old() {
    let src = r#"fn stripCr(line: String): String {
    if line.length() > 0 && line.charCodeAt(line.length() - 1) == 13 {
        return line.slice(0, line.length() - 1);
    }
    return line;
}
fn run(s: String, n: Int): Int {
    let total = 0;
    let i = 0;
    while i < n {
        let line = stripCr(s);
        i = i + 1;
        if line == "" { continue; }
        total = total + line.length();
    }
    return total;
}
fn Main(): Int {
    return run("\u{D}", 3);
}
"#;
    let m = optimize(compile(src));
    assert_eq!(
        call_result_slot_site(&m, "run", "stripCr"),
        Some(true),
        "loop local skipped by continue must release its previous value on overwrite"
    );
}

#[test]
fn switch_scrutinee_is_not_released_before_the_switch() {
    let src = r#"enum Token {
    Eof,
    Number(Int),
    Operator(String, Int)
}
fn Main(): Int {
    let t = Token.Eof;
    let a = switch (t) {
    case .Eof: 0,
    default: -1,
    };
    return a;
}
"#;
    let m = optimize(compile(src));
    let main = main_func(&m);
    let mut saw_switch = false;
    for block in &main.blocks {
        if let lir::instr::Terminator::Switch { scrut, .. } = &block.term {
            saw_switch = true;
            for ins in &block.instrs {
                if let Instr::Release { obj, .. } = ins {
                    assert_ne!(obj, scrut, "scrutinee released before the switch reads it");
                }
            }
        }
    }
    assert!(saw_switch, "switch lost in optimization");
}

#[test]
fn field_load_temps_are_never_released() {
    let m = optimize(compile(RECEIVER));
    let main = main_func(&m);
    let rel = releases(main);
    let loads = getfield_dsts(main);
    assert!(!loads.is_empty(), "no field loads found");
    for g in loads {
        if def_count(main, g) != 1 {
            continue;
        }
        assert!(
            !rel.contains(&g),
            "field load temp {g} released by the death pass"
        );
    }
}
