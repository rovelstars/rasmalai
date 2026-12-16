use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn fresh_dir(tag: &str) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir(&format!("listen-{tag}"));
    dir
}

fn run_backend(dir: &std::path::Path, src: &str, backend: Option<&str>) -> std::process::Output {
    let prog = dir.join("main.rnx");
    std::fs::write(&prog, src).unwrap();
    let mut cmd = Command::new(rnx());
    cmd.arg("run").env("NO_COLOR", "1");
    if let Some(b) = backend {
        cmd.arg("--backend").arg(b);
    }
    cmd.arg(&prog);
    cmd.output().unwrap()
}

fn expect_backends(tag: &str, src: &str, want: &str) {
    for backend in [Some("interpreter"), Some("cranelift"), Some("llvm")] {
        let dir = fresh_dir(&format!("{tag}-{}", backend.unwrap_or("interp")));
        let out = run_backend(&dir, src, backend);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{tag} {:?} failed: {stderr}", backend);
        assert_eq!(stdout, want, "{tag} {:?} stdout mismatch", backend);
    }
}

const NET_IMPORT: &str = "import { TcpStream, TcpListener } from \"@std/net\";\n\n";

const RAW_HELPERS: &str = r#"async fn drain(s: TcpStream, want: Int): Promise<Array<Int>> {
    let acc: Array<Int> = [];
    while acc.length() < want {
        let chunk: Array<Int> = await s.read(want);
        if chunk.length() == 0 {
            return acc;
        }
        let k = 0;
        while k < chunk.length() {
            acc.push(chunk[k]);
            k = k + 1;
        }
    }
    return acc;
}

fn s2b(s: String): Array<Int> {
    let out: Array<Int> = [];
    let i = 0;
    while i < s.length() {
        out.push(s.charCodeAt(i));
        i = i + 1;
    }
    return out;
}

fn readSome(sh: TcpStream, max: Int): Array<Int> {
    let out: Array<Int> = [];
    let chunk: Array<Int> = sh.read(max).wait().unwrapOr([]);
    let i = 0;
    while i < chunk.length() {
        out.push(chunk[i]);
        i = i + 1;
    }
    return out;
}

fn readExact(sh: TcpStream, want: Int): Array<Int> {
    let out: Array<Int> = [];
    while out.length() < want {
        let chunk: Array<Int> = sh.read(want - out.length()).wait().unwrapOr([]);
        if chunk.length() == 0 {
            return out;
        }
        let i = 0;
        while i < chunk.length() {
            out.push(chunk[i]);
            i = i + 1;
        }
    }
    return out;
}

fn writeAll(sh: TcpStream, data: Array<Int>): Int {
    let r = sh.write(data).wait();
    if r.isErr() {
        return 0 - 1;
    }
    return r.unwrap();
}
"#;

const ECHO_ONCE: &str = r#"fn echoOne(lh: Int): Int {
    let listener = new TcpListener(lh);
    let accepted = listener.accept().wait();
    if accepted.isErr() {
        return 1;
    }
    let sh: TcpStream = accepted.unwrap();
    let got = readExact(sh, 4);
    let w = writeAll(sh, got);
    sh.close();
    if w != got.length() {
        return 2;
    }
    return 0;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
println!(port > 0);
let srv = Thread.spawn((): Int => echoOne(listener.handle));
let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
let ping: Array<Int> = [112, 105, 110, 103];
println!(await c.write(ping));
let back: Array<Int> = await drain(c, 4);
println!(back.length());
println!(back[0]);
println!(back[1]);
println!(back[2]);
println!(back[3]);
c.close();
let done = srv.join().unwrap();
println!(done);
listener.close();
"#;

#[test]
fn listener_accept_and_echo_round_trip() {
    let src = NET_IMPORT.to_string() + RAW_HELPERS + ECHO_ONCE;
    expect_backends("echo", &src, "true\n4\n4\n112\n105\n110\n103\n0\n");
}

const ECHO_TEN: &str = r#"fn echoTen(lh: Int): Int {
    let listener = new TcpListener(lh);
    let i = 0;
    while i < 10 {
        let accepted = listener.accept().wait();
        if accepted.isErr() {
            return 100 + i;
        }
        let sh: TcpStream = accepted.unwrap();
        let got = readExact(sh, 3);
        let w = writeAll(sh, got);
        sh.close();
        if w != got.length() {
            return 200 + i;
        }
        i = i + 1;
    }
    return 0;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let srv = Thread.spawn((): Int => echoTen(listener.handle));
async fn dialAll(port: Int, i: Int, ok: Int): Promise<Int> {
    if i >= 10 {
        return ok;
    }
    let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
    let ping: Array<Int> = [i, i + 1, i + 2];
    let w: Int = await c.write(ping);
    let back: Array<Int> = await drain(c, 3);
    c.close();
    let hit = 0;
    if w == 3 && back.length() == 3 && back[0] == i {
        hit = 1;
    }
    return await dialAll(port, i + 1, ok + hit);
}

let ok: Int = await dialAll(port, 0, 0);
let done = srv.join().unwrap();
println!(ok);
println!(done);
listener.close();
"#;

#[test]
fn listener_accepts_ten_sequential_clients() {
    let src = NET_IMPORT.to_string() + RAW_HELPERS + ECHO_TEN;
    expect_backends("ten", &src, "10\n0\n");
}

const NET_BUF_IMPORT: &str = "import { TcpStream, TcpListener } from \"@std/net\";\nimport { ByteBuffer } from \"@std/bytes\";\n\n";

const BUF_READ_EXACT: &str = r#"async fn readExactInto(s: TcpStream, buf: ByteBuffer, want: Int): Promise<Int> {
    let total = 0;
    while total < want {
        let n = await s.readInto(buf, total, want - total);
        if n == 0 {
            return total;
        }
        total = total + n;
    }
    return total;
}

"#;

const LISTENER_BUF_ECHO: &str = r#"async fn echoOnce(l: TcpListener): Promise<Int> {
    let s: TcpStream = await l.accept();
    let buf = ByteBuffer.allocate(70000);
    let n: Int = await readExactInto(s, buf, 70000);
    let sent: Int = await s.writeBuf(buf, 0, n);
    s.close();
    return sent;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let echoed = echoOnce(listener);
let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
let out = ByteBuffer.allocate(70000);
let i = 0;
while i < 70000 {
    out.writeUInt8(i, i % 251);
    i = i + 1;
}
let sent: Int = await c.writeBuf(out, 0, 70000);
let got = ByteBuffer.allocate(70000);
let n: Int = await readExactInto(c, got, 70000);
c.close();
let back: Int = await echoed;
println!(sent);
println!(n);
println!(back);
"#;

#[test]
fn listener_write_buf_read_into_round_trip() {
    let dir = fresh_dir("buf-echo-interp");
    let src = NET_BUF_IMPORT.to_string() + BUF_READ_EXACT + LISTENER_BUF_ECHO;
    let out = run_backend(&dir, &src, Some("interpreter"));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "listener buf echo failed: {stderr}");
    assert_eq!(stdout, "70000\n70000\n70000\n", "listener buf echo stdout");
}
