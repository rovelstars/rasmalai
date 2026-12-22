fn build_with_trampoline(
    tag: &str,
    source: &str,
    debug: bool,
) -> (std::path::PathBuf, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("trampoline-{tag}"));
    let src = dir.join("main.rnx");
    std::fs::write(&src, source).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let mut command = std::process::Command::new(rnx);
    command.arg("build").arg("--trampoline-archive");
    if debug {
        command.arg("--debug");
    }
    let build = command.arg(&src).output().unwrap();
    assert!(
        build.status.success(),
        "build failed: {} {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = String::from_utf8_lossy(&build.stdout)
        .lines()
        .rev()
        .find_map(|l| {
            l.strip_prefix("artifact: ")
                .map(|s| s.trim().trim_end_matches(" (fresh)").to_string())
        })
        .expect("build prints artifact path");
    (std::path::PathBuf::from(bin), dir)
}

fn nm_defined(bin: &std::path::Path) -> String {
    let out = std::process::Command::new("nm")
        .arg("--defined-only")
        .arg(bin)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "nm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn defined_once(nm: &str, symbol: &str) -> usize {
    nm.lines()
        .filter(|line| {
            let mut parts = line.split_whitespace();
            let _addr = parts.next();
            let kind = parts.next();
            kind == Some("T") && parts.next() == Some(symbol)
        })
        .count()
}

#[test]
fn trampoline_archive_hello_runs_and_defines_covered_once() {
    let source = "import {\n    fn rnx_io_is_tty(fd: Int): Bool,\n    fn rnx_io_winsize(): Int,\n    fn rnx_io_read_line(): Int,\n    fn rnx_io_set_raw(fd: Int, enabled: Int): Int,\n    fn rnx_net_listener_bind_reuseport(host: Int, host_len: Int, port: Int): Int\n} from native \"c\";\n\nfn Main(): Int {\n    let neg: Bool = unsafe { rnx_io_is_tty(-1) };\n    let buf: Int = unsafe { rnx_io_winsize() };\n    let line: Int = unsafe { rnx_io_read_line() };\n    let raw: Int = unsafe { rnx_io_set_raw(-1, 1) };\n    let rp: Int = unsafe { rnx_net_listener_bind_reuseport(0, 0, 99999) };\n    if !neg && buf != 0 && line != 0 && raw == 1 && rp == -1 {\n        println!(\"hello trampoline\");\n        return 42;\n    }\n    return 1;\n}\n";
    let (bin, _dir) = build_with_trampoline("hello", source, true);
    let run = std::process::Command::new(&bin)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(run.status.code().unwrap(), 42);
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "hello trampoline\n");

    let nm = nm_defined(&bin);
    for symbol in [
        "rnx_io_is_tty",
        "rnx_io_winsize",
        "rnx_io_read_line",
        "rnx_io_set_raw",
        "rnx_net_listener_bind_reuseport",
    ] {
        assert_eq!(defined_once(&nm, symbol), 1, "{symbol} defined once");
    }
    for symbol in ["kill", "longjmp", "_longjmp"] {
        assert_eq!(defined_once(&nm, symbol), 0, "{symbol} stays excluded");
    }
}

#[test]
fn trampoline_archive_is_tty_and_winsize_raw_conventions() {
    let source = "import {\n    fn rnx_io_is_tty(fd: Int): Bool,\n    fn rnx_io_winsize(): Int\n} from native \"c\";\n\nfn Main(): Int {\n    let neg: Bool = unsafe { rnx_io_is_tty(-1) };\n    let huge: Bool = unsafe { rnx_io_is_tty(4294967297) };\n    let buf: Int = unsafe { rnx_io_winsize() };\n    let cols: Int = unsafe {\n        let p = Pointer.fromAddress<Byte>(buf);\n        let lo: Int = p.read() + 0;\n        let hi: Int = Pointer.fromAddress<Byte>(buf + 1).read() + 0;\n        lo + (hi << 8)\n    };\n    let rows: Int = unsafe {\n        let p = Pointer.fromAddress<Byte>(buf + 2);\n        let lo: Int = p.read() + 0;\n        let hi: Int = Pointer.fromAddress<Byte>(buf + 3).read() + 0;\n        lo + (hi << 8)\n    };\n    if !neg && !huge && cols == 80 && rows == 24 && buf != 0 {\n        println!(\"trampoline winsize:\", cols, rows);\n        return 42;\n    }\n    println!(\"trampoline mismatch:\", cols, rows);\n    return 1;\n}\n";
    let (bin, _dir) = build_with_trampoline("raw", source, false);
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(run.status.code().unwrap(), 42);
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        "trampoline winsize: 80 24\n"
    );
}

#[test]
fn stock_build_without_trampoline_still_runs() {
    let dir = crate::scratch::dir("trampoline-stock");
    let src = dir.join("main.rnx");
    std::fs::write(
        &src,
        "fn Main(): Int {\n    println!(\"stock hello\");\n    return 42;\n}\n",
    )
    .unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg(&src)
        .output()
        .unwrap();
    assert!(build.status.success());
    let bin = String::from_utf8_lossy(&build.stdout)
        .lines()
        .rev()
        .find_map(|l| {
            l.strip_prefix("artifact: ")
                .map(|s| s.trim().trim_end_matches(" (fresh)").to_string())
        })
        .expect("build prints artifact path");
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(run.status.code().unwrap(), 42);
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "stock hello\n");
}
