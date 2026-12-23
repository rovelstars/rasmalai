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

fn build_stock(tag: &str, source: &str) -> (std::path::PathBuf, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("trampoline-{tag}"));
    let src = dir.join("main.rnx");
    std::fs::write(&src, source).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "stock build failed: {} {}",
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

#[test]
fn trampoline_archive_print_interleave_orders_and_defines_trio_once() {
    // Trio writes buffer in the shared Rust Stdout LineWriter in
    // both builds: enough volume flushes most of it mid-run, the
    // println! File-path write lands in order, and any unflushed
    // tail is lost at exit in both. Final bytes must match the
    // stock (all-Rust) build byte for byte.
    let source = "import {\n    fn rnx_print_str(ptr: Int, len: Int): Void,\n    fn rnx_print_i64(val: Int): Void,\n    fn rnx_print_val(bits: Int, tag: Int): Void,\n    fn rnx_sleep_nanos(ns: Int): Void\n} from native \"c\";\n\nfn Main(): Int {\n    unsafe {\n        rnx_print_str(0, 5);\n        rnx_print_val(7, 0);\n    }\n    let i: Int = 0;\n    while i < 5000 {\n        unsafe {\n            rnx_print_i64(42);\n        }\n        i = i + 1;\n    }\n    unsafe {\n        rnx_sleep_nanos(800000000);\n    }\n    println!(\"R2-NL\");\n    return 42;\n}\n";
    let (bin, _dir) = build_with_trampoline("print", source, true);
    let (stock_bin, _stock_dir) = build_stock("print-stock", source);
    let tramp = std::process::Command::new(&bin).output().unwrap();
    let stock = std::process::Command::new(&stock_bin).output().unwrap();
    assert_eq!(tramp.status.code().unwrap(), 42);
    assert_eq!(stock.status.code().unwrap(), 42);
    assert_eq!(
        tramp.stdout, stock.stdout,
        "trampoline bytes differ from stock"
    );
    let text = String::from_utf8(tramp.stdout).unwrap();
    assert!(text.starts_with("74242"), "trio bytes landed: {text:.16}");
    assert!(text.contains("R2-NL\n"), "println landed: {text:.16}");
    assert!(text.len() > 8000, "buffered volume flushed: {}", text.len());

    let nm = nm_defined(&bin);
    for symbol in ["rnx_print_str", "rnx_print_i64", "rnx_print_val"] {
        assert_eq!(defined_once(&nm, symbol), 1, "{symbol} defined once");
    }
}

#[test]
fn trampoline_archive_pool_depth_matches_stock_and_defines_once() {
    // The wrapper counter lives in one substrate TLS slot; the
    // sequence pins nest, read-back, clamp at zero, and the
    // i64 wrap edge on the main thread. Stock and trampoline
    // builds must print identical values.
    let source = "import {\n    fn rnx_fs_pool_depth(delta: Int): Int\n} from native \"c\";\n\nfn Main(): Int {\n    let a: Int = unsafe { rnx_fs_pool_depth(0) };\n    let b: Int = unsafe { rnx_fs_pool_depth(1) };\n    let c: Int = unsafe { rnx_fs_pool_depth(1) };\n    let d: Int = unsafe { rnx_fs_pool_depth(0) };\n    let e: Int = unsafe { rnx_fs_pool_depth(-1) };\n    let f: Int = unsafe { rnx_fs_pool_depth(-5) };\n    let g: Int = unsafe { rnx_fs_pool_depth(9223372036854775807) };\n    let h: Int = unsafe { rnx_fs_pool_depth(1) };\n    println!(\"pool:\", a, b, c, d, e, f, g, h);\n    if a == 0 && b == 1 && c == 2 && d == 2 && e == 1 && f == 0 && g == 9223372036854775807 && h == 0 {\n        return 42;\n    }\n    return 1;\n}\n";
    let (bin, _dir) = build_with_trampoline("pooldepth", source, true);
    let (stock_bin, _stock_dir) = build_stock("pooldepth-stock", source);
    let tramp = std::process::Command::new(&bin).output().unwrap();
    let stock = std::process::Command::new(&stock_bin).output().unwrap();
    assert_eq!(tramp.status.code().unwrap(), 42);
    assert_eq!(stock.status.code().unwrap(), 42);
    assert_eq!(
        tramp.stdout, stock.stdout,
        "trampoline pool depth bytes differ from stock"
    );
    let nm = nm_defined(&bin);
    assert_eq!(
        defined_once(&nm, "rnx_fs_pool_depth"),
        1,
        "rnx_fs_pool_depth defined once"
    );
}

