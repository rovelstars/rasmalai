fn rnx() -> &'static str {
    env!("CARGO_BIN_EXE_rnx")
}

const CONFIG: &str = "export default {\n    project: { name: \"permapp\", version: \"1.0.0\" },\n    permissions: [\"fs:read:/tmp/rnx-notes.txt\", \"fs:write:/tmp/rnx-notes.txt\"]\n}\n";
const CONFIG_NO_GRANT: &str =
    "export default {\n    project: { name: \"permapp\", version: \"1.0.0\" }\n}\n";
const MAIN: &str = "import { File, OpenMode } from \"@std/fs\";\nexport fn Main(): Int {\n    let f = File.open(\"/tmp/rnx-notes.txt\", OpenMode.Read);\n    f.close();\n    return 0;\n}\n";

fn fixture(config: &str) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir("permissions-command");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Project.config"), config).unwrap();
    std::fs::write(dir.join("src").join("main.rnx"), MAIN).unwrap();
    dir
}

fn run(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let cache = crate::scratch::dir("permissions-cache");
    std::process::Command::new(rnx())
        .args(args)
        .arg(dir)
        .env("RNX_CACHE_HOME", cache.as_ref())
        .env_remove("RNX_SYSROOT")
        .output()
        .unwrap()
}

#[test]
fn permissions_reports_covered_requirement_and_exit_zero() {
    let dir = fixture(CONFIG);
    let output = run(&dir, &["permissions"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("PACKAGE permapp"), "{text}");
    assert!(text.contains("fs:read:/tmp/rnx-notes.txt"), "{text}");
    assert!(text.contains("SUMMARY packages=1 requirements=2 covered=2 missing=0"), "{text}");
}

#[test]
fn permissions_json_is_machine_readable() {
    let dir = fixture(CONFIG);
    let output = run(&dir, &["permissions", "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("permissions --json is valid JSON");
    let packages = value["packages"].as_array().expect("packages array");
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0]["name"], "permapp");
    assert_eq!(value["summary"]["packages"], 1);
    assert_eq!(value["summary"]["requirements"], 2);
    assert_eq!(value["summary"]["covered"], 2);
    assert_eq!(packages[0]["requirements"][0]["capability"], "fs:read:/tmp/rnx-notes.txt");
    assert_eq!(packages[0]["requirements"][0]["covered"], true);
}

#[test]
fn permissions_reports_missing_requirement_without_grant() {
    let dir = fixture(CONFIG_NO_GRANT);
    let output = run(&dir, &["permissions", "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let requirements = value["packages"][0]["requirements"]
        .as_array()
        .expect("requirements array");
    assert!(
        requirements
            .iter()
            .any(|r| r["capability"] == "fs:read:/tmp/rnx-notes.txt" && r["covered"] == false),
        "requirement must be reported as missing: {requirements:?}"
    );
    assert_eq!(value["summary"]["missing"], 2);
}
