use crate::scratch;
use std::path::PathBuf;
use std::process::Command;

const CRATE_SRC: &str = r#"
/// Adds two numbers.
pub fn add_numbers(a: i32, b: i32) -> i32 { a + b }

/// Greets a name.
pub fn greet(name: String) -> String { format!("hello {name}") }

/// Divides two numbers.
pub fn divide(a: i32, b: i32) -> Result<i32, String> {
    if b == 0 { return Err("division by zero".to_string()) }
    Ok(a / b)
}

/// An opaque token.
pub struct Token { secret: i32 }

impl Token {
    /// Reads secret.
    pub fn secret(&self) -> i32 { self.secret }
}

/// Builds token.
pub fn make_token(secret: i32) -> Token { Token { secret } }
"#;

const ADD_MAIN: &str = "import { addNumbers } from \"probe\"\nfn Main(): Int { println!(addNumbers(20, 22)); return 0 }\n";
const RICH_MAIN: &str = "import { addNumbers, greet, divide } from \"probe\"\nfn Main(): Int { if addNumbers(20, 22) != 42 { return 1 }; if greet(\"rnx\") != \"hello rnx\" { return 2 }; if divide(10, 2).unwrap() != 5 { return 3 }; println!(\"rich ok\"); return 0 }\n";
const DIVIDE_MAIN: &str = "import { divide } from \"probe\"\nfn Main(): Int { if divide(10, 2).unwrap() != 5 { return 3 }; println!(\"divide ok\"); return 0 }\n";
const TOKEN_MAIN: &str = "import { makeToken } from \"probe\"\nfn Main(): Int { let token = makeToken(7); if token.secret() != 7 { return 7 }; println!(\"token ok\"); return 0 }\n";

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

struct App {
    _guard: scratch::Scratch,
    dir: PathBuf,
    cache_home: PathBuf,
}

fn make_app() -> App {
    let base = scratch::dir("rust-dep-stale-imports");
    let app = base.join("app");
    let crate_dir = app.join("crate");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"probe_dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[profile.release]\npanic = \"abort\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(crate_dir.join("src/lib.rs"), CRATE_SRC).unwrap();
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"stale-app\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"c-ffi:rnx_rust_bridge\", \"raw-pointers\"],\n    dependencies: { probe: { rust: { path: \"crate\" }, package: \"probe_dep\" } }\n}\n",
    )
    .unwrap();
    let cache_home = base.join("cache-home");
    App {
        _guard: base,
        dir: app,
        cache_home,
    }
}

impl App {
    fn rnx(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_rnx"))
            .args(args)
            .current_dir(&self.dir)
            .env("RNX_VENDOR_DIR", vendor())
            .env("RNX_CACHE_HOME", &self.cache_home)
            .env("RNX_RUST_LTO", "0")
            .env("NO_COLOR", "1")
            .output()
            .unwrap()
    }

    fn write_main(&self, source: &str) {
        std::fs::write(self.dir.join("src/main.rnx"), source).unwrap();
    }

    fn build_and_run(&self, label: &str, expect_stdout: &str) {
        let build = self.rnx(&["build"]);
        assert!(
            build.status.success(),
            "{label} build failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let exe = self.dir.join(".rnx-cache/build/release/stale-app");
        let run = Command::new(&exe)
            .current_dir(&self.dir)
            .env("RNX_VENDOR_DIR", vendor())
            .env("RNX_CACHE_HOME", &self.cache_home)
            .output()
            .unwrap();
        assert_eq!(
            run.status.code(),
            Some(0),
            "{label} run failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            expect_stdout,
            "{label} run output"
        );
    }
}

#[cfg(unix)]
#[test]
fn stale_import_changes_build_without_relocking() {
    let app = make_app();
    app.write_main(ADD_MAIN);
    let lock = app.rnx(&["lock"]);
    assert!(
        lock.status.success(),
        "lock failed: {}",
        String::from_utf8_lossy(&lock.stderr)
    );
    let deplock = std::fs::read(app.dir.join("Project.deplock")).unwrap();

    app.build_and_run("add-only", "42");

    app.write_main(RICH_MAIN);
    app.build_and_run("rich stale", "rich ok");

    app.write_main(DIVIDE_MAIN);
    app.build_and_run("divide-only stale", "divide ok");

    app.write_main(TOKEN_MAIN);
    app.build_and_run("token-only stale", "token ok");

    app.write_main(ADD_MAIN);
    app.build_and_run("add-only again stale", "42");

    assert_eq!(
        std::fs::read(app.dir.join("Project.deplock")).unwrap(),
        deplock,
        "stale builds must not rewrite Project.deplock"
    );
}
