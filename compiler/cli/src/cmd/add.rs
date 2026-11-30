pub(super) fn run_add(
    package: String,
    path: Option<std::path::PathBuf>,
    accept_caps: Option<String>,
    accept_all_caps: bool,
) {
    match cli::add_package(
        &package,
        path.as_deref(),
        accept_caps.as_deref(),
        accept_all_caps,
    ) {
        cli::AddResult::Added(msg) => println!("{msg}"),
        cli::AddResult::Failed(e) => {
            if path.is_none()
                && e.code == diagnostics::Code::E108
                && e.message.contains("does not exist")
            {
                eprintln!("error: {}", e.message);
                eprintln!("Check the package name and scope, then run `rnx fetch` to refresh the cache.");
                eprintln!("If the package is real, check the network connection and registry configuration.");
            } else {
                eprintln!("{e}");
            }
            std::process::exit(1);
        }
        cli::AddResult::Headless(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    }
}
