#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

use cli::dev::{DevEvent, DevRunner};
use std::time::{Duration, Instant};

fn fresh_file(tag: &str, src: &str) -> (crate::scratch::Scratch, std::path::PathBuf) {
    let dir = crate::scratch::dir(&format!("devtest-{tag}"));
    let f = dir.join("main.rnx");
    std::fs::write(&f, src).unwrap();
    (dir, f)
}

fn wait_event(runner: &mut DevRunner, deadline: Duration) -> Option<DevEvent> {
    let end = Instant::now() + deadline;
    while Instant::now() < end {
        if let Some(ev) = runner.poll(Duration::from_millis(100)) {
            return Some(ev);
        }
    }
    None
}

const V1: &str = "fn getValue(): Int { return 1; }\nfn Main(): Int { return getValue(); }\n";
const V2: &str = "fn getValue(): Int { return 2; }\nfn Main(): Int { return getValue(); }\n";
const V3: &str = "fn getValue(): Int { return 3; }\nfn Main(): Int { return getValue(); }\n";

#[test]
fn test_body_swap_under_watcher() {
    let (_g, f) = fresh_file("swap", V1);
    let mut runner = DevRunner::new(&f, "Main", true, frontend::native::NativePrefer::None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(runner.call("Main", &[]).unwrap(), 1);
    std::fs::write(&f, V2).unwrap();
    match wait_event(&mut runner, Duration::from_secs(10)) {
        Some(DevEvent::Swapped { names, .. }) => assert!(names.contains(&"getValue".to_string()), "{names:?}"),
        other => panic!("expected swap, got {}", other.is_some()),
    }
    assert_eq!(runner.call("getValue", &[]).unwrap(), 2);
    assert_eq!(runner.call("Main", &[]).unwrap(), 2);
}

#[test]
fn test_diagnostic_tolerance() {
    let (_g, f) = fresh_file("diag", V2);
    let mut runner = DevRunner::new(&f, "Main", true, frontend::native::NativePrefer::None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(runner.call("Main", &[]).unwrap(), 2);
    std::fs::write(&f, "fn getValue(): Int { return ").unwrap();
    match wait_event(&mut runner, Duration::from_secs(10)) {
        Some(DevEvent::Broken { count }) => assert!(count >= 1),
        _ => panic!("expected broken"),
    }
    assert_eq!(runner.call("getValue", &[]).unwrap(), 2);
    assert_eq!(runner.call("Main", &[]).unwrap(), 2);
    std::fs::write(&f, V3).unwrap();
    match wait_event(&mut runner, Duration::from_secs(10)) {
        Some(DevEvent::Swapped { .. }) => {}
        _ => panic!("expected recovery swap"),
    }
    assert_eq!(runner.call("Main", &[]).unwrap(), 3);
}

const DEV_COUNTING: &str = r##"import {
    fn malloc(n: Int): Int,
    fn free(p: Int): Void
} from native "c";
import { AtomicInt } from "@std/sync";

#[GlobalAllocator]
class Counting {
    static fn bump(mode: Int): Int {
        static let armed: Int = 0;
        static let cell: AtomicInt? = null;
        if (mode == 9001) {
            armed = 1;
            if (cell == null) {
                cell = AtomicInt.byId(910010001);
            }
            return 0;
        }
        if (armed == 0 || cell == null) {
            return -1;
        }
        if (mode == 9002) {
            return cell.get();
        }
        return cell.fetchAdd(mode);
    }

    static fn arm(): Void {
        Counting.bump(9001);
    }

    static fn allocCount(): Int {
        let packed = Counting.bump(9002);
        if (packed < 0) {
            return 0;
        }
        return packed % 4294967296;
    }

    static fn freeCount(): Int {
        let packed = Counting.bump(9002);
        if (packed < 0) {
            return 0;
        }
        return packed / 4294967296;
    }

    static fn rawAlloc(size: Int, align: Int): Int {
        let want = align;
        if (want < 8) {
            want = 8;
        }
        let p: Int = 0;
        unsafe {
            p = malloc(size + want + 16);
        }
        if (p == 0) {
            return 0;
        }
        let aligned = (p + want + 15) / want * want;
        unsafe {
            let slot = Pointer.fromAddress<Int>(aligned - 8);
            slot.write(p);
        }
        return aligned;
    }

    static fn alloc(size: Int, align: Int): Int {
        let p = Counting.rawAlloc(size, align);
        if (p != 0) {
            Counting.bump(1);
        }
        return p;
    }

    static fn free(ptr: Int, size: Int, align: Int): Void {
        Counting.bump(4294967296);
        unsafe {
            let slot = Pointer.fromAddress<Int>(ptr - 8);
            free(slot.read());
        }
    }
}

class Box {
    let v: Int;
    init(v: Int) {
        this.v = v;
    }
}

fn work(): Int {
    let s = "allocator work string";
    let b = new Box(41);
    return s.length() + b.v;
}

fn Main(): Int {
    Counting.arm();
    let a0 = Counting.allocCount();
    let f0 = Counting.freeCount();
    let n = work();
    let a1 = Counting.allocCount();
    let f1 = Counting.freeCount();
    if (n != 62) {
        return 11;
    }
    if (a1 - a0 <= 0) {
        return 12;
    }
    if (f1 - f0 <= 0) {
        return 13;
    }
    return 0;
}
"##;

#[test]
fn test_dev_path_installs_global_allocator() {
    runtime::native::reset_allocator();
    let (_g, f) = fresh_file("alloc", DEV_COUNTING);
    let mut runner = DevRunner::new(&f, "Main", true, frontend::native::NativePrefer::None).unwrap_or_else(|e| panic!("{e:?}"));
    let result = runner.call("Main", &[]);
    runtime::native::reset_allocator();
    assert_eq!(result.unwrap(), 0);
}

#[test]
fn test_structural_change_restarts() {
    let (_g, f) = fresh_file("struct", V1);
    let mut runner = DevRunner::new(&f, "Main", true, frontend::native::NativePrefer::None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(runner.call("Main", &[]).unwrap(), 1);
    std::fs::write(&f, "fn getValue(x: Int): Int { return x; }\nfn Main(): Int { return getValue(7); }\n").unwrap();
    match wait_event(&mut runner, Duration::from_secs(10)) {
        Some(DevEvent::Restarted { reason }) => assert!(reason.contains("getValue"), "{reason}"),
        _ => panic!("expected restart"),
    }
    assert_eq!(runner.call("Main", &[]).unwrap(), 7);
}

#[test]
fn test_delta_classify_unit() {
    let old = module_of_src(V1);
    let same = module_of_src("fn getValue(): Int { return 1; }\nfn Main(): Int { return getValue(); }\n");
    match cli::delta::classify(&old, &same, None, None) {
        cli::delta::Delta::Pure { swapped } => assert!(swapped.is_empty(), "{swapped:?}"),
        _ => panic!("identical modules must be pure+empty"),
    }
    let new = module_of_src(V2);
    match cli::delta::classify(&old, &new, None, None) {
        cli::delta::Delta::Pure { swapped } => assert_eq!(swapped, vec!["getValue".to_string()]),
        _ => panic!("body change must be pure"),
    }
    let sig = module_of_src("fn getValue(x: Int): Int { return x; }\nfn Main(): Int { return getValue(1); }\n");
    match cli::delta::classify(&old, &sig, None, None) {
        cli::delta::Delta::Structural { .. } => {}
        _ => panic!("arity change must be structural"),
    }
    let cls = module_of_src("fn getValue(): Int { return 1; }\nfn Main(): Int { return getValue(); }\nclass P { let x: Int; }\n");
    match cli::delta::classify(&old, &cls, None, None) {
        cli::delta::Delta::Structural { .. } => {}
        _ => panic!("added class must be structural"),
    }
}

fn module_of_src(src: &str) -> frontend::ast::Module {
    let dir = crate::scratch::dir("devunit");
    std::fs::write(dir.join("main.rnx"), src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&dir.join("main.rnx")).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    frontend::harness::strip_tests(&mut m);
    frontend::harness::strip_benches(&mut m);
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    m
}
