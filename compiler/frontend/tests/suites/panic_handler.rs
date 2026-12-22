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

const GOOD: &str = "#[PanicHandler]\nfn onPanic(msg: String): Void {}\nfn Main(): Int { return 0; }\n";

#[test]
fn panic_handler_valid_function_passes() {
    let e = errs(GOOD);
    assert!(e.is_empty(), "{e:?}");
}

#[test]
fn panic_handler_duplicate_rejected() {
    let src = format!("{GOOD}{GOOD}");
    assert!(has_msg(&src, "only one `#[PanicHandler]` function is allowed"), "{:?}", errs(&src));
}

#[test]
fn panic_handler_wrong_parameter_rejected() {
    let src = "#[PanicHandler]\nfn onPanic(code: Int): Void {}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "must declare `fn onPanic(msg: String): Void`"), "{:?}", errs(src));
}

#[test]
fn panic_handler_missing_parameter_rejected() {
    let src = "#[PanicHandler]\nfn onPanic(): Void {}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "must declare `fn onPanic(msg: String): Void`"), "{:?}", errs(src));
}

#[test]
fn panic_handler_wrong_return_rejected() {
    let src = "#[PanicHandler]\nfn onPanic(msg: String): Int { return 0; }\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "must declare `fn onPanic(msg: String): Void`"), "{:?}", errs(src));
}

#[test]
fn panic_handler_throws_rejected() {
    let src = "#[PanicHandler]\nfn onPanic(msg: String): Void throws {}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "must declare `fn onPanic(msg: String): Void`"), "{:?}", errs(src));
}

#[test]
fn panic_handler_on_class_rejected() {
    let src = "#[PanicHandler]\nclass Handler {}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "`#[PanicHandler]` is only allowed on functions"), "{:?}", errs(src));
}

#[test]
fn panic_handler_on_method_rejected() {
    let src = "class Handler {\n    #[PanicHandler]\n    static fn onPanic(msg: String): Void {}\n}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "`#[PanicHandler]` is only allowed on functions"), "{:?}", errs(src));
}

#[test]
fn panic_handler_with_argument_rejected() {
    let src = "#[PanicHandler(1)]\nfn onPanic(msg: String): Void {}\nfn Main(): Int { return 0; }\n";
    assert!(has_msg(src, "`#[PanicHandler]` takes no arguments"), "{:?}", errs(src));
}
