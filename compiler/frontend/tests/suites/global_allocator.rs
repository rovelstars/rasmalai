use frontend::check::check_source;

fn errs(src: &str) -> Vec<diagnostics::Diagnostic> {
    match check_source(src) {
        Ok(_) => Vec::new(),
        Err(e) => e,
    }
}

fn has_msg(src: &str, needle: &str) -> bool {
    errs(src).iter().any(|d| d.message.contains(needle))
}

const GOOD: &str = "#[GlobalAllocator]\nclass Counting {\n    static fn alloc(size: Int, align: Int): Int { return 0; }\n    static fn free(ptr: Int, size: Int, align: Int): Void {}\n}\nfn Main(): Int { return 0; }\n";

#[test]
fn global_allocator_valid_class_passes() {
    let e = errs(GOOD);
    assert!(e.is_empty(), "{e:?}");
}

#[test]
fn global_allocator_duplicate_rejected() {
    let src = format!("{GOOD}{GOOD}");
    assert!(has_msg(&src, "only one `#[GlobalAllocator]` class is allowed"), "{:?}", errs(&src));
}

#[test]
fn global_allocator_missing_free_rejected() {
    let src = "#[GlobalAllocator]\nclass Counting {\n    static fn alloc(size: Int, align: Int): Int { return 0; }\n}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "must declare `static fn free(ptr: Int, size: Int, align: Int): Void`"), "{:?}", errs(src));
}

#[test]
fn global_allocator_instance_method_rejected() {
    let src = "#[GlobalAllocator]\nclass Counting {\n    fn alloc(size: Int, align: Int): Int { return 0; }\n    static fn free(ptr: Int, size: Int, align: Int): Void {}\n}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "method `alloc` must be static"), "{:?}", errs(src));
}

#[test]
fn global_allocator_wrong_signature_rejected() {
    let src = "#[GlobalAllocator]\nclass Counting {\n    static fn alloc(size: Int): Int { return 0; }\n    static fn free(ptr: Int, size: Int, align: Int): Void {}\n}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "must declare `static fn alloc(size: Int, align: Int): Int`"), "{:?}", errs(src));
}

#[test]
fn global_allocator_on_function_rejected() {
    let src = "#[GlobalAllocator]\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "`#[GlobalAllocator]` is only allowed on classes"), "{:?}", errs(src));
}

#[test]
fn global_allocator_with_argument_rejected() {
    let src = "#[GlobalAllocator(1)]\nclass Counting {\n    static fn alloc(size: Int, align: Int): Int { return 0; }\n    static fn free(ptr: Int, size: Int, align: Int): Void {}\n}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "`#[GlobalAllocator]` takes no arguments"), "{:?}", errs(src));
}