#[test]
fn trampoline_archive_io_pretty_matches_stock_and_defines_once() {
    // Direct rnx_io_pretty calls on null and boxed values plus
    // a println! of a real array (the print_val pretty arm)
    // must produce byte-identical stdout in stock and
    // trampoline builds under a pipe (color off both sides).
    let source = "import { ByteBuffer } from \"@std/bytes\";\nimport {\n    fn rnx_io_pretty(any: Int, fd: Int): Int,\n    fn rnx_any_box(tag: Int, payload: Int): Int,\n    fn rnx_str_free(ptr: Int): Void,\n    fn write(fd: Int, buf: Int, count: Int): Int\n} from native \"c\";\n\nfn show(any: Int): Void {\n    unsafe {\n        let text: Int = rnx_io_pretty(any, 1);\n        if text != 0 {\n            let len: Int = Pointer.fromAddress<Int>(text + 16).read() + 0;\n            write(1, text + 32, len);\n            rnx_str_free(text);\n        }\n        let nl: ByteBuffer = ByteBuffer.fromString(\"\\n\");\n        write(1, nl.address(), 1);\n    }\n}\n\nfn Main(): Int {\n    show(0);\n    show(unsafe { rnx_any_box(0, 42) });\n    show(unsafe { rnx_any_box(10, -1) });\n    show(unsafe { rnx_any_box(1, 1) });\n    show(unsafe { rnx_any_box(2, 4607182418800017408) });\n    let arr: Array<Int> = [7, 8, 9];\n    println!(\"arr:\", arr);\n    println!(\"end\");\n    return 42;\n}\n";
    let (bin, _dir) = build_with_trampoline("pretty", source, true);
    let (stock_bin, _stock_dir) = build_stock("pretty-stock", source);
    let tramp = std::process::Command::new(&bin).output().unwrap();
    let stock = std::process::Command::new(&stock_bin).output().unwrap();
    assert_eq!(tramp.status.code().unwrap(), 42);
    assert_eq!(stock.status.code().unwrap(), 42);
    assert_eq!(
        tramp.stdout, stock.stdout,
        "trampoline pretty bytes differ from stock"
    );
    let text = String::from_utf8(tramp.stdout).unwrap();
    assert!(text.starts_with("null\n42\n"), "pretty landed: {text:.32}");
    assert!(text.contains("end\n"), "tail landed: {text:.32}");
    let nm = nm_defined(&bin);
    assert_eq!(
        defined_once(&nm, "rnx_io_pretty"),
        1,
        "rnx_io_pretty defined once"
    );
}

