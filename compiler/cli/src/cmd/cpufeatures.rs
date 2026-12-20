pub(super) fn run_cpu_features() {
    println!("0x{:x}", runtime::native::cpu_features());
}
