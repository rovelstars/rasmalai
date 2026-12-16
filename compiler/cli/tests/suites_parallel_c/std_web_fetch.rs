use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn fresh_dir(tag: &str) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir(&format!("fetch-{tag}"));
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

const MOCK_AND_FETCH: &str = r#"import { TcpStream, TcpListener } from "@std/net";
import { fetch, Response } from "@std/web";
import { ByteBuffer } from "@std/bytes";

fn s2b(s: String): Array<Int> {
    let out: Array<Int> = [];
    let i = 0;
    while i < s.length() {
        out.push(s.charCodeAt(i));
        i = i + 1;
    }
    return out;
}

fn b2s(data: Array<Int>): String {
    return ByteBuffer.fromArray(data).readString(0, data.length());
}

fn readReq(sh: TcpStream): String {
    let buf: Array<Int> = [];
    let done = false;
    while ! done {
        let chunk: Array<Int> = sh.read(1024).wait().unwrapOr([]);
        if chunk.length() == 0 {
            done = true;
        } else {
            let i = 0;
            while i < chunk.length() {
                buf.push(chunk[i]);
                i = i + 1;
            }
            let m = buf.length();
            if m >= 4 && buf[m - 4] == 13 && buf[m - 3] == 10 && buf[m - 2] == 13 && buf[m - 1] == 10 {
                done = true;
            }
        }
    }
    return b2s(buf);
}

fn writeAll(sh: TcpStream, data: Array<Int>): Int {
    let r = sh.write(data).wait();
    if r.isErr() {
        return 0 - 1;
    }
    return r.unwrap();
}

fn serveOne(lh: Int): Int {
    let listener = new TcpListener(lh);
    let accepted = listener.accept().wait();
    if accepted.isErr() {
        return 0 - 1;
    }
    let sh: TcpStream = accepted.unwrap();
    let req = readReq(sh);
    let eol = "\u{D}\u{A}";
    let status = "200 OK";
    let body = "Hello, World!";
    let framing = "Content-Length: 13";
    if req.startsWith("GET /missing ") {
        status = "404 Not Found";
        body = "missing";
        framing = "Content-Length: 7";
    }
    if req.startsWith("GET /chunked ") {
        status = "200 OK";
        body = "5" + eol + "Hello" + eol + "6" + eol + " World" + eol + "0" + eol + eol;
        framing = "Transfer-Encoding: chunked";
    }
    let res = "HTTP/1.1 " + status + eol + framing + eol + "Content-Type: text/plain" + eol + "X-Echo: yes" + eol + "Connection: close" + eol + eol + body;
    let w = writeAll(sh, s2b(res));
    sh.close();
    if w < 0 {
        return 0 - 3;
    }
    return 0;
}

