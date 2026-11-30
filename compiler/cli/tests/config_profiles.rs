#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn run(args: &[&str], dir: &std::path::Path) -> (i32, String, String) {
    let out = std::process::Command::new(rnx())
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn project(tag: &str, profiles: &str) -> crate::scratch::Scratch {
    let root = crate::scratch::dir(&format!("config-profiles-{tag}"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Project.config"),
        format!(
            "export default {{\n    project: {{ name: \"profiles\", version: \"0.1.0\" }},\n    entries: {{ main: \"src/main.rnx\" }},\n    profiles: {profiles}\n}}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.rnx"),
        "fn Main(): Int {\n    return 0\n}\n",
    )
    .unwrap();
    root
}

#[test]
fn unknown_profile_name_is_e108() {
    let dir = project("bad-name", "{ prod: { lto: \"thin\" } }");
    let (code, _, stderr) = run(&["check"], &dir);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("E108"), "{stderr}");
    assert!(stderr.contains("unknown profile 'prod'"), "{stderr}");
    assert!(stderr.contains("expected one of default, dev"), "{stderr}");
}

#[test]
fn unknown_profile_key_is_e108() {
    let dir = project("bad-key", "{ dev: { ltoz: \"thin\" } }");
    let (code, _, stderr) = run(&["check"], &dir);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("E108"), "{stderr}");
    assert!(stderr.contains("profiles.dev: unknown key 'ltoz'"), "{stderr}");
    assert!(stderr.contains("expected one of lto, opt_level"), "{stderr}");
}

#[test]
fn invalid_backtrace_flag_is_rejected() {
    let dir = project("bad-backtrace", "{}");
    let (code, _, stderr) = run(&["check", "--backtrace", "sometimes"], &dir);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("expected off, auto, on, or full"), "{stderr}");
}

#[test]
fn valid_profiles_pass_check() {
    let dir = project(
        "valid",
        "{\n        default: { lto: \"thin\", diagnostics: { backtrace: \"auto\" } },\n        dev: { lto: \"off\", opt_level: 0 },\n        release: { lto: \"fat\" }\n    }",
    );
    let (code, _, stderr) = run(&["check"], &dir);
    assert_eq!(code, 0, "{stderr}");
}

fn run_with_env(
    args: &[&str],
    dir: &std::path::Path,
    env: &[(&str, &str)],
) -> (i32, String, String) {
    let mut command = std::process::Command::new(rnx());
    command.args(args).current_dir(dir);
    for (key, value) in env {
        command.env(key, value);
    }
    let out = command.output().unwrap();
    (
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn resolved_profile_changes_build_fingerprint() {
    let dir = project("fingerprint", "{ default: { lto: \"off\" } }");
    let (code, _, stderr) = run(&["build", "--debug", "-v"], &dir);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("profile=debug"), "{stderr}");
    let stamp = dir.join(".rnx-cache/build/debug/profiles.fingerprint");
    let first = std::fs::read_to_string(&stamp).unwrap();

    std::fs::write(
        dir.join("Project.config"),
        "export default {\n    project: { name: \"profiles\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    profiles: { default: { lto: \"fat\" } }\n}\n",
    )
    .unwrap();
    let (code, _, stderr) = run(&["build", "--debug"], &dir);
    assert_eq!(code, 0, "{stderr}");
    let second = std::fs::read_to_string(&stamp).unwrap();
    assert_ne!(first, second);
}

#[test]
fn flag_and_env_win_over_profile_settings() {
    let dir = project("precedence", "{ default: { lto: \"thin\", opt_level: 1 } }");
    let (code, _, stderr) = run(&["build", "--debug", "-O", "0", "-v"], &dir);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("opt=0"), "{stderr}");
    let (code, _, stderr) =
        run_with_env(&["build", "--debug", "-v"], &dir, &[("RNX_RUST_LTO", "0")]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("lto=Off"), "{stderr}");
}