#[test]
fn trampoline_archive_file_handles_match_stock_and_defines_once() {
    // The whole rnx_file_* family weakens together: stdlib File
    // handles created by the wrapper cells are only ever consumed
    // by wrapper entries in a weakened link, so stock and
    // trampoline builds print identical lines and leave identical
    // file bytes for open/write/seek/tell/read/bytes/lock/close,
    // double-close, closed-handle errors, fromHandle stdout
    // refcounting, one-shot interleave, and truncate-by-path.
    let build = |tag: &str| {
        let dir = crate::scratch::dir(&format!("trampoline-{tag}"));
        let text = dir.path().to_string_lossy().replace('\\', "/");
        let source = format!(
            "import fs from \"@std/fs\";\nimport {{ File }} from \"@std/fs\";\nimport {{ ByteBuffer }} from \"@std/bytes\";\n\nfn Main(): Int {{\n    let dir: String = \"{text}\";\n    let p: String = dir + \"/a.txt\";\n    let w = File.create(p, .Overwrite);\n    println!(\"wopen:\", w.isOpen);\n    println!(\"wwrite:\", w.writeText(\"hello\").unwrapOr(0 - 1));\n    println!(\"wtell:\", w.tell());\n    println!(\"wseek:\", w.seek(2).isOk(), w.tell());\n    println!(\"wwrite2:\", w.writeText(\"XY\").unwrapOr(0 - 1));\n    w.flush();\n    w.close();\n    println!(\"wclosed_write_ok:\", w.writeText(\"z\").isOk());\n    println!(\"wclosed_tell:\", w.tell());\n    let r = File.open(p, .Read);\n    println!(\"ropen:\", r.isOpen);\n    println!(\"rtext:\", r.readText().unwrapOr(\"?\"));\n    println!(\"rseek:\", r.seek(0).isOk());\n    let buf = ByteBuffer.allocate(3);\n    println!(\"rreadbytes:\", r.readBytes(buf, 0, 3).unwrapOr(0 - 1));\n    println!(\"rbytes:\", buf.readString(0, 3));\n    println!(\"rtell:\", r.tell());\n    let buf2 = ByteBuffer.allocate(8);\n    println!(\"rreadbytes2:\", r.readBytes(buf2, 0, -1).unwrapOr(0 - 1));\n    println!(\"rbytes2:\", buf2.readString(0, 2));\n    println!(\"rlen:\", r.len().unwrapOr(0 - 1));\n    r.close();\n    r.close();\n    let h1 = File.open(p, .ReadWrite);\n    let other = File.open(p, .ReadWrite);\n    println!(\"locka:\", h1.tryLockExclusive().unwrapOr(false));\n    println!(\"lockb_blocked:\", other.tryLockExclusive().unwrapOr(true));\n    println!(\"unlocka:\", h1.unlockExclusive().isOk());\n    println!(\"lockb_after:\", other.tryLockExclusive().unwrapOr(false));\n    println!(\"unlockb:\", other.unlockExclusive().isOk());\n    other.close();\n    let p2: String = dir + \"/b.txt\";\n    let a = File.create(p2, .Append);\n    println!(\"awrite1:\", a.writeText(\"-H1\").unwrapOr(0 - 1));\n    println!(\"oneshot_tmp:\", fs.writeText(p2 + \".tmp\", \"tmp\", .Overwrite).isOk());\n    println!(\"awrite2:\", a.writeText(\"-H2\").unwrapOr(0 - 1));\n    a.close();\n    let wb = ByteBuffer.fromString(\"WB\");\n    let bw = File.create(dir + \"/c.bin\", .Overwrite);\n    println!(\"wbwrite:\", bw.writeBytes(wb, 0, -1).unwrapOr(0 - 1));\n    bw.close();\n    h1.close();\n    let t = File.open(p, .ReadWrite);\n    println!(\"trunc:\", t.truncate(4).isOk());\n    t.close();\n    println!(\"final_a:\", fs.readText(p).unwrapOr(\"?\"));\n    println!(\"final_b:\", fs.readText(p2).unwrapOr(\"?\"));\n    let out = File.fromHandle(1, \"stdout\", .Write);\n    println!(\"fhwrite:\", out.writeText(\"FH-LINE\\n\").unwrapOr(0 - 1));\n    out.close();\n    out.close();\n    println!(\"after_fh\");\n    let missing = File.open(dir + \"/missing.txt\", .Read);\n    println!(\"missing_open:\", missing.isOpen);\n    println!(\"missing_read_ok:\", missing.readText().isOk());\n    return 42;\n}}\n"
        );
        let src = dir.join("main.rnx");
        std::fs::write(&src, source).unwrap();
        let rnx = env!("CARGO_BIN_EXE_rnx");
        let built = std::process::Command::new(rnx)
            .arg("build")
            .arg("--trampoline-archive")
            .arg("--debug")
            .arg(&src)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "trampoline build failed: {} {}",
            String::from_utf8_lossy(&built.stdout),
            String::from_utf8_lossy(&built.stderr)
        );
        let bin = String::from_utf8_lossy(&built.stdout)
            .lines()
            .rev()
            .find_map(|l| {
                l.strip_prefix("artifact: ")
                    .map(|s| s.trim().trim_end_matches(" (fresh)").to_string())
            })
            .expect("build prints artifact path");
        (std::path::PathBuf::from(bin), dir)
    };
    let build_stock_file = |tag: &str, tramp_dir: &crate::scratch::Scratch| {
        let dir = crate::scratch::dir(&format!("trampoline-{tag}"));
        let text = dir.path().to_string_lossy().replace('\\', "/");
        let source = std::fs::read_to_string(tramp_dir.join("main.rnx"))
            .unwrap()
            .replace(
                &tramp_dir.path().to_string_lossy().replace('\\', "/"),
                &text,
            );
        let src = dir.join("main.rnx");
        std::fs::write(&src, source).unwrap();
        let rnx = env!("CARGO_BIN_EXE_rnx");
        let built = std::process::Command::new(rnx)
            .arg("build")
            .arg("--debug")
            .arg(&src)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "stock build failed: {} {}",
            String::from_utf8_lossy(&built.stdout),
            String::from_utf8_lossy(&built.stderr)
        );
        let bin = String::from_utf8_lossy(&built.stdout)
            .lines()
            .rev()
            .find_map(|l| {
                l.strip_prefix("artifact: ")
                    .map(|s| s.trim().trim_end_matches(" (fresh)").to_string())
            })
            .expect("build prints artifact path");
        (std::path::PathBuf::from(bin), dir)
    };
    let (bin, dir) = build("filehandles");
    let (stock_bin, stock_dir) = build_stock_file("filehandles-stock", &dir);
    let tramp = std::process::Command::new(&bin).output().unwrap();
    let stock = std::process::Command::new(&stock_bin).output().unwrap();
    assert_eq!(tramp.status.code().unwrap(), 42);
    assert_eq!(stock.status.code().unwrap(), 42);
    assert_eq!(
        tramp.stdout,
        stock.stdout,
        "trampoline bytes differ from stock: {}",
        String::from_utf8_lossy(&tramp.stdout)
    );
    let text = String::from_utf8(tramp.stdout).unwrap();
    assert!(text.contains("rtext: heXYo"), "read landed: {text}");
    assert!(text.contains("lockb_blocked: false"), "lock landed: {text}");
    assert!(text.contains("final_a: heXY"), "truncate landed: {text}");
    assert!(text.contains("final_b: -H1-H2"), "append landed: {text}");
    for name in ["a.txt", "b.txt", "c.bin"] {
        assert_eq!(
            std::fs::read(dir.path().join(name)).unwrap(),
            std::fs::read(stock_dir.path().join(name)).unwrap(),
            "{name} bytes differ"
        );
    }
    let nm = nm_defined(&bin);
    for symbol in [
        "rnx_file_open",
        "rnx_file_close",
        "rnx_file_flush",
        "rnx_file_seek",
        "rnx_file_tell",
        "rnx_file_lock",
        "rnx_file_unlock",
        "rnx_file_lock_err",
        "rnx_file_read_text",
        "rnx_file_read_text_err",
        "rnx_file_write_text",
        "rnx_file_read_bytes",
        "rnx_file_write_bytes",
        "rnx_file_from_handle",
    ] {
        assert_eq!(defined_once(&nm, symbol), 1, "{symbol} defined once");
    }
}