fn serveThree(lh: Int): Int {
    let a = serveOne(lh);
    if a != 0 {
        return a;
    }
    let b = serveOne(lh);
    if b != 0 {
        return b;
    }
    return serveOne(lh);
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let base = "http://127.0.0.1:" + port.toString();
let srv = Thread.spawn((): Int => serveThree(listener.handle));
let r1: Response = await fetch(base + "/hello");
println!(r1.status);
println!(r1.text());
println!((r1.headers.get("content-type") ?? ""));
println!((r1.headers.get("content-length") ?? ""));
println!((r1.headers.get("x-echo") ?? ""));
let r2: Response = await fetch(base + "/missing");
println!(r2.status);
println!(r2.text());
let r3: Response = await fetch(base + "/chunked");
println!(r3.status);
println!(r3.text());
let done = srv.join().unwrap();
println!(done);
listener.close();
"#;

#[test]
fn fetch_parses_status_headers_and_bodies() {
    expect_backends(
        "fetch",
        MOCK_AND_FETCH,
        "200\nHello, World!\ntext/plain\n13\nyes\n404\nmissing\n200\nHello World\n0\n",
    );
}

const MOCK_AND_JSON: &str = r#"import { TcpStream, TcpListener } from "@std/net";
import { fetch, Response } from "@std/web";
import { ByteBuffer } from "@std/bytes";
import { JSON } from "@std/json";
import { Map } from "@std/collections";

fn s2b(s: String): Array<Int> {
    let out: Array<Int> = [];
    let i = 0;
    while i < s.length() {
        out.push(s.charCodeAt(i));
        i = i + 1;
    }
    return out;
}

fn b2s(data: Array<Int>): String {
    return ByteBuffer.fromArray(data).readString(0, data.length());
}

fn readReq(sh: TcpStream): String {
    let buf: Array<Int> = [];
    let done = false;
    while ! done {
        let chunk: Array<Int> = sh.read(1024).wait().unwrapOr([]);
        if chunk.length() == 0 {
            done = true;
        } else {
            let i = 0;
            while i < chunk.length() {
                buf.push(chunk[i]);
                i = i + 1;
            }
            let m = buf.length();
            if m >= 4 && buf[m - 4] == 13 && buf[m - 3] == 10 && buf[m - 2] == 13 && buf[m - 1] == 10 {
                done = true;
            }
        }
    }
    return b2s(buf);
}

fn writeAll(sh: TcpStream, data: Array<Int>): Int {
    let r = sh.write(data).wait();
    if r.isErr() {
        return 0 - 1;
    }
    return r.unwrap();
}

fn showCount(m: Map<String, Any>): Int {
    let cv = m.get("count");
    if cv != null {
        println!(cv);
        return 0;
    }
    println!("none-count");
    return 1;
}

fn serveJson(lh: Int): Int {
    let listener = new TcpListener(lh);
    let accepted = listener.accept().wait();
    if accepted.isErr() {
        return 0 - 1;
    }
    let sh: TcpStream = accepted.unwrap();
    let req = readReq(sh);
    let eol = "\u{D}\u{A}";
    let status = "200 OK";
    let body = "\{\"status\": \"ok\", \"count\": 42}";
    let framing = "Content-Length: " + body.length().toString();
    if req.startsWith("GET /api ") {
        status = "200 OK";
    } else {
        status = "404 Not Found";
        body = "missing";
        framing = "Content-Length: 7";
    }
    let res = "HTTP/1.1 " + status + eol + framing + eol + "Content-Type: application/json" + eol + "Connection: close" + eol + eol + body;
    let w = writeAll(sh, s2b(res));
    sh.close();
    if w < 0 {
        return 0 - 3;
    }
    return 0;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let base = "http://127.0.0.1:" + port.toString();
let srv = Thread.spawn((): Int => serveJson(listener.handle));
let r: Response = await fetch(base + "/api");
println!(r.status);
let m = JSON.asMap(r.json());
let sv = m.get("status");
if sv != null {
    println!(sv);
    return showCount(m);
}
println!("none-status");
return 1;
"#;

#[test]
fn fetch_response_json_decodes_body() {
    expect_backends("fetchjson", MOCK_AND_JSON, "200\nok\n42\n");
}

#[test]
fn fetch_https_passes_scheme_gate_to_networking() {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let src = format!(
        "import {{ fetch, Response }} from \"@std/web\";\n\nlet r: Response = await fetch(\"https://127.0.0.1:{port}/\");\nprintln!(r.status);\n"
    );
    let dir = fresh_dir("https");
    let out = run_backend(&dir, &src, None);
    assert!(!out.status.success(), "https to closed port must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let combined = format!("{stdout}{stderr}");
    assert!(!combined.contains("HTTPS requires TLS"), "{combined}");
    assert!(combined.contains("connect failed"), "{combined}");
}

const REDIRECT_AND_ECHO: &str = r#"import { TcpStream, TcpListener } from "@std/net";
import { fetch, Response, RequestOptions } from "@std/web";
import { ByteBuffer } from "@std/bytes";

fn s2b(s: String): Array<Int> {
    let out: Array<Int> = [];
    let i = 0;
    while i < s.length() {
        out.push(s.charCodeAt(i));
        i = i + 1;
    }
    return out;
}

fn b2s(data: Array<Int>): String {
    return ByteBuffer.fromArray(data).readString(0, data.length());
}

fn sliceArr(data: Array<Int>, start: Int, to: Int): Array<Int> {
    let out: Array<Int> = [];
    let i = start;
    while i < to && i < data.length() {
        out.push(data[i]);
        i = i + 1;
    }
    return out;
}

fn readRequest(sh: TcpStream): String {
    let buf: Array<Int> = [];
    let headEnd = -1;
    let want = -1;
    while true {
        let chunk: Array<Int> = sh.read(1024).wait().unwrapOr([]);
        if chunk.length() == 0 {
            break;
        }
        let i = 0;
        while i < chunk.length() {
            buf.push(chunk[i]);
            i = i + 1;
        }
        if headEnd == -1 {
            let m = buf.length();
            let j = 0;
            while j + 3 < m {
                if buf[j] == 13 && buf[j + 1] == 10 && buf[j + 2] == 13 && buf[j + 3] == 10 {
                    headEnd = j + 4;
                    break;
                }
                j = j + 1;
            }
            if headEnd != -1 {
                let head = b2s(sliceArr(buf, 0, headEnd));
                let at = head.indexOf("Content-Length: ");
                if at != -1 {
                    let rest = head.slice(at + 16, head.length());
                    let eol = rest.indexOf("\u{D}");
                    let numText = rest.slice(0, eol).trim();
                    want = numText.length();
                    let v = 0;
                    let k = 0;
                    while k < numText.length() {
                        v = v * 10 + (numText.charCodeAt(k) - 48);
                        k = k + 1;
                    }
                    want = v;
                } else {
                    want = 0;
                }
            }
        }
        if headEnd != -1 && want != -1 && buf.length() >= headEnd + want {
            break;
        }
    }
    return b2s(buf);
}

fn respond(sh: TcpStream, status: String, extra: String, body: String): Void {
    let eol = "\u{D}\u{A}";
    let res = "HTTP/1.1 " + status + eol + extra + "Content-Length: " + body.length().toString() + eol + "Connection: close" + eol + eol + body;
    let w: Int = sh.write(s2b(res)).wait().unwrapOr(0 - 1);
    if w < 0 {
        println!("server-write-failed");
    }
    sh.close();
}

fn serveSeven(lh: Int): Int {
    let listener = new TcpListener(lh);
    let n = 0;
    while n < 7 {
        let accepted = listener.accept().wait();
        if accepted.isErr() {
            return 0 - 1;
        }
        let sh: TcpStream = accepted.unwrap();
        let req = readRequest(sh);
        if req.startsWith("GET /old ") {
            respond(sh, "302 Found", "Location: /new" + "\u{D}\u{A}", "");
        } else if req.startsWith("GET /new ") {
            respond(sh, "200 OK", "", "new-body");
        } else if req.startsWith("POST /submit ") {
            respond(sh, "303 See Other", "Location: /landed" + "\u{D}\u{A}", "");
        } else if req.startsWith("GET /landed ") {
            respond(sh, "200 OK", "", "landed-ok");
        } else if req.startsWith("POST /echo ") {
            let cut = req.indexOf("\u{D}\u{A}\u{D}\u{A}");
            let body = req.slice(cut + 4, req.length());
            respond(sh, "200 OK", "", body + "|" + body.length().toString());
        } else {
            respond(sh, "404 Not Found", "", "unexpected:" + req);
        }
        n = n + 1;
    }
    return 0;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let base = "http://127.0.0.1:" + port.toString();
let srv = Thread.spawn((): Int => serveSeven(listener.handle));

let follow = new RequestOptions();
follow.redirect = "follow";
let r1: Response = await fetch(base + "/old", follow);
println!(r1.status);
println!(r1.text());
println!(r1.redirected);
println!(r1.url.endsWith("/new"));

let manual = new RequestOptions();
let r2: Response = await fetch(base + "/old", manual);
println!(r2.status);
println!(r2.headers.get("location") ?? "");
println!(r2.redirected);

let errOpts = new RequestOptions();
errOpts.redirect = "error";
let blockedWr = Promise.withResolvers<String>();
fetch(base + "/old", errOpts).attach((r: Response): Void => {
    blockedWr.resolve("fetched:" + r.status.toString());
}, (e: String): Void => {
    blockedWr.resolve(e);
});
let blocked: String = await blockedWr.promise;
println!(blocked);

let post = new RequestOptions("POST");
post.body = "payload";
post.redirect = "follow";
let r3: Response = await fetch(base + "/submit", post);
println!(r3.status);
println!(r3.text());
println!(r3.redirected);

let echo = new RequestOptions("POST");
echo.bodyBytes = ByteBuffer.fromString("raw-bytes");
echo.headers.set("Content-Type", "application/octet-stream");
let r4: Response = await fetch(base + "/echo", echo);
println!(r4.status);
println!(r4.text());

let done = srv.join().unwrap();
println!(done);
listener.close();
"#;

#[test]
fn fetch_redirect_modes_and_body_bytes() {
    expect_backends(
        "redirect",
        REDIRECT_AND_ECHO,
        "200\nnew-body\ntrue\ntrue\n302\n/new\nfalse\nfetch: redirect blocked\n200\nlanded-ok\ntrue\n200\nraw-bytes|9\n0\n",
    );
}

const ABORT_MID_FLIGHT: &str = r#"import { TcpStream, TcpListener } from "@std/net";
import { fetch, Response, RequestOptions, AbortController } from "@std/web";
import { AtomicInt, Thread } from "@std/sync";
import { ByteBuffer } from "@std/bytes";

fn s2b(s: String): Array<Int> {
    let out: Array<Int> = [];
    let i = 0;
    while i < s.length() {
        out.push(s.charCodeAt(i));
        i = i + 1;
    }
    return out;
}

fn readHead(sh: TcpStream): String {
    let buf: Array<Int> = [];
    while true {
        let chunk: Array<Int> = sh.read(1024).wait().unwrapOr([]);
        if chunk.length() == 0 {
            break;
        }
        let i = 0;
        while i < chunk.length() {
            buf.push(chunk[i]);
            i = i + 1;
        }
        let m = buf.length();
        if m >= 4 && buf[m - 4] == 13 && buf[m - 3] == 10 && buf[m - 2] == 13 && buf[m - 1] == 10 {
            break;
        }
    }
    return ByteBuffer.fromArray(buf).readString(0, buf.length());
}

fn servePartial(lh: Int, flag: AtomicInt): Int {
    let listener = new TcpListener(lh);
    let accepted = listener.accept().wait();
    if accepted.isErr() {
        return 0 - 1;
    }
    let sh: TcpStream = accepted.unwrap();
    let req = readHead(sh);
    if !req.startsWith("GET /slow ") {
        sh.close();
        return 0 - 2;
    }
    let eol = "\u{D}\u{A}";
    let res = "HTTP/1.1 200 OK" + eol + "Content-Length: 10" + eol + eol + "hi";
    let w: Int = sh.write(s2b(res)).wait().unwrapOr(0 - 1);
    if w < 0 {
        sh.close();
        return 0 - 3;
    }
    flag.set(1);
    while true {
        let r = sh.read(256).wait();
        if r.isErr() {
            break;
        }
        let chunk: Array<Int> = r.unwrap();
        if chunk.length() == 0 {
            break;
        }
    }
    sh.close();
    return 7;
}

fn abortWhenReady(ctrl: AbortController, flag: AtomicInt): Int {
    let spins = 0;
    while flag.get() == 0 && spins < 500000000 {
        spins = spins + 1;
    }
    ctrl.abort("client gone");
    return 3;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let base = "http://127.0.0.1:" + port.toString();
let flag = AtomicInt.byId(97531);
flag.set(0);
let controller = new AbortController();
let srv = Thread.spawn((): Int => servePartial(listener.handle, flag));
let ab = Thread.spawn((): Int => abortWhenReady(controller, flag));
let opts = new RequestOptions();
opts.signal = controller.signal;
let fetchWr = Promise.withResolvers<String>();
fetch(base + "/slow", opts).attach((r: Response): Void => {
    fetchWr.resolve("fetched:" + r.status.toString());
}, (e: String): Void => {
    fetchWr.resolve(e);
});
let fetchErr: String = await fetchWr.promise;
println!(fetchErr);
let srvDone = srv.join().unwrap();
println!(srvDone);
let abDone = ab.join().unwrap();
println!(abDone);
listener.close();
"#;

#[test]
fn fetch_abort_mid_flight_rejects_with_reason() {
    expect_backends("abortflight", ABORT_MID_FLIGHT, "client gone\n7\n3\n");
}

const FETCH_STREAM_GATED: &str = r#"import { TcpStream, TcpListener } from "@std/net";
import { fetchStream, Response, ByteStream } from "@std/web";
import { AtomicInt, Thread } from "@std/sync";
import { ByteBuffer } from "@std/bytes";

fn s2b(s: String): Array<Int> {
    return ByteBuffer.fromString(s).toArray();
}

fn readHeadOnly(sh: TcpStream): String {
    let buf: Array<Int> = [];
    while true {
        let chunk: Array<Int> = sh.read(1024).wait().unwrapOr([]);
        if chunk.length() == 0 {
            break;
        }
        let i = 0;
        while i < chunk.length() {
            buf.push(chunk[i]);
            i = i + 1;
        }
        let m = buf.length();
        if m >= 4 && buf[m - 4] == 13 && buf[m - 3] == 10 && buf[m - 2] == 13 && buf[m - 1] == 10 {
            break;
        }
    }
    return ByteBuffer.fromArray(buf).readString(0, buf.length());
}

fn serveGated(lh: Int, gate: AtomicInt, stage: AtomicInt): Int {
    let listener = new TcpListener(lh);
    let accepted = listener.accept().wait();
    if accepted.isErr() {
        return 0 - 1;
    }
    let sh: TcpStream = accepted.unwrap();
    let req = readHeadOnly(sh);
    if !req.startsWith("GET /gated ") {
        sh.close();
        return 0 - 2;
    }
    let eol = "\u{D}\u{A}";
    let head = "HTTP/1.1 200 OK" + eol + "Transfer-Encoding: chunked" + eol + "Content-Type: text/plain" + eol + eol;
    let w1: Int = sh.write(s2b(head + "5" + eol + "Hello" + eol)).wait().unwrapOr(0 - 1);
    if w1 < 0 {
        sh.close();
        return 0 - 3;
    }
    stage.set(1);
    let spins = 0;
    while gate.get() == 0 && spins < 500000000 {
        spins = spins + 1;
    }
    if gate.get() == 0 {
        sh.close();
        return 0 - 4;
    }
    let w2: Int = sh.write(s2b("6" + eol + " World" + eol + "0" + eol + eol)).wait().unwrapOr(0 - 1);
    sh.close();
    if w2 < 0 {
        return 0 - 5;
    }
    return 7;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let base = "http://127.0.0.1:" + port.toString();
let gate = AtomicInt.byId(86420);
gate.set(0);
let stage = AtomicInt.byId(86421);
stage.set(0);
let srv = Thread.spawn((): Int => serveGated(listener.handle, gate, stage));
let r: Response = await fetchStream(base + "/gated");
println!(r.status);
println!((r.headers.get("content-type") ?? ""));
println!(r.bodyStream() != null);
let spins = 0;
while stage.get() == 0 && spins < 500000000 {
    spins = spins + 1;
}
println!("stage", stage.get());
let s: ByteStream? = r.bodyStream();
let firstText = "";
if s != null {
    let stream: ByteStream = s;
    let first: ByteBuffer = await stream.read();
    firstText = first.readString(0, first.length());
    println!("first", firstText);
    gate.set(1);
    let rest: String = await stream.text();
    println!("rest", rest);
}
let srvDone = srv.join().unwrap();
println!("srv", srvDone);
listener.close();
"#;

#[test]
fn fetch_stream_headers_first_then_gated_body() {
    expect_backends("fetchstream", FETCH_STREAM_GATED, "200\ntext/plain\ntrue\nstage 1\nfirst Hello\nrest  World\nsrv 7\n");
}

const FETCH_STREAM_REDIRECTS: &str = r#"import { TcpStream, TcpListener } from "@std/net";
import { fetchStream, Response, RequestOptions } from "@std/web";
import { ByteBuffer } from "@std/bytes";

fn s2b(s: String): Array<Int> {
    return ByteBuffer.fromString(s).toArray();
}

fn readReq(sh: TcpStream): String {
    let buf: Array<Int> = [];
    while true {
        let chunk: Array<Int> = sh.read(1024).wait().unwrapOr([]);
        if chunk.length() == 0 {
            break;
        }
        let i = 0;
        while i < chunk.length() {
            buf.push(chunk[i]);
            i = i + 1;
        }
        let m = buf.length();
        if m >= 4 && buf[m - 4] == 13 && buf[m - 3] == 10 && buf[m - 2] == 13 && buf[m - 1] == 10 {
            break;
        }
    }
    return ByteBuffer.fromArray(buf).readString(0, buf.length());
}

fn serveThree(lh: Int): Int {
    let listener = new TcpListener(lh);
    let n = 0;
    while n < 3 {
        let accepted = listener.accept().wait();
        if accepted.isErr() {
            return 0 - 1;
        }
        let sh: TcpStream = accepted.unwrap();
        let req = readReq(sh);
        let eol = "\u{D}\u{A}";
        if req.startsWith("GET /new ") {
            let res = "HTTP/1.1 200 OK" + eol + "Content-Length: 8" + eol + "Connection: close" + eol + eol + "new-body";
            sh.write(s2b(res)).wait();
        } else {
            let res = "HTTP/1.1 302 Found" + eol + "Location: /new" + eol + "Content-Length: 0" + eol + "Connection: close" + eol + eol;
            sh.write(s2b(res)).wait();
        }
        sh.close();
        n = n + 1;
    }
    return 0;
}

let listener = TcpListener.bind("127.0.0.1", 0);
let port = listener.port();
let base = "http://127.0.0.1:" + port.toString();
let srv = Thread.spawn((): Int => serveThree(listener.handle));
let manual: Response = await fetchStream(base + "/old");
println!(manual.status);
println!((manual.headers.get("location") ?? ""));
println!(await manual.textAsync());
let followOpts = new RequestOptions();
followOpts.redirect = "follow";
let followed: Response = await fetchStream(base + "/old", followOpts);
println!(followed.status);
println!(followed.redirected);
println!(await followed.textAsync());
let done = srv.join().unwrap();
println!(done);
listener.close();
"#;

#[test]
fn fetch_stream_redirect_manual_and_follow() {
    expect_backends("fetchstreamredir", FETCH_STREAM_REDIRECTS, "302\n/new\n\n200\ntrue\nnew-body\n0\n");
}
