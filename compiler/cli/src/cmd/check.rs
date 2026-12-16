
fn check_project_root(paths: &[std::path::PathBuf], package: Option<&str>) -> std::path::PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let anchor = match paths.first() {
        Some(path) if path.is_file() => path
            .parent()
            .map(|parent| parent.to_path_buf())
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| cwd.clone()),
        Some(path) => path.clone(),
        None => cwd.clone(),
    };
    if let Some(package) = package
        && let Some(workspace) = frontend::project::find_workspace_root_strict(&anchor)
        && let Ok((member, _)) = cli::resolve_member(&workspace, package)
    {
        return member;
    }
    if let Some(root) = frontend::project::find_project_root(&anchor) {
        return root;
    }
    if anchor.is_absolute() {
        anchor
    } else {
        cwd.join(anchor)
    }
}

pub(super) fn run_check(paths: Vec<std::path::PathBuf>, package: Option<String>, json: bool, expand_macros: bool, verbose: bool, quiet: bool) {
            if verbose {
                eprintln!("rnx: checking {} path(s)", paths.len());
            }
            let root = check_project_root(&paths, package.as_deref());
            frontend::cache::register_project_root(
                &frontend::cache::global_cache_dir(),
                &root,
                None,
                frontend::cache::unix_now_secs(),
            );
            let label = match paths.as_slice() {
                [] => "Checking the current project".to_string(),
                [one] => format!("Checking {}", one.display()),
                _ => format!(
                    "Checking {} path{}",
                    paths.len(),
                    if paths.len() == 1 { "" } else { "s" }
                ),
            };
            let outcome = super::with_status(quiet || json, &label, || {
                cli::check::run_check(&paths, package.as_deref(), json, expand_macros, quiet)
            });
            print!("{}", outcome.stdout);
            eprint!("{}", outcome.stderr);
            super::cache::auto_gc_at_completion(
                &frontend::cache::global_cache_dir(),
                std::slice::from_ref(&root),
            );
            std::process::exit(outcome.code);
}

#[cfg(test)]
mod tests {
    use super::check_project_root;

    #[test]
    fn check_project_root_finds_manifest_from_file() {
        let dir = crate::scratch::dir("check-root");
        std::fs::write(
            dir.join("Project.config"),
            "export default {\n    project: {\n        name: \"checkroot\",\n        version: \"0.1.0\"\n    }\n}\n",
        )
        .unwrap();
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let main = src.join("main.rnx");
        std::fs::write(&main, "fn Main(): Int {\n    return 0;\n}\n").unwrap();
        let expected = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        assert_eq!(check_project_root(&[main], None), expected);
        assert_eq!(check_project_root(&[src.clone()], None), expected);
    }

    #[test]
    fn check_project_root_resolves_workspace_member_package() {
        let dir = crate::scratch::dir("check-root-ws");
        std::fs::write(
            dir.join("Project.config"),
            "export default {\n    workspace: {\n        members: [\"alpha\"]\n    }\n}\n",
        )
        .unwrap();
        let member = dir.join("alpha");
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(
            member.join("Project.config"),
            "export default {\n    project: {\n        name: \"alpha\",\n        version: \"0.1.0\"\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(
            member.join("src").join("main.rnx"),
            "fn Main(): Int {\n    return 0;\n}\n",
        )
        .unwrap();
        let expected = member.canonicalize().unwrap_or(member);
        assert_eq!(
            check_project_root(&[dir.path().to_path_buf()], Some("alpha")),
            expected
        );
    }

    #[test]
    fn check_project_root_without_paths_uses_cwd_project() {
        let cwd = std::env::current_dir().unwrap();
        let expected = frontend::project::find_project_root(&cwd).unwrap_or(cwd);
        assert_eq!(check_project_root(&[], None), expected);
    }
}