#[test]
fn trampoline_archive_named_net_matches_stock_and_defines_once() {
    // Mixed-link regression: named localhost connect and
    // dns run on the wrapper entries in a
    // trampoline-archive product (named connect delegates
    // to the substrate pending perform entry; dns submits
    // to the substrate FIFO worker). Stock and trampoline
    // builds print identical lines; only ephemeral ports
    // differ internally and they are never printed.
    let source = "import {\n    fn rnx_net_connect_start(host: Int, port: Int): Int,\n    fn rnx_net_connect_wait(handle: Int): Int,\n    fn rnx_net_take_error(handle: Int): Int,\n    fn rnx_net_send_or_wait(handle: Int, byte: Int): Int,\n    fn rnx_net_recv_or_wait(handle: Int, max: Int): Int,\n    fn rnx_net_recv_get(handle: Int, idx: Int): Int,\n    fn rnx_net_listener_bind(host: Int, port: Int): Int,\n    fn rnx_net_listener_port(handle: Int): Int,\n    fn rnx_net_listener_accept_start(handle: Int): Int,\n    fn rnx_net_listener_accept_wait(slot: Int): Int,\n    fn rnx_net_listener_close(handle: Int): Int,\n    fn rnx_net_close(handle: Int): Int,\n    fn rnx_dns_lookup_start(host: Int): Int,\n    fn rnx_dns_lookup_wait(slot: Int): Int,\n    fn rnx_dns_lookup_get(slot: Int): Int,\n    fn rnx_str_free(ptr: Int): Void,\n    fn malloc(n: Int): Int\n} from native \"c\";\n\nfn sign(v: Int): Int {\n    if v > 0 {\n        return 1;\n    }\n    if v < 0 {\n        return 0 - 1;\n    }\n    return 0;\n}\n\nfn putByteAt(addr: Int, v: Int): Void {\n    unsafe {\n        let p = Pointer.fromAddress<Byte>(addr);\n        p.write(v & 255);\n    }\n}\n\nfn putSlotAt(addr: Int, v: Int): Void {\n    unsafe {\n        let p = Pointer.fromAddress<Int>(addr);\n        p.write(v);\n    }\n}\n\nfn mkLocalhost(): Int {\n    let codes: Array<Int> = [108, 111, 99, 97, 108, 104, 111, 115, 116];\n    let buf: Int = unsafe { malloc(42) };\n    let i: Int = 0;\n    while i < 42 {\n        putByteAt(buf + i, 0);\n        i = i + 1;\n    }\n    putSlotAt(buf + 16, 9);\n    let j: Int = 0;\n    while j < 9 {\n        putByteAt(buf + 32 + j, codes[j]);\n        j = j + 1;\n    }\n    return buf;\n}\n\nfn Main(): Int {\n    let host: Int = mkLocalhost();\n    let lh: Int = unsafe { rnx_net_listener_bind(host, 0) };\n    let port: Int = unsafe { rnx_net_listener_port(lh) };\n    let ch: Int = unsafe { rnx_net_connect_start(host, port) };\n    let cw: Int = unsafe { rnx_net_connect_wait(ch) };\n    let ct: Int = unsafe { rnx_net_take_error(ch) };\n    let ah: Int = unsafe { rnx_net_listener_accept_start(lh) };\n    if ah < 0 {\n        ah = unsafe { rnx_net_listener_accept_wait(0 - ah) };\n    }\n    let s1: Int = unsafe { rnx_net_send_or_wait(ch, 65) };\n    let r1: Int = unsafe { rnx_net_recv_or_wait(ah, 16) };\n    let b1: Int = unsafe { rnx_net_recv_get(ah, 0) };\n    let s2: Int = unsafe { rnx_net_send_or_wait(ah, 66) };\n    let r2: Int = unsafe { rnx_net_recv_or_wait(ch, 16) };\n    let b2: Int = unsafe { rnx_net_recv_get(ch, 0) };\n    let ds: Int = unsafe { rnx_dns_lookup_start(host) };\n    let dw: Int = unsafe { rnx_dns_lookup_wait(ds) };\n    let dg: Int = unsafe { rnx_dns_lookup_get(ds) };\n    let dgLen: Int = 0;\n    if dg != 0 {\n        dgLen = unsafe {\n            let p = Pointer.fromAddress<Int>(dg + 16);\n            p.read() + 0\n        };\n        unsafe { rnx_str_free(dg) };\n    }\n    let c1: Int = unsafe { rnx_net_close(ch) };\n    let c2: Int = unsafe { rnx_net_close(ah) };\n    let c3: Int = unsafe { rnx_net_listener_close(lh) };\n    println!(\"net_signs:\", sign(lh), sign(ch), sign(ah), port > 0);\n    println!(\"net_wait:\", cw, ct, s1, r1, b1, s2, r2, b2);\n    println!(\"dns:\", dw, dgLen > 0);\n    println!(\"closes:\", c1, c2, c3);\n    if cw == 0 && ct == 0 && b1 == 65 && b2 == 66 && dw == 0 && dgLen > 0 && c1 == 0 && c2 == 0 && c3 == 0 {\n        println!(\"named net ok\");\n        return 42;\n    }\n    return 1;\n}\n";
    let (bin, _dir) = build_with_trampoline("namednet", source, true);
    let (stock_bin, _stock_dir) = build_stock("namednet-stock", source);
    let tramp = std::process::Command::new(&bin).output().unwrap();
    let stock = std::process::Command::new(&stock_bin).output().unwrap();
    assert_eq!(tramp.status.code().unwrap(), 42);
    assert_eq!(stock.status.code().unwrap(), 42);
    assert_eq!(
        tramp.stdout, stock.stdout,
        "trampoline bytes differ from stock: {}",
        String::from_utf8_lossy(&tramp.stdout)
    );
    let text = String::from_utf8(tramp.stdout).unwrap();
    assert!(text.contains("named net ok\n"), "named net landed: {text}");
    let nm = nm_defined(&bin);
    for symbol in [
        "rnx_net_listener_bind",
        "rnx_net_connect_start",
        "rnx_dns_lookup_start",
    ] {
        assert_eq!(defined_once(&nm, symbol), 1, "{symbol} defined once");
    }
}

