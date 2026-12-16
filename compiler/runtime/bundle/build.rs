fn main() {
    println!("cargo::rustc-check-cfg=cfg(rnx_panic_backtrace)");
    if std::env::var_os("CARGO_FEATURE_PANIC_BACKTRACE").is_some() {
        println!("cargo:rustc-cfg=rnx_panic_backtrace");
    }
}
