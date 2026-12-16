use std::path::Path;
use std::process::{Command, Output};

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn run(args: &[&str], dir: &Path) -> Output {
    Command::new(rnx())
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

#[test]
fn json_and_toml_imports_run_from_the_cli() {
    let dir = crate::scratch::dir("data-imports-cli");
    std::fs::write(
        dir.join("settings.json"),
        "{\"name\": \"rasmalai\", \"port\": 8080, \"tags\": [\"a\", \"b\"]}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("cfg.toml"),
        "title = \"demo\"\ncount = 3\n[owner]\nname = \"toml\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.rnx"),
        "import settings from json \"./settings.json\"\n\
         import cfg from toml \"./cfg.toml\"\n\
         fn Main(): Int {\n    \
         println!(settings.get(\"name\") ?? \"?\", settings.get(\"port\") ?? 0)\n    \
         println!(cfg.get(\"title\") ?? \"?\", cfg.get(\"count\") ?? 0)\n    \
         return 0\n}\n",
    )
    .unwrap();

    let checked = run(&["check", "main.rnx"], &dir);
    assert!(
        checked.status.success(),
        "check rejected a data import: {}",
        String::from_utf8_lossy(&checked.stderr)
    );

    let out = run(&["run", "--backend", "interpreter", "main.rnx"], &dir);
    assert!(
        out.status.success(),
        "run rejected a data import: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "rasmalai 8080\ndemo 3\n"
    );
}