#[test]
fn trampoline_archive_reactor_bind_matches_stock_and_defines_once() {
    // bind_connect/bind_recv/bind_send and the bounds arm
    // of bind_send_buf run on the wrapper entries in a
    // trampoline-archive product; the async writeBuf arm
    // drives the direct-signal path through the chunked
    // sender. Stock and trampoline builds print identical
    // lines. __rnx_reactor_bind_dns runs on the wrapper
    // entry: substrate bind_existing kind 0 calls the
    // internal impl, so the wrapper cannot recurse.
    let source = "import { TcpStream, TcpListener } from \"@std/net\";\nimport { ByteBuffer } from \"@std/bytes\";\nimport {\n    fn rnx_net_listener_bind(host: Int, port: Int): Int,\n    fn rnx_net_listener_port(handle: Int): Int,\n    fn rnx_net_listener_close(handle: Int): Int,\n    fn rnx_net_listener_accept_start(handle: Int): Int,\n    fn rnx_net_listener_accept_wait(slot: Int): Int,\n    fn rnx_net_connect_start(host: Int, port: Int): Int,\n    fn rnx_net_connect_wait(handle: Int): Int,\n    fn rnx_net_recv_or_wait(handle: Int, max: Int): Int,\n    fn rnx_net_recv_get(handle: Int, idx: Int): Int,\n    fn rnx_net_recv_array(handle: Int, n: Int): Int,\n    fn rnx_net_send_or_wait(handle: Int, byte: Int): Int,\n    fn rnx_net_close(handle: Int): Int,\n    fn rnx_net_error_text(handle: Int): Pointer<Byte>,\n    fn rnx_net_take_error(handle: Int): Int,\n    fn __rnx_reactor_bind_connect(handle: Int, task: Int): Int as bindConnectRaw,\n    fn __rnx_reactor_bind_recv(handle: Int, max: Int, task: Int): Int as bindRecvRaw,\n    fn __rnx_reactor_bind_send(handle: Int, byte: Int, task: Int): Int as bindSendRaw,\n    fn __rnx_reactor_bind_send_buf(handle: Int, buf: Int, off: Int, len: Int, task: Int, timeoutMs: Int): Int as bindSendBufRaw,\n    fn __rnx_reactor_bind_dns(slot: Int, task: Int): Int as bindDnsRaw,\n    fn __rnx_reactor_bind_existing(kind: Int, id: Int, task: Int): Int as bindExistingRaw,\n    fn rnx_dns_lookup_start(host: Int): Int,\n    fn rnx_dns_lookup_wait(slot: Int): Int,\n    fn rnx_dns_lookup_get(slot: Int): Pointer<Byte>,\n    fn rnx_dns_lookup_error(slot: Int): Pointer<Byte>,\n    fn __rnx_sched_wait_activity(timeoutMs: Int): Int as schedWaitRaw,\n    fn malloc(n: Int): Int\n} from native \"c\";\n\nfn putByteAt(addr: Int, v: Int): Void {\n    unsafe {\n        let p = Pointer.fromAddress<Byte>(addr);\n        p.write(v & 255);\n    }\n}\n\nfn putSlotAt(addr: Int, v: Int): Void {\n    unsafe {\n        let p = Pointer.fromAddress<Int>(addr);\n        p.write(v);\n    }\n}\n\nfn mkStr(codes: Array<Int>): Int {\n    let len: Int = codes.length();\n    let buf: Int = unsafe { malloc(42) };\n    let i: Int = 0;\n    while i < 42 {\n        putByteAt(buf + i, 0);\n        i = i + 1;\n    }\n    putSlotAt(buf + 16, len);\n    let j: Int = 0;\n    while j < len {\n        putByteAt(buf + 32 + j, codes[j]);\n        j = j + 1;\n    }\n    return buf;\n}\n\nfn textLen(ptr: Pointer<Byte>): Int {\n    let ip: Pointer<Int> = ptr;\n    let n: Int = unsafe { (ip + 16).read() };\n    return n;\n}\n\nfn slotAt(addr: Int): Int {\n    unsafe {\n        let p = Pointer.fromAddress<Int>(addr);\n        return p.read();\n    }\n}\n\nfn waitRecvEq(handle: Int, idx: Int, want: Int): Bool {\n    let fuel: Int = 0;\n    while fuel < 4000 {\n        let got: Int = unsafe { rnx_net_recv_get(handle, idx) };\n        if got == want {\n            return true;\n        }\n        let waited: Int = unsafe { schedWaitRaw(25) };\n        let ignoredWaited: Int = waited;\n        fuel = fuel + 1;\n    }\n    return false;\n}\n\nasync fn Main(): Int {\n    let fail: Int = 0;\n    let host: Int = mkStr([108, 111, 99, 97, 108, 104, 111, 115, 116]);\n    let lh: Int = unsafe { rnx_net_listener_bind(host, 0) };\n    let port: Int = unsafe { rnx_net_listener_port(lh) };\n    let ch: Int = unsafe { rnx_net_connect_start(host, port) };\n    let rcA: Int = unsafe { bindConnectRaw(ch, 0) };\n    let cwA: Int = unsafe { rnx_net_connect_wait(ch) };\n    let ahRaw: Int = unsafe { rnx_net_listener_accept_start(lh) };\n    let ah: Int = ahRaw;\n    if ahRaw < 0 {\n        ah = unsafe { rnx_net_listener_accept_wait(0 - ahRaw) };\n    }\n    let rcB: Int = unsafe { bindSendRaw(ch, 65, 0) };\n    let rB: Int = unsafe { rnx_net_recv_or_wait(ah, 16) };\n    let bB: Int = unsafe { rnx_net_recv_get(ah, 0) };\n    let arr1: Int = unsafe { rnx_net_recv_array(ah, 1) };\n    let arr1Len: Int = slotAt(arr1 + 16);\n    let arr1Elem: Int = 0 - 9;\n    if arr1Len > 0 {\n        arr1Elem = slotAt(slotAt(arr1 + 32));\n    }\n    let arr2: Int = unsafe { rnx_net_recv_array(ah, 1) };\n    let arr2Len: Int = slotAt(arr2 + 16);\n    let arr2Elem: Int = 0 - 9;\n    if arr2Len > 0 {\n        arr2Elem = slotAt(slotAt(arr2 + 32));\n    }\n    let takeLive: Int = unsafe { rnx_net_take_error(ch) };\n    let swD: Int = unsafe { rnx_net_send_or_wait(ah, 66) };\n    let rcC: Int = unsafe { bindRecvRaw(ch, 16, 0) };\n    let latchC: Bool = waitRecvEq(ch, 0, 66);\n    let bufS = ByteBuffer.allocate(5);\n    bufS.writeUInt8(0, 119);\n    let rcG1: Int = unsafe { bindSendBufRaw(ch, 0, 0, 1, 0, 0 - 1) };\n    let rcG2: Int = unsafe { bindSendBufRaw(ch, bufS.handle, 9223372036854775807, 9223372036854775807, 0, 0 - 1) };\n    let errG: Pointer<Byte> = unsafe { rnx_net_error_text(0 - 1) };\n    let errGLen: Int = textLen(errG);\n    println!(\"bind:\", rcA, cwA, ah > 0, rcB, rB, bB, swD, rcC, latchC, rcG1, rcG2, errGLen, arr1Len, arr1Elem, arr2Len, arr2Elem, takeLive);\n    if rcA != 0 || cwA != 0 || ah <= 0 || rcB != 0 || rB != 1 || bB != 65 || swD != 1 || rcC != 0 || !latchC || rcG1 != 0 - 1 || rcG2 != 0 - 1 || errGLen != 38 || arr1Len != 1 || arr1Elem != 65 || arr2Len != 1 || arr2Elem != 65 || takeLive != 0 {\n        fail = fail + 1;\n    }\n    let ipHost: Int = mkStr([49, 50, 55, 46, 48, 46, 48, 46, 49]);\n    let slotM: Int = unsafe { rnx_dns_lookup_start(ipHost) };\n    let rcM: Int = unsafe { bindDnsRaw(slotM, 977014) };\n    let dwM: Int = unsafe { rnx_dns_lookup_wait(slotM) };\n    let dgM: Pointer<Byte> = unsafe { rnx_dns_lookup_get(slotM) };\n    let dgMLen: Int = textLen(dgM);\n    let dgAgain: Pointer<Byte> = unsafe { rnx_dns_lookup_get(slotM) };\n    let dgAgainLen: Int = textLen(dgAgain);\n    let deMissing: Pointer<Byte> = unsafe { rnx_dns_lookup_error(slotM) };\n    let deMissingLen: Int = textLen(deMissing);\n    println!(\"dns:\", rcM, dwM, dgMLen, dgAgainLen, deMissingLen);\n    if slotM <= 0 || rcM != 0 || dwM != 0 || dgMLen != 9 || dgAgainLen != 0 || deMissingLen != 21 {\n        fail = fail + 1;\n    }\n    let lhP: Int = unsafe { rnx_net_listener_bind(host, 0) };\n    let portP: Int = unsafe { rnx_net_listener_port(lhP) };\n    let firstP: Int = unsafe { rnx_net_listener_accept_start(lhP) };\n    let parkedP: Int = 0 - firstP;\n    let rcP: Int = 0 - 1;\n    let clientP: Int = 0 - 1;\n    let acceptedP: Int = 0 - 1;\n    if firstP < 0 {\n        rcP = unsafe { bindExistingRaw(1, parkedP, 977015) };\n        clientP = unsafe { rnx_net_connect_start(host, portP) };\n        let cwP: Int = unsafe { rnx_net_connect_wait(clientP) };\n        let ignoredCwP: Int = cwP;\n        acceptedP = unsafe { rnx_net_listener_accept_wait(parkedP) };\n    }\n    println!(\"parked:\", firstP < 0, rcP, clientP > 0, acceptedP > 0);\n    if firstP >= 0 || rcP != 0 || clientP <= 0 || acceptedP <= 0 {\n        fail = fail + 1;\n    }\n    if clientP > 0 {\n        let ignoredCloseP: Int = unsafe { rnx_net_close(clientP) };\n        let ignoredValP: Int = ignoredCloseP;\n    }\n    if acceptedP > 0 {\n        let ignoredCloseA: Int = unsafe { rnx_net_close(acceptedP) };\n        let ignoredValA: Int = ignoredCloseA;\n    }\n    if lhP > 0 {\n        let ignoredCloseL: Int = unsafe { rnx_net_listener_close(lhP) };\n        let ignoredValL: Int = ignoredCloseL;\n    }\n    let listenerA = TcpListener.bind(\"127.0.0.1\", 0);\n    let clientA: TcpStream = await TcpStream.connect(\"127.0.0.1\", listenerA.port());\n    let serverA: TcpStream = await listenerA.accept();\n    let wantP: Int = 70000;\n    let bufP = ByteBuffer.allocate(wantP);\n    let fillP: Int = 0;\n    while fillP < wantP {\n        bufP.writeUInt8(fillP, fillP % 251);\n        fillP = fillP + 1;\n    }\n    let sentP: Int = await clientA.writeBuf(bufP, 0, wantP);\n    let gotP = ByteBuffer.allocate(wantP);\n    let totalP: Int = 0;\n    while totalP < wantP {\n        let nP: Int = await serverA.readInto(gotP, totalP, wantP - totalP);\n        if nP == 0 {\n            totalP = wantP;\n        } else {\n            totalP = totalP + nP;\n        }\n    }\n    let okP: Bool = true;\n    let checkP: Int = 0;\n    while checkP < wantP {\n        if gotP.readUInt8(checkP) != checkP % 251 {\n            okP = false;\n        }\n        checkP = checkP + 1;\n    }\n    clientA.close();\n    serverA.close();\n    listenerA.close();\n    println!(\"signal:\", sentP, okP);\n    if sentP != wantP || totalP != wantP || !okP {\n        fail = fail + 1;\n    }\n    let close1: Int = unsafe { rnx_net_close(ch) };\n    let close2: Int = unsafe { rnx_net_close(ah) };\n    let close3: Int = unsafe { rnx_net_listener_close(lh) };\n    println!(\"closes:\", close1, close2, close3, bufS.length());\n    if close1 != 0 || close2 != 0 || close3 != 0 {\n        fail = fail + 1;\n    }\n    if fail == 0 {\n        return 42;\n    }\n    return 1;\n}\n";
    let (bin, _dir) = build_with_trampoline("reactorbind", source, true);
    let stock_dir = crate::scratch::dir("trampoline-reactorbind-stock");
    let stock_src = stock_dir.join("main.rnx");
    std::fs::write(&stock_src, source).unwrap();
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let stock_build = std::process::Command::new(rnx)
        .arg("build")
        .arg("--debug")
        .arg(&stock_src)
        .output()
        .unwrap();
    assert!(
        stock_build.status.success(),
        "stock build failed: {} {}",
        String::from_utf8_lossy(&stock_build.stdout),
        String::from_utf8_lossy(&stock_build.stderr)
    );
    let stock_bin = String::from_utf8_lossy(&stock_build.stdout)
        .lines()
        .rev()
        .find_map(|l| {
            l.strip_prefix("artifact: ")
                .map(|s| s.trim().trim_end_matches(" (fresh)").to_string())
        })
        .expect("stock build prints artifact path");
    let stock_bin = std::path::PathBuf::from(stock_bin);
    let tramp = std::process::Command::new(&bin).output().unwrap();
    let stock = std::process::Command::new(&stock_bin).output().unwrap();
    assert_eq!(tramp.status.code().unwrap(), 42);
    assert_eq!(stock.status.code().unwrap(), 42);
    assert_eq!(
        tramp.stdout,
        stock.stdout,
        "trampoline bytes differ from stock: {}",
        String::from_utf8_lossy(&tramp.stdout)
    );
    let text = String::from_utf8(tramp.stdout).unwrap();
    assert!(
        text.contains("bind: 0 0 true 0 1 65 1 0 true -1 -1 38 1 65 1 65 0"),
        "bind landed: {text}"
    );
    assert!(text.contains("dns: 0 0 9 0 21"), "dns landed: {text}");
    assert!(
        text.contains("parked: true 0 true true"),
        "parked landed: {text}"
    );
    assert!(text.contains("signal: 70000 true"), "signal landed: {text}");
    let nm = nm_defined(&bin);
    for symbol in [
        "__rnx_reactor_bind_connect",
        "__rnx_reactor_bind_recv",
        "__rnx_reactor_bind_send",
        "__rnx_reactor_bind_recv_buf",
        "__rnx_reactor_bind_send_buf",
        "__rnx_reactor_bind_dns",
        "rnx_net_connect_wait",
        "rnx_net_recv_or_wait",
        "rnx_net_send_or_wait",
        "rnx_net_send_buf",
        "rnx_net_recv_get",
        "rnx_net_recv_array",
        "rnx_net_close",
        "rnx_net_error_text",
        "rnx_net_take_error",
        "rnx_net_listener_port",
        "rnx_net_listener_close",
        "rnx_dns_lookup_get",
        "rnx_dns_lookup_error",
        "rnx_net_listener_accept_wait",
        "rnx_dns_lookup_wait",
    ] {
        assert_eq!(defined_once(&nm, symbol), 1, "{symbol} defined once");
    }
}

