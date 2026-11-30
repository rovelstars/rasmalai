#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BACKENDS: [&str; 3] = ["interpreter", "cranelift", "llvm"];

const DEPTH_FATAL_SRC: &str = r#"fn leaf(a: Int, b: Int): Int {
    return a / b;
}

fn middle(a: Int, b: Int): Int {
    return leaf(a, b);
}

fn Main(): Int {
    return middle(10, 0);
}
"#;

const DEPTH_THROW_SRC: &str = r#"fn leaf(): String throws {
    throw "fatal error";
}

fn middle(): String throws {
    return leaf();
}

fn Main(): Int {
    middle();
    return 0;
}
"#;

fn write_src(tag: &str, src: &str) -> (PathBuf, scratch::Scratch) {
    let dir = scratch::dir(tag);
    let path = dir.join("main.rnx");
    std::fs::write(&path, src).unwrap();
    (path, dir)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn run(
    path: &Path,
    backend: &str,
    mode: &str,
    rust_backtrace: Option<&str>,
    flags: &[&str],
) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rnx"));
    cmd.arg("run")
        .arg("-O")
        .arg("0")
        .arg("--backend")
        .arg(backend);
    for flag in flags {
        cmd.arg(flag);
    }
    cmd.arg(path)
        .env("NO_COLOR", "1")
        .env("RNX_BACKTRACE", mode);
    if let Some(value) = rust_backtrace {
        cmd.env("RUST_BACKTRACE", value);
    }
    cmd.output().unwrap()
}

fn assert_status(output: &Output, backend: &str) {
    assert_eq!(
        output.status.code(),
        Some(1),
        "{backend}: unexpected status: {}",
        stderr(output)
    );
}

#[test]
fn off_matches_legacy_output() {
    let (path, _dir) = write_src("bt-off", DEPTH_FATAL_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend, "off", None, &[]);
        assert_status(&out, backend);
        let err = stderr(&out);
        assert!(err.contains("fatal: division by zero"), "{backend}: {err}");
        assert!(!err.contains("stack trace"), "{backend}: {err}");
        assert!(!err.contains("[native]"), "{backend}: {err}");
    }
}

#[test]
fn auto_shows_rnx_frames_in_all_backends() {
    let (path, _dir) = write_src("bt-auto", DEPTH_FATAL_SRC);
    for backend in BACKENDS {
        let out = run(&path, backend, "auto", None, &[]);
        assert_status(&out, backend);
        let err = stderr(&out);
        assert!(err.contains("├─ stack trace (rnx, innermost first):"), "{backend}: {err}");
        assert!(err.contains("#0  "), "{backend}: {err}");
        assert!(!err.contains("[native]"), "{backend}: {err}");
        if backend == "interpreter" {
            assert!(err.contains("#0  leaf"), "{backend}: {err}");
            assert!(err.contains("#1  middle"), "{backend}: {err}");
            assert!(err.contains("#2  Main"), "{backend}: {err}");
            assert!(err.contains("└─ 3 frames shown"), "{backend}: {err}");
        } else {
            assert!(err.contains("└─ 1 frame shown"), "{backend}: {err}");
        }
    }
}

#[test]
fn full_adds_native_frames_without_naming_symbols() {
    let (path, _dir) = write_src("bt-full", DEPTH_FATAL_SRC);
    for backend in ["cranelift", "llvm"] {
        let out = run(&path, backend, "full", Some("1"), &[]);
        assert_status(&out, backend);
        let err = stderr(&out);
        assert!(err.contains("[native]"), "{backend}: no native frames: {err}");
        assert!(err.contains("├─ stack trace (rnx, innermost first):"), "{backend}: {err}");
        assert!(err.contains("#0  "), "{backend}: {err}");
    }
}

#[test]
fn uncaught_frames_match_plain_shape() {
    let (path, _dir) = write_src("bt-uncaught", DEPTH_THROW_SRC);
    let out = run(&path, "interpreter", "auto", None, &[]);
    assert_status(&out, "interpreter");
    let err = stderr(&out);
    assert!(err.contains("Uncaught exception: fatal error"), "{err}");
    assert!(err.contains("Stack trace:\n"), "{err}");
    assert!(err.contains("  at leaf (") && err.contains("main.rnx:"), "{err}");
    assert!(err.contains("  at middle ("), "{err}");
    assert!(err.contains("  at Main ("), "{err}");
}

#[test]
fn no_color_flag_keeps_plain_frame_text() {
    let (path, _dir) = write_src("bt-no-color", DEPTH_FATAL_SRC);
    let out = run(
        &path,
        "interpreter",
        "auto",
        None,
        &["--no-color", "--color=always"],
    );
    assert_status(&out, "interpreter");
    let err = stderr(&out);
    assert!(!err.contains('\x1b'), "{err}");
    assert!(err.contains("#0  leaf ") && err.contains("main.rnx:"), "{err}");
    assert!(err.contains("└─ 3 frames shown"), "{err}");
}