#[test]
fn trampoline_archive_mmap_read_runs_and_protected_write_traps() {
    let dir = crate::scratch::dir("trampoline-mmap");
    let normal = dir.path().join("normal.bin");
    std::fs::write(&normal, b"hello-stageb-mmap").unwrap();
    let protected_dir = dir.path().join("proj").join(".git");
    std::fs::create_dir_all(&protected_dir).unwrap();
    let protected = protected_dir.join("config");
    std::fs::write(&protected, b"hello-stageb-mmap").unwrap();
    let normal_text = normal.to_string_lossy().replace('\\', "/");
    let protected_text = protected.to_string_lossy().replace('\\', "/");

    let source = format!(
        "import fs from \"@std/fs\";\n\nfn Main(): Int {{\n    let m = unsafe {{ fs.mmap(\"{normal_text}\", .Read) }}.unwrap();\n    let first: Int = unsafe {{\n        let p = Pointer.fromAddress<Byte>(m.address());\n        p.read() + 0\n    }};\n    let ok = m.len() == 17 && first == 104;\n    m.close();\n    if ok {{\n        println!(\"trampoline mmap ok\");\n        return 42;\n    }}\n    return 1;\n}}\n"
    );
    let (bin, _dir) = build_with_trampoline("mmap", &source, true);
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(
        run.status.code().unwrap(),
        42,
        "run failed: {} {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "trampoline mmap ok\n");

    let nm = nm_defined(&bin);
    for symbol in [
        "rnx_fs_mmap",
        "rnx_fs_mmap_err",
        "rnx_fs_mmap_anon",
        "rnx_fs_mmap_anon_err",
        "rnx_fs_mmap_addr",
        "rnx_fs_mmap_len",
        "rnx_fs_mmap_flush",
        "rnx_fs_mmap_close",
    ] {
        assert_eq!(defined_once(&nm, symbol), 1, "{symbol} defined once");
    }

    let trap_source = format!(
        "import fs from \"@std/fs\";\n\nfn Main(): Int {{\n    let m = unsafe {{ fs.mmap(\"{protected_text}\", .ReadWrite) }}.unwrap();\n    m.close();\n    println!(\"must not reach\");\n    return 42;\n}}\n"
    );
    let (trap_bin, _dir) = build_with_trampoline("mmap-trap", &trap_source, true);
    let trapped = std::process::Command::new(&trap_bin).output().unwrap();
    assert_eq!(
        trapped.status.code().unwrap(),
        1,
        "trap run: stdout `{}` stderr `{}`",
        String::from_utf8_lossy(&trapped.stdout),
        String::from_utf8_lossy(&trapped.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&trapped.stderr),
        format!(
            "panic [S301]: Protected Path Violation\n  Attempted modifying access to protected file or directory: '{protected_text}'\n  Protected project configurations and VCS metadata cannot be modified at runtime.\n"
        )
    );
}
