use std::process::Command;

fn resolve_src(src: &str, tag: &str) -> (lir::instr::Module, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("webserver-{tag}"));
    let main = dir.join("main.rnx");
    std::fs::write(&main, src).unwrap();
    let g = frontend::modules::ModuleGraph::build(&main).unwrap_or_else(|e| panic!("{e}"));
    let mut m = g.resolve().unwrap_or_else(|e| panic!("{e}"));
    let d = frontend::desugar::desugar(&mut m);
    assert!(d.is_empty(), "{d:?}");
    let c = frontend::semantic::check_with_files(&m, &frontend::modules::merged_decl_files(&g));
    assert!(c.iter().all(|x| x.code.is_warning()), "{c:?}");
    let mut out = lir::lower::lower(&m).unwrap_or_else(|e| panic!("{e}"));
    lir::opt::optimize_lir(&mut out, 1, "Main");
    let v = lir::verify::verify(&out);
    assert!(v.is_empty(), "{v:?}");
    (out, dir)
}

fn check_all_backends(src: &str, want: i64, want_out: &[String], tag: &str) {
    let (module, dir) = resolve_src(src, tag);
    let leaked: &'static lir::instr::Module = Box::leak(Box::new(module));
    let mut machine = runtime::machine::Machine::new(leaked);
    let r = machine.call("Main", vec![]).unwrap_or_else(|e| panic!("interpreter {tag}: {e:?}"));
    match r {
        runtime::value::Value::Int(v) if v == want => {}
        other => panic!("interpreter {tag}: {other:?}"),
    }
    let got = machine.output.concat();
    let want_out: Vec<String> = want_out.to_vec();
    assert_eq!(got, want_out.join("\n") + if want_out.is_empty() { "" } else { "\n" }, "interpreter {tag} stdout");

    let mut jit = cranelift::jit::Jit::compile(leaked).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jit.call("Main", &[]).unwrap(), want, "cranelift {tag}");
    assert_eq!(llvm::codegen::execute(leaked, "Main").unwrap(), want, "llvm {tag}");

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let build = std::process::Command::new(rnx)
        .arg("build")
        .arg(dir.join("main.rnx"))
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bin = String::from_utf8_lossy(&build.stdout).lines().rev().find_map(|l| l.strip_prefix("artifact: ")).map(|s| s.trim().trim_end_matches(" (fresh)").to_string()).expect("build prints artifact path");
    let run = std::process::Command::new(&bin).output().unwrap();
    assert_eq!(run.status.code().unwrap(), want as i32, "aot {tag} exit");
    let suffix = if want_out.is_empty() { "" } else { "\n" };
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        want_out.join("\n") + suffix,
        "aot {tag} stdout"
    );
}

fn fresh_dir(tag: &str) -> crate::scratch::Scratch {
    crate::scratch::dir(&format!("webserver-sock-{tag}"))
}

fn run_backend(dir: &std::path::Path, src: &str, backend: Option<&str>) -> std::process::Output {
    let prog = dir.join("main.rnx");
    std::fs::write(&prog, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rnx"));
    cmd.arg("run").env("NO_COLOR", "1");
    if let Some(b) = backend {
        cmd.arg("--backend").arg(b);
    }
    cmd.arg(&prog);
    cmd.output().unwrap()
}

fn expect_backends(tag: &str, src: &str, want: &str) {
    for (label, backend) in [
        ("interpreter", Some("interpreter")),
        ("cranelift", Some("cranelift")),
        ("llvm", Some("llvm")),
    ] {
        let dir = fresh_dir(&format!("{tag}-{label}"));
        let out = run_backend(&dir, src, backend);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{tag} {label} failed: {stderr}");
        assert_eq!(stdout, want, "{tag} {label} stdout mismatch");
    }
}

const PARSER_PRELUDE: &str = r#"import { HttpRequestParser, ParseResult, ParseState, ServerOptions } from "@std/webserver";
import { ByteBuffer } from "@std/bytes";
import { ByteStream } from "@std/web";

fn feedText(p: HttpRequestParser, wire: String): ParseResult {
    let b = ByteBuffer.fromString(wire);
    return p.feed(b, 0, b.length());
}
"#;

#[test]
fn parser_content_length_incremental_and_pipeline() {
    check_all_backends(
        &format!(
            r#"{PARSER_PRELUDE}
fn Main(): Int {{
    let eol = "\u{{D}}\u{{A}}";
    let p = new HttpRequestParser();
    let head = "POST /echo HTTP/1.1" + eol + "Host: example.test" + eol + "Content-Length: 5" + eol + eol;
    let wire = head + "hello";

    let early = p.feed(ByteBuffer.fromString(wire.slice(0, 12)), 0, 12);
    assert(early.state == ParseState.NeedMore, "partial head needs more");
    let mid = p.feed(ByteBuffer.fromString(wire.slice(12, head.length())), 0, head.length() - 12);
    assert(mid.state == ParseState.NeedMore, "complete head without body needs more");
    let rest = wire.slice(head.length(), wire.length());
    let done = p.feed(ByteBuffer.fromString(rest), 0, rest.length());
    assert(done.state == ParseState.Done, "done after body");
    assert(done.keepAlive, "http11 default keep alive");
    assert(!done.http10, "http11 not http10");
    let req = done.request;
    assert(req != null, "request present");
    if req != null {{
        assert(req.method == "POST", "method");
        assert(req.url.pathname() == "/echo", "pathname");
        assert(req.url.hostname() == "example.test", "host header in url");
        assert((req.headers.get("content-length") ?? "") == "5", "cl header kept");
        assert(req.body == "hello", "body text");
    }}

    let p2 = new HttpRequestParser();
    let two = wire + "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol;
    let first = feedText(p2, two);
    assert(first.state == ParseState.Done, "pipeline first done");
    assert(p2.hasBuffered(), "pipeline bytes buffered");
    assert(p2.phase() == 1, "phase head for buffered pipeline");
    p2.beginRequest(null);
    let second = p2.feed(ByteBuffer.allocate(0), 0, 0);
    assert(second.state == ParseState.Done, "pipeline second done");
    let req2 = second.request;
    assert(req2 != null, "second request present");
    if req2 != null {{
        assert(req2.method == "GET", "second method");
        assert(req2.url.pathname() == "/ping", "second path");
    }}

    let p10 = new HttpRequestParser();
    let r10 = feedText(p10, "GET /x HTTP/1.0" + eol + eol);
    assert(r10.state == ParseState.Done && r10.http10 && !r10.keepAlive, "http10 closes by default");
    let p10k = new HttpRequestParser();
    let r10k = feedText(p10k, "GET /x HTTP/1.0" + eol + "Connection: keep-alive" + eol + eol);
    assert(r10k.state == ParseState.Done && r10k.keepAlive, "http10 keep-alive token");
    let p11c = new HttpRequestParser();
    let r11c = feedText(p11c, "GET /x HTTP/1.1" + eol + "Host: x" + eol + "Connection: close" + eol + eol);
    assert(r11c.state == ParseState.Done && !r11c.keepAlive, "http11 close token");

    let pDrop = new HttpRequestParser();
    let dropOpts = new ServerOptions();
    dropOpts.keepAlive = false;
    let pNoKa = new HttpRequestParser(dropOpts);
    let rNoKa = feedText(pNoKa, "GET /x HTTP/1.1" + eol + "Host: x" + eol + eol);
    assert(rNoKa.state == ParseState.Done && !rNoKa.keepAlive, "options keepAlive false");

    let pAbs = new HttpRequestParser();
    let rAbs = feedText(pAbs, "GET http://ex.com/a?x=1 HTTP/1.1" + eol + eol);
    assert(rAbs.state == ParseState.Done, "absolute form done");
    let reqAbs = rAbs.request;
    assert(reqAbs != null, "absolute request present");
    if reqAbs != null {{
        assert(reqAbs.url.pathname() == "/a", "absolute pathname");
        assert(reqAbs.url.hostname() == "ex.com", "absolute host");
    }}

    let pBin = new HttpRequestParser();
    let binHead = feedText(pBin, "POST /bin HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 4" + eol + eol);
    assert(binHead.state == ParseState.NeedMore, "binary head needs body");
    let binDone = pBin.feed(ByteBuffer.fromArray([0, 255, 1, 2]), 0, 4);
    assert(binDone.state == ParseState.Done, "binary done");
    let reqBin = binDone.request;
    assert(reqBin != null, "binary request present");
    if reqBin != null {{
        let raw = reqBin.raw;
        assert(raw != null, "raw bytes present");
        if raw != null {{
            assert(raw.length() == 4, "raw length");
            assert(raw.readUInt8(1) == 255, "raw byte exact");
        }}
    }}
    return 0;
}}
"#
        ),
        0,
        &[],
        "parser-cl",
    );
}

#[test]
fn parser_chunked_expect_upgrade_and_errors() {
    check_all_backends(
        &format!(
            r#"{PARSER_PRELUDE}
fn phaseIsBodyCheck(p: HttpRequestParser): Bool {{
    return p.phase() == 2;
}}

fn Main(): Int {{
    let eol = "\u{{D}}\u{{A}}";

    let p = new HttpRequestParser();
    let head = "POST /c HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol;
    assert(feedText(p, head + "3").state == ParseState.NeedMore, "chunk size split needs more");
    assert(feedText(p, eol + "ab").state == ParseState.NeedMore, "chunk data split needs more");
    assert(feedText(p, "c" + eol).state == ParseState.NeedMore, "chunk eol consumed");
    assert(phaseIsBodyCheck(p), "phase body in chunks");
    assert(feedText(p, "2;ext=1" + eol + "de" + eol + "0" + eol + "X-Trailer: v" + eol + eol).state == ParseState.Done, "chunked done");
    assert(feedText(new HttpRequestParser(), "POST /c HTTP/1.1").state == ParseState.NeedMore, "fresh parser needs more");

    let pChunkedBody = new HttpRequestParser();
    feedText(pChunkedBody, head + "3" + eol + "ab");
    let fin = feedText(pChunkedBody, "c" + eol + "0" + eol + eol);
    assert(fin.state == ParseState.Done, "chunked body done");
    let reqC = fin.request;
    assert(reqC != null, "chunked request present");
    if reqC != null {{
        assert(reqC.body == "abc", "chunked body joined");
    }}

    let pExp = new HttpRequestParser();
    let expHead = "POST /e HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 3" + eol + "Expect: 100-continue" + eol + eol;
    let want = feedText(pExp, expHead);
    assert(want.state == ParseState.WantContinue, "expect asks continue");
    let afterExp = feedText(pExp, "hey");
    assert(afterExp.state == ParseState.Done, "done after continue body");
    let reqE = afterExp.request;
    assert(reqE != null, "expect request present");
    if reqE != null {{
        assert(reqE.body == "hey", "expect body");
    }}

    let pExp2 = new HttpRequestParser();
    let doneInline = feedText(pExp2, expHead + "hey");
    assert(doneInline.state == ParseState.Done, "body already here skips continue");

    let pUp = new HttpRequestParser();
    let up = feedText(pUp, "GET /ws HTTP/1.1" + eol + "Host: x" + eol + "Upgrade: websocket" + eol + "Connection: Upgrade" + eol + eol);
    assert(up.state == ParseState.Done && up.isUpgrade, "upgrade flagged");
    assert(up.upgradeProtocol == "websocket", "upgrade protocol value");

    let pDup = new HttpRequestParser();
    let dup = feedText(pDup, "POST /d HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 5" + eol + "Content-Length: 5" + eol + eol + "hello");
    assert(dup.state == ParseState.Done, "identical duplicate cl ok");
    let pList = new HttpRequestParser();
    let listed = feedText(pList, "POST /d HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 5, 5" + eol + eol + "hello");
    assert(listed.state == ParseState.Done, "identical cl list ok");

    let cases: Array<Array<String>> = [
        ["GET  HTTP/1.1" + eol + eol, "400"],
        ["GET /x HTTP/2.0" + eol + eol, "505"],
        ["GET /x XYZ" + eol + eol, "400"],
        ["GET /x HTTP/1.1" + eol + "BadLine" + eol + eol, "400"],
        ["GET /x HTTP/1.1" + eol + "X-A : 1" + eol + eol, "400"],
        ["GET /x HTTP/1.1" + eol + "X-A: 1" + eol + " 2" + eol + eol, "400"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 3" + eol + "Transfer-Encoding: chunked" + eol + eol, "400"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 5, 6" + eol + eol + "hello", "400"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: abc" + eol + eol, "400"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: gzip" + eol + eol, "400"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: gzip, chunked" + eol + eol, "501"],
        ["GET /x HTTP/1.1" + eol + "Host: a" + eol + "Host: b" + eol + eol, "400"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 3" + eol + "Expect: banana" + eol + eol, "417"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol + "zz" + eol + "abc" + eol, "400"],
        ["POST /x HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol + "3" + eol + "abcX", "400"]
    ];
    let ci = 0;
    while ci < cases.length() {{
        let wire: String = cases[ci][0];
        let wantStatus: String = cases[ci][1];
        let cp = new HttpRequestParser();
        let cr = feedText(cp, wire);
        assert(cr.state == ParseState.Error, "case " + ci.toString() + " is error");
        assert(cr.errorStatus.toString() == wantStatus, "case " + ci.toString() + " status " + wantStatus);
        ci = ci + 1;
    }}

    let smallBody = new ServerOptions();
    smallBody.maxBodyBytes = 4;
    let p413 = new HttpRequestParser(smallBody);
    let r413 = feedText(p413, "POST /x HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 5" + eol + eol + "hello");
    assert(r413.state == ParseState.Error && r413.errorStatus == 413, "oversize cl is 413");

    let p413c = new HttpRequestParser(smallBody);
    let r413c = feedText(p413c, "POST /x HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol + "5" + eol + "hello" + eol);
    assert(r413c.state == ParseState.Error && r413c.errorStatus == 413, "oversize chunk is 413");

    let smallHead = new ServerOptions();
    smallHead.maxHeadBytes = 16;
    let p431 = new HttpRequestParser(smallHead);
    let r431 = feedText(p431, "GET /ping HTTP/1.1" + eol + "Host: x" + eol);
    assert(r431.state == ParseState.Error && r431.errorStatus == 431, "oversize head is 431");
    return 0;
}}
"#
        ),
        0,
        &[],
        "parser-chunked",
    );
}

#[test]
fn parser_repeated_request_cache_isolated() {
    let src = format!(
        "{}{}",
        PARSER_PRELUDE,
        r#"
fn Main(): Int {
    let eol = "\u{D}\u{A}";
    let wire = "GET /same?a=1 HTTP/1.1" + eol + "Host: example.test" + eol + "X-Test: one" + eol + eol;
    let p = new HttpRequestParser();
    let r1 = feedText(p, wire);
    assert(r1.state == ParseState.Done, "first identical request done");
    let req1 = r1.request;
    assert(req1 != null, "first request present");
    if req1 != null {
        assert(req1.url.pathname() == "/same", "first path");
        assert(req1.url.search() == "?a=1", "first query");
    }
    p.beginRequest(null);
    let r2 = feedText(p, wire);
    assert(r2.state == ParseState.Done, "second identical request done");
    let req2 = r2.request;
    assert(req2 != null, "second request present");
    if req1 != null && req2 != null {
        assert(req1 != req2, "cached request object must be fresh");
        assert(req2.url.pathname() == "/same", "second path");
        assert(req2.url.search() == "?a=1", "second query");
        assert((req2.headers.get("x-test") ?? "") == "one", "second header");
        req1.headers.set("X-New", "v");
        req1.url.setPathname("/changed");
        assert(req2.headers.get("x-new") == null, "headers are per request");
        assert(req2.url.pathname() == "/same", "url is per request");
    }
    p.beginRequest(null);
    let other = feedText(p, "GET /other HTTP/1.1" + eol + "Host: example.test" + eol + eol);
    assert(other.state == ParseState.Done, "different request done");
    let req3 = other.request;
    if req3 != null {
        assert(req3.url.pathname() == "/other", "different path");
    }
    let capped = new HttpRequestParser();
    assert(feedText(capped, wire).state == ParseState.Done, "capped first done");
    capped.options.maxHeadBytes = 8;
    capped.beginRequest(null);
    let cappedResult = feedText(capped, wire);
    assert(cappedResult.state == ParseState.Error && cappedResult.errorStatus == 431, "cap still enforced");
    return 0;
}
"#
    );
    check_all_backends(&src, 0, &[], "parser-repeat-cache");
}

#[test]
fn parser_streaming_body_head_done_and_errors() {
    check_all_backends(
        &format!(
            r#"{PARSER_PRELUDE}
fn errOfBuf(r: Result<ByteBuffer, String>): String {{
    switch r {{
    case .Ok(c):
        return "";
    case .Err(e):
        return e as String;
    }}
    return "";
}}
fn streamOpts(): ServerOptions {{
    let o = new ServerOptions();
    o.streamRequestBodies = true;
    return o;
}}
fn Main(): Int {{
    let eol = "\u{{D}}\u{{A}}";
    let opts = streamOpts();
    let p = new HttpRequestParser(opts);
    let head = "POST /echo HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 5" + eol + eol;
    let r1 = feedText(p, head);
    assert(r1.state == ParseState.HeadDone, "head done first");
    assert(!p.bodyComplete() && !p.bodyFailed(), "body pending at head");
    assert(p.phase() == 2, "phase body while streaming");
    let req = r1.request;
    assert(req != null, "streaming request present");
    if req != null {{
        assert(req.body == "", "body field empty while streaming");
        let s = req.bodyStream();
        let firstRead: Promise<ByteBuffer> = s.read();
        assert(firstRead.settled() == false, "first read parks");
        let r2 = feedText(p, "he");
        assert(r2.state == ParseState.NeedMore && !p.bodyComplete(), "partial body needs more");
        let firstChunk: ByteBuffer = firstRead.wait().unwrap();
        assert(firstChunk.readString(0, firstChunk.length()) == "he", "first chunk delivered live");
        let restRead: Promise<ByteBuffer> = s.read();
        let r3 = feedText(p, "llo");
        assert(r3.state == ParseState.NeedMore && p.bodyComplete(), "complete after final bytes");
        assert(p.phase() == 0, "phase between requests after stream body");
        let restChunk: ByteBuffer = restRead.wait().unwrap();
        assert(restChunk.readString(0, restChunk.length()) == "llo", "second chunk delivered");
        let eofChunk: ByteBuffer = s.read().wait().unwrap();
        assert(eofChunk.length() == 0, "empty at end of stream");
    }}
    let p2 = new HttpRequestParser(streamOpts());
    let chead = "POST /c HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol;
    let cr1 = feedText(p2, chead + "3" + eol + "abc" + eol);
    assert(cr1.state == ParseState.HeadDone, "chunked head done");
    let creq = cr1.request;
    assert(creq != null, "chunked streaming request present");
    if creq != null {{
        let cs = creq.bodyStream();
        let cRead: Promise<ByteBuffer> = cs.read();
        let cFirst: ByteBuffer = cRead.wait().unwrap();
        assert(cFirst.readString(0, cFirst.length()) == "abc", "chunked piece streamed");
    }}
    let cr2 = feedText(p2, "2" + eol + "de" + eol + "0" + eol + eol);
    assert(cr2.state == ParseState.NeedMore && p2.bodyComplete(), "chunked stream complete");
    if creq != null {{
        let cs2 = creq.bodyStream();
        let cRest: ByteBuffer = cs2.read().wait().unwrap();
        assert(cRest.readString(0, cRest.length()) == "de", "second chunk streamed");
        let eofChunk2: ByteBuffer = cs2.read().wait().unwrap();
        assert(eofChunk2.length() == 0, "chunked stream eof");
    }}
    let p3 = new HttpRequestParser(streamOpts());
    let expHead = "POST /e HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 3" + eol + "Expect: 100-continue" + eol + eol;
    let er = feedText(p3, expHead);
    assert(er.state == ParseState.HeadDone, "expect head done in streaming");
    assert(p3.takeInterim(), "interim due in streaming mode");
    assert(!p3.takeInterim(), "interim only once");
    let smallOpts = streamOpts();
    smallOpts.maxBodyBytes = 4;
    let p4 = new HttpRequestParser(smallOpts);
    let capHead = "POST /big HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol;
    let capR1 = feedText(p4, capHead);
    assert(capR1.state == ParseState.HeadDone, "cap head done");
    let capReq = capR1.request;
    assert(capReq != null, "cap request present");
    let capStream: ByteStream = capReq?.bodyStream() ?? ByteStream.empty();
    let capRead: Promise<ByteBuffer> = capStream.read();
    let capErr = feedText(p4, "5" + eol + "hello" + eol);
    assert(capErr.state == ParseState.Error && capErr.errorStatus == 413, "oversize chunk is 413");
    assert(p4.bodyFailed() && !p4.bodyComplete(), "body failed after cap");
    let capReadRes: Result<ByteBuffer, String> = capRead.wait();
    assert(errOfBuf(capReadRes) != "", "read rejects after cap failure");
    let p5 = new HttpRequestParser(streamOpts());
    let cancelHead = feedText(p5, "POST /x HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 9" + eol + eol);
    assert(cancelHead.state == ParseState.HeadDone, "cancel head done");
    p5.cancelBody("transport gone");
    assert(p5.bodyFailed(), "cancelBody marks failed");
    let p6 = new HttpRequestParser(streamOpts());
    let getDone = feedText(p6, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
    assert(getDone.state == ParseState.HeadDone && p6.bodyComplete(), "empty body completes at head");
    let getReq = getDone.request;
    assert(getReq != null, "empty streaming request present");
    if getReq != null {{
        let emptyChunk: ByteBuffer = getReq.bodyStream().read().wait().unwrap();
        assert(emptyChunk.length() == 0, "empty stream eof");
    }}
    return 0;
}}
"#
        ),
        0,
        &[],
        "parser-streaming",
    );
}

const SERIALIZE_PRELUDE: &str = r#"import { serializeResponse, ChunkedEncoder, chunkFrame } from "@std/webserver";
import { ByteBuffer } from "@std/bytes";
import { Headers, Response } from "@std/web";

fn wireText(b: ByteBuffer): String {
    return b.readString(0, b.length());
}
"#;

#[test]
fn serializer_framing_and_chunked_encoder() {
    check_all_backends(
        &format!(
            r#"{SERIALIZE_PRELUDE}
fn Main(): Int {{
    let eol = "\u{{D}}\u{{A}}";
    let plain = wireText(serializeResponse(new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong"), true));
    assert(plain == "HTTP/1.1 200 OK" + eol + "content-type: text/plain" + eol + "Content-Length: 4" + eol + eol + "pong", "plain cl framing");

    let closed = wireText(serializeResponse(new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong"), false));
    assert(closed.indexOf("Connection: close" + eol) != -1, "close header when not keep alive");

    let ten = wireText(serializeResponse(new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong"), true, false, false, true));
    assert(ten.indexOf("Connection: keep-alive" + eol) != -1, "http10 keep-alive header");
    assert(ten.indexOf("Connection: close") == -1, "http10 no close header");

    let headOnly = wireText(serializeResponse(new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong"), true, true));
    assert(headOnly.indexOf("Content-Length: 4") != -1, "head response keeps cl");
    assert(headOnly.indexOf("pong") == -1, "head response has no body bytes");
    assert(headOnly.endsWith(eol + eol), "head response ends at blank line");

    let noContent = wireText(serializeResponse(new Response(204, "No Content", new Headers(), ""), true));
    assert(noContent == "HTTP/1.1 204 No Content" + eol + eol, "204 has no cl and no body");

    let notMod = wireText(serializeResponse(new Response(304, "", new Headers(), "ignored"), true));
    assert(notMod.startsWith("HTTP/1.1 304 Not Modified"), "304 reason from table");
    assert(notMod.indexOf("Content-Length: 7") != -1, "304 keeps would-be cl");
    assert(notMod.indexOf("ignored") == -1, "304 has no body bytes");

    let chunked = wireText(serializeResponse(new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "hello"), true, false, true));
    assert(chunked == "HTTP/1.1 200 OK" + eol + "content-type: text/plain" + eol + "Transfer-Encoding: chunked" + eol + eol + "5" + eol + "hello" + eol + "0" + eol + eol, "chunked framing");

    let spoof = new Response(200, "", Headers.fromPairs([["Content-Length", "999"], ["Transfer-Encoding", "identity"], ["Connection", "keep-alive"], ["X-A", "1"]]), "hi");
    let spoofWire = wireText(serializeResponse(spoof, false));
    assert(spoofWire.indexOf("Content-Length: 2") != -1, "handler cl recomputed");
    assert(spoofWire.indexOf("999") == -1, "handler cl dropped");
    assert(spoofWire.indexOf("identity") == -1, "handler te dropped");
    assert(spoofWire.indexOf("x-a: 1") != -1, "custom header kept with stored name");

    let inject = new Response(200, "", Headers.fromPairs([["X-Good", "a" + eol + "X-Bad: 1"]]), "hi");
    let injectWire = wireText(serializeResponse(inject, true));
    assert(injectWire.indexOf("X-Bad") == -1, "crlf header value skipped");

    let enc = new ChunkedEncoder();
    let framed = wireText(enc.encode(ByteBuffer.fromString("hello"), 1, 3));
    assert(framed == "3" + eol + "ell" + eol, "encoder frame window");
    assert(wireText(enc.finish()) == "0" + eol + eol, "terminal chunk");
    assert(enc.finish().length() == 0, "second finish empty");
    assert(enc.encode(ByteBuffer.fromString("x"), 0, 1).length() == 0, "encode after finish empty");

    let one = wireText(chunkFrame(ByteBuffer.fromString("hello"), 0, 5));
    assert(one == "5" + eol + "hello" + eol, "chunkFrame helper");
    return 0;
}}
"#
        ),
        0,
        &[],
        "serializer",
    );
}

#[test]
fn serializer_stream_framing_modes() {
    check_all_backends(
        &format!(
            r#"import {{ serializeResponse, serializeResponseStream }} from "@std/webserver";
import {{ ByteBuffer }} from "@std/bytes";
import {{ ByteStream, ByteSink, Headers, Response }} from "@std/web";

fn wireText(b: ByteBuffer): String {{
    return b.readString(0, b.length());
}}
fn errOfBuf(r: Result<ByteBuffer, String>): String {{
    switch r {{
    case .Ok(c):
        return "";
    case .Err(e):
        return e as String;
    }}
    return "";
}}
fn twoChunkStream(): ByteStream {{
    let src: ByteStream = new ByteStream(4);
    let sink: ByteSink = src.sink();
    sink.write(ByteBuffer.fromString("ab"));
    sink.write(ByteBuffer.fromString("cde"));
    sink.close();
    return src;
}}
fn Main(): Int {{
    let eol = "\u{{D}}\u{{A}}";
    let chunked: ByteBuffer = serializeResponseStream(Response.stream(twoChunkStream()), true).wait().unwrap();
    assert(wireText(chunked) == "HTTP/1.1 200 OK" + eol + "Transfer-Encoding: chunked" + eol + eol + "2" + eol + "ab" + eol + "3" + eol + "cde" + eol + "0" + eol + eol, "stream chunked framing");
    let clHeaders = Headers.fromPairs([["Content-Length", "5"]]);
    let clWire: ByteBuffer = serializeResponseStream(Response.stream(twoChunkStream(), clHeaders), true).wait().unwrap();
    assert(wireText(clWire) == "HTTP/1.1 200 OK" + eol + "Content-Length: 5" + eol + eol + "abcde", "stream cl framing");
    let shortHeaders = Headers.fromPairs([["Content-Length", "9"]]);
    let shortRes: Result<ByteBuffer, String> = serializeResponseStream(Response.stream(twoChunkStream(), shortHeaders), true).wait();
    assert(errOfBuf(shortRes) != "", "short stream against cl fails");
    let longHeaders = Headers.fromPairs([["Content-Length", "4"]]);
    let longRes: Result<ByteBuffer, String> = serializeResponseStream(Response.stream(twoChunkStream(), longHeaders), true).wait();
    assert(errOfBuf(longRes) != "", "long stream against cl fails");
    let ten: ByteBuffer = serializeResponseStream(Response.stream(twoChunkStream()), true, false, false, true).wait().unwrap();
    assert(wireText(ten) == "HTTP/1.1 200 OK" + eol + "Connection: close" + eol + eol + "abcde", "http10 close delimited");
    let tenChunkedReq = wireText(serializeResponse(new Response(200, "OK", new Headers(), "pong"), true, false, true, true));
    assert(tenChunkedReq.indexOf("Transfer-Encoding") == -1 && tenChunkedReq.indexOf("Content-Length: 4") != -1, "http10 materialized chunked falls back to cl");
    let headRes: ByteBuffer = serializeResponseStream(Response.stream(twoChunkStream(), Headers.fromPairs([["Content-Length", "5"]])), true, true).wait().unwrap();
    assert(wireText(headRes) == "HTTP/1.1 200 OK" + eol + "Content-Length: 5" + eol + eol, "head stream carries cl only");
    let noContentSrc: ByteStream = twoChunkStream();
    let nc: ByteBuffer = serializeResponseStream(Response.stream(noContentSrc, null, 204), true).wait().unwrap();
    assert(wireText(nc) == "HTTP/1.1 204 No Content" + eol + eol, "204 stream carries no body");
    assert(noContentSrc.cancelled(), "no-body stream is cancelled not drained");
    let mat: ByteBuffer = serializeResponseStream(new Response(200, "OK", new Headers(), "pong"), true).wait().unwrap();
    assert(wireText(mat).indexOf("pong") != -1, "materialized delegates");
    let badHeaders = Headers.fromPairs([["Content-Length", "banana"]]);
    let badWire: ByteBuffer = serializeResponseStream(Response.stream(ByteStream.fromString("xy"), badHeaders), true).wait().unwrap();
    assert(wireText(badWire).indexOf("Transfer-Encoding: chunked") != -1, "invalid handler cl falls back to chunked");
    return 0;
}}
"#
        ),
        0,
        &[],
        "serializer-stream",
    );
}

const HANDLER_PRELUDE: &str = r#"import { invokeHandler } from "@std/webserver";
import { Headers, Request, Response } from "@std/web";

async fn greet(req: Request): Promise<Response> {
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "hi " + req.url.pathname());
}

async fn boom(req: Request): Promise<Response> {
    if req.url.pathname() == "/boom" {
        throw "kaboom";
    }
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "fine");
}
"#;

#[test]
fn handler_contract_throwing_and_rejecting() {
    let src = &format!(
            r#"{HANDLER_PRELUDE}
fn Main(): Int {{
    let viaInvoke: Response = invokeHandler((req: Request): Promise<Response> => greet(req), new Request("GET", "/ada")).wait().unwrap();
    assert(viaInvoke.status == 200, "invoke ok status");
    assert(viaInvoke.text() == "hi /ada", "invoke ok body");

    let viaBoom: Response = invokeHandler((req: Request): Promise<Response> => boom(req), new Request("GET", "/boom")).wait().unwrap();
    assert(viaBoom.status == 500, "rejecting handler is 500");
    assert(viaBoom.text() == "", "rejecting handler empty body");

    let viaFine: Response = invokeHandler((req: Request): Promise<Response> => boom(req), new Request("GET", "/fine")).wait().unwrap();
    assert(viaFine.status == 200 && viaFine.text() == "fine", "non-throwing path still ok");
    return 0;
}}
"#
        );
    check_all_backends(src, 0, &[], "handler-contract");
}

const SOCK_HELPERS: &str = r#"import { TcpStream } from "@std/net";
import { ByteBuffer } from "@std/bytes";

fn bufLen(b: ByteBuffer): Int {
    return b.length();
}

async fn awaitIntOr(p: Promise<Int>, fallback: Int): Promise<Int> {
    let wr = Promise.withResolvers<Int>();
    p.attach((v: Int): Void => wr.resolve(v), (e: String): Void => wr.resolve(fallback));
    let out = await wr.promise;
    return out;
}

fn contentLengthOf(head: String, limit: Int): Int {
    let at = head.indexOf("Content-Length: ");
    if at == -1 {
        at = head.indexOf("content-length: ");
    }
    if at == -1 {
        return -1;
    }
    let start = at + 16;
    let v = 0;
    let i = start;
    while i < limit {
        let c = head.charCodeAt(i);
        if c < 48 || c > 57 {
            break;
        }
        v = v * 10 + (c - 48);
        i = i + 1;
    }
    return v;
}

async fn readResponse(s: TcpStream): Promise<String> {
    let sep = "\u{D}\u{A}\u{D}\u{A}";
    let acc: String = "";
    let total = 0;
    let buf: ByteBuffer = ByteBuffer.allocate(4096);
    let done = false;
    while !done {
        let n = await awaitIntOr(s.readInto(buf, 0, 4096, 5000), -1);
        if n <= 0 {
            done = true;
        } else {
            acc = acc + buf.readString(0, n);
            total = total + n;
            let headEnd = acc.indexOf(sep);
            if headEnd != -1 {
                let cl = contentLengthOf(acc.slice(0, headEnd), headEnd);
                if cl >= 0 && total >= headEnd + 4 + cl {
                    acc = acc.slice(0, headEnd + 4 + cl);
                    done = true;
                }
                if acc.indexOf("Transfer-Encoding: chunked") != -1 && acc.endsWith("0" + sep) {
                    done = true;
                }
            }
        }
    }
    return acc;
}

async fn readHead(s: TcpStream): Promise<String> {
    let sep = "\u{D}\u{A}\u{D}\u{A}";
    let acc: String = "";
    let buf: ByteBuffer = ByteBuffer.allocate(4096);
    let done = false;
    while !done {
        let n = await awaitIntOr(s.readInto(buf, 0, 4096, 5000), -1);
        if n <= 0 {
            done = true;
        } else {
            acc = acc + buf.readString(0, n);
            if acc.indexOf(sep) != -1 {
                done = true;
            }
        }
    }
    return acc;
}

async fn writeText(s: TcpStream, text: String): Int {
    let b: ByteBuffer = ByteBuffer.fromString(text);
    let n = await awaitIntOr(s.writeBuf(b, 0, bufLen(b)), -1);
    return n;
}

fn has(hay: String, needle: String): Bool {
    return hay.indexOf(needle) != -1;
}
"#;

#[test]
fn socket_keepalive_echo_errors_and_shutdown() {
    let src = format!(
        r#"import {{ Server }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    if req.url.pathname() == "/ping" {{
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    }}
    if req.url.pathname() == "/echo" {{
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), req.body);
    }}
    return new Response(404, "Not Found", new Headers(), "");
}}

let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();
println!("port", port > 0);

let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r1 = await readResponse(c);
println!("r1", has(r1, "200"), has(r1, "pong"), has(r1, "Content-Length: 4"));

let c2: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c2, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r2 = await readResponse(c2);
println!("r2 concurrent", has(r2, "pong"));
println!("conns", server.connectionCount());

await writeText(c, "POST /echo HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 5" + eol + eol + "hello");
let r3 = await readResponse(c);
println!("r3 echo", has(r3, "hello"));

await writeText(c, "POST /echo HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol + "3" + eol + "abc" + eol + "2;ext=1" + eol + "de" + eol + "0" + eol + eol);
let r4 = await readResponse(c);
println!("r4 chunked", has(r4, "abcde"));

await writeText(c, "POST /echo HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 3" + eol + "Expect: 100-continue" + eol + eol);
let interim = await readHead(c);
println!("interim", has(interim, "100"));
await writeText(c, "hey");
let r6 = await readResponse(c);
println!("r6 continue", has(r6, "hey"));

await writeText(c, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + "Connection: close" + eol + eol);
let r7 = await readResponse(c);
println!("r7 close", has(r7, "Connection: close"), has(r7, "pong"));
let bufE: ByteBuffer = ByteBuffer.allocate(64);
let eofN = await awaitIntOr(c.readInto(bufE, 0, 64, 5000), -9);
println!("r7 eof", eofN == 0);
c.close();
c2.close();

let c3: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c3, "BADREQUEST" + eol + eol);
let r8 = await readResponse(c3);
println!("r8 malformed", has(r8, "400"), has(r8, "Connection: close"));
let eofN3 = await awaitIntOr(c3.readInto(bufE, 0, 64, 5000), -9);
println!("r8 eof", eofN3 == 0);
c3.close();

server.shutdown();
await served;
println!("served", server.isShutdown(), server.connectionCount());
"#
    );
    expect_backends(
        "sock-main",
        &src,
        "port true\nr1 true true true\nr2 concurrent true\nconns 2\nr3 echo true\nr4 chunked true\ninterim true\nr6 continue true\nr7 close true true\nr7 eof true\nr8 malformed true true\nr8 eof true\nserved true 0\n",
    );
}

#[test]
fn socket_async_handler_rejection_and_head_timeout() {
    let src = format!(
        r#"import {{ Server, ServerOptions }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    if req.url.pathname() == "/boom" {{
        throw "async-kaboom";
    }}
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "ok " + req.url.pathname());
}}

let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();

let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c, "GET /a HTTP/1.1" + eol + "Host: x" + eol + eol);
let r1 = await readResponse(c);
println!("a1", has(r1, "ok /a"));
await writeText(c, "GET /boom HTTP/1.1" + eol + "Host: x" + eol + eol);
let r2 = await readResponse(c);
println!("a2 boom", has(r2, "500"), has(r2, "Content-Length: 0"));
await writeText(c, "GET /b HTTP/1.1" + eol + "Host: x" + eol + eol);
let r3 = await readResponse(c);
println!("a3 reusable", has(r3, "ok /b"));
c.close();
server.shutdown();
await served;
println!("a served", server.isShutdown());

let opts = new ServerOptions();
opts.headTimeoutMs = 400;
opts.bodyTimeoutMs = 400;
opts.keepAliveTimeoutMs = 400;
opts.shutdownGraceMs = 400;
let slow = Server.listen("127.0.0.1", 0, opts);
let slowServed = slow.serve((req: Request): Promise<Response> => app(req));
let sc: TcpStream = await TcpStream.connect("127.0.0.1", slow.port());
await writeText(sc, "GET /ping HTTP/1.1" + eol + "Host: x");
let sbuf: ByteBuffer = ByteBuffer.allocate(64);
let sn = await awaitIntOr(sc.readInto(sbuf, 0, 64, 5000), -9);
println!("slow closed", sn == 0);
sc.close();
slow.shutdown();
await slowServed;
println!("slow served", slow.isShutdown());
"#
    );
    expect_backends(
        "sock-async",
        &src,
        "a1 true\na2 boom true true\na3 reusable true\na served true\nslow closed true\nslow served true\n",
    );
}

#[test]
fn socket_streamed_responses_framing_and_reuse() {
    let src = format!(
        r#"import {{ Server }} from "@std/webserver";
import {{ Headers, Request, Response, ByteStream, ByteSink }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

fn twoChunkStream(): ByteStream {{
    let src: ByteStream = new ByteStream(4);
    let sink: ByteSink = src.sink();
    sink.write(ByteBuffer.fromString("ab"));
    sink.write(ByteBuffer.fromString("cde"));
    sink.close();
    return src;
}}

async fn app(req: Request): Promise<Response> {{
    if req.url.pathname() == "/stream" {{
        return Response.stream(twoChunkStream());
    }}
    if req.url.pathname() == "/cl" {{
        return Response.stream(twoChunkStream(), Headers.fromPairs([["Content-Length", "5"]]));
    }}
    if req.url.pathname() == "/ping" {{
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    }}
    return new Response(404, "Not Found", new Headers(), "");
}}

let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();

let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c, "GET /stream HTTP/1.1" + eol + "Host: x" + eol + eol);
let r1 = await readResponse(c);
println!("s1 chunked", has(r1, "Transfer-Encoding: chunked"), has(r1, "2" + eol + "ab" + eol + "3" + eol + "cde" + eol + "0" + eol + eol));
await writeText(c, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r2 = await readResponse(c);
println!("s2 reuse after stream", has(r2, "pong"));
await writeText(c, "GET /cl HTTP/1.1" + eol + "Host: x" + eol + eol);
let r3 = await readResponse(c);
println!("s3 cl stream", has(r3, "Content-Length: 5"), has(r3, "abcde"), !has(r3, "Transfer-Encoding"));
await writeText(c, "HEAD /cl HTTP/1.1" + eol + "Host: x" + eol + eol);
let r4 = await readHead(c);
println!("s4 head cl only", has(r4, "Content-Length: 5"), !has(r4, "abcde"));
await writeText(c, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + "Connection: close" + eol + eol);
let r5 = await readResponse(c);
println!("s5 reuse after head", has(r5, "pong"));
c.close();

let c10: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c10, "GET /stream HTTP/1.0" + eol + eol);
let r10 = await readResponse(c10);
println!("s6 http10 raw", has(r10, "abcde"), !has(r10, "Transfer-Encoding"), !has(r10, "Content-Length:"), has(r10, "Connection: close"));
let bufE: ByteBuffer = ByteBuffer.allocate(64);
let eofN = await awaitIntOr(c10.readInto(bufE, 0, 64, 5000), -9);
println!("s6 eof", eofN == 0);
c10.close();

server.shutdown();
await served;
println!("s served", server.isShutdown());
"#
    );
    expect_backends(
        "sock-streamed",
        &src,
        "s1 chunked true true\ns2 reuse after stream true\ns3 cl stream true true true\ns4 head cl only true true\ns5 reuse after head true\ns6 http10 raw true true true true\ns6 eof true\ns served true\n",
    );
}

#[test]
fn socket_workers_reuseport_serve() {
    let src = format!(
        r#"import {{ Server, ServerOptions }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
}}

let opts = new ServerOptions();
opts.workers = 3;
let server = Server.listen("127.0.0.1", 0, opts);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();
println!("port ok", port > 0);

let c1: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c1, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r1 = await readResponse(c1);
println!("r1", has(r1, "pong"));
c1.close();

let c2: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c2, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r2 = await readResponse(c2);
println!("r2", has(r2, "pong"));
c2.close();

let c3: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c3, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r3 = await readResponse(c3);
println!("r3", has(r3, "pong"));
await writeText(c3, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r4 = await readResponse(c3);
println!("r4 reuse", has(r4, "pong"));
c3.close();

server.shutdown();
await served;
println!("served", server.isShutdown());
"#
    );
    expect_backends(
        "sock-workers",
        &src,
        "port ok true\nr1 true\nr2 true\nr3 true\nr4 reuse true\nserved true\n",
    );
}

#[test]
fn socket_response_wire_cache_revalidates_headers() {
    let src = format!(
        r#"import {{ Server }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";
async fn app(req: Request, sharedHeaders: Headers, sharedResponse: Response): Promise<Response> {{
    let path = req.url.pathname();
    if path == "/fresh" {{
        let h = new Headers();
        let search = req.url.search();
        h.set("X-Mode", search.slice(1, search.length()));
        return new Response(200, "OK", h, "same");
    }}
    if path == "/shared-one" {{
        return sharedResponse;
    }}
    if path == "/shared-two" {{
        sharedHeaders.valuesList[0] = "shared-two";
        return sharedResponse;
    }}
    return new Response(404, "Not Found", new Headers(), "");
}}

let sharedHeaders = Headers.fromPairs([["X-Mode", "shared-one"]]);
let sharedResponse = new Response(200, "OK", sharedHeaders, "same");
let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req, sharedHeaders, sharedResponse));
let port = server.port();
let c: TcpStream = await TcpStream.connect("127.0.0.1", port);

await writeText(c, "GET /fresh?one HTTP/1.1" + eol + "Host: x" + eol + eol);
let r1 = await readResponse(c);
await writeText(c, "GET /fresh?two HTTP/1.1" + eol + "Host: x" + eol + eol);
let r2 = await readResponse(c);
println!("fresh", has(r1, "x-mode: one"), has(r2, "x-mode: two"), !has(r2, "x-mode: one"));

await writeText(c, "GET /shared-one HTTP/1.1" + eol + "Host: x" + eol + eol);
let r3 = await readResponse(c);
await writeText(c, "GET /shared-two HTTP/1.1" + eol + "Host: x" + eol + eol);
let r4 = await readResponse(c);
println!("shared", has(r3, "x-mode: shared-one"), has(r4, "x-mode: shared-two"), !has(r4, "x-mode: shared-one"));

c.close();
server.shutdown();
await served;
println!("served", server.isShutdown());
"#
    );
    expect_backends(
        "sock-response-cache",
        &src,
        "fresh true true true\nshared true true true\nserved true\n",
    );
}

#[test]
fn socket_streaming_requests_and_early_response() {
    let src = format!(
        r#"import {{ Server, ServerOptions }} from "@std/webserver";
import {{ Headers, Request, Response, ByteStream }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    if req.url.pathname() == "/echo-text" {{
        let text: String = await req.text();
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "echo:" + text);
    }}
    if req.url.pathname() == "/early" {{
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "early");
    }}
    return new Response(404, "Not Found", new Headers(), "");
}}

let opts = new ServerOptions();
opts.streamRequestBodies = true;
let server = Server.listen("127.0.0.1", 0, opts);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();

let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c, "POST /echo-text HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 5" + eol + eol + "he");
await writeText(c, "llo");
let r1 = await readResponse(c);
println!("t1 cl streamed text", has(r1, "echo:hello"));
await writeText(c, "POST /echo-text HTTP/1.1" + eol + "Host: x" + eol + "Transfer-Encoding: chunked" + eol + eol + "3" + eol + "abc" + eol);
await writeText(c, "2" + eol + "de" + eol + "0" + eol + eol);
let r2 = await readResponse(c);
println!("t2 chunked streamed text", has(r2, "echo:abcde"));
c.close();

server.shutdown();
await served;
println!("t served", server.isShutdown());
"#
    );
    expect_backends(
        "sock-streaming-req",
        &src,
        "t1 cl streamed text true\nt2 chunked streamed text true\nt served true\n",
    );
}

#[test]
fn socket_streaming_request_early_response() {
    let src = format!(
        r#"import {{ Server, ServerOptions }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "early");
}}

let opts = new ServerOptions();
opts.streamRequestBodies = true;
let server = Server.listen("127.0.0.1", 0, opts);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();

let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c, "POST /early HTTP/1.1" + eol + "Host: x" + eol + "Content-Length: 10" + eol + eol + "abc");
let r1 = await readResponse(c);
println!("e1 early response", has(r1, "early"));
let bufE: ByteBuffer = ByteBuffer.allocate(64);
let eofN = await awaitIntOr(c.readInto(bufE, 0, 64, 5000), -9);
println!("e1 closed after early", eofN == 0);
c.close();

server.shutdown();
await served;
println!("e served", server.isShutdown());
"#
    );
    expect_backends(
        "sock-streaming-early",
        &src,
        "e1 early response true\ne1 closed after early true\ne served true\n",
    );
}

#[test]
fn net_status_helpers_resolve_status_without_rejecting() {
    let src = r#"import { TcpListener, TcpStream } from "@std/net";
import { ByteBuffer } from "@std/bytes";

async fn work(): Promise<Int> {
    let listener = TcpListener.bind("127.0.0.1", 0);
    let client: TcpStream = await TcpStream.connect("127.0.0.1", listener.port());
    let serverSock: TcpStream = await listener.accept();
    let buf: ByteBuffer = ByteBuffer.allocate(64);
    let emptyWrite: Int = await serverSock.writeBufStatus(buf, 0, 0);
    println!("empty-write", emptyWrite);
    let timedOut: Int = await client.readIntoStatus(buf, 0, 64, 40);
    println!("timeout", timedOut);
    let badBounds: Int = await client.readIntoStatus(buf, 60, 64, 40);
    println!("bounds", badBounds);
    let badWrite: Int = await serverSock.writeBufStatus(buf, 60, 64);
    println!("write-bounds", badWrite);
    let wire = ByteBuffer.fromString("hello");
    let sent: Int = await serverSock.writeBufStatus(wire, 0, wire.length());
    let got: Int = await client.readIntoStatus(buf, 0, 64, 5000);
    println!("roundtrip", sent, got, buf.readString(0, got));
    client.close();
    let afterCloseRead: Int = await client.readIntoStatus(buf, 0, 64, 40);
    println!("closed-read", afterCloseRead);
    let afterCloseWrite: Int = await client.writeBufStatus(wire, 0, 5);
    println!("closed-write", afterCloseWrite);
    serverSock.close();
    listener.close();
    return 0;
}

fn Main(): Int {
    println!(work().wait().unwrapOr(-1));
    return 0;
}
"#;
    expect_backends(
        "net-status",
        &src,
        "empty-write 0\ntimeout -3\nbounds -1\nwrite-bounds -1\nroundtrip 5 5 hello\nclosed-read -1\nclosed-write -1\n0\n",
    );
}

#[test]
fn socket_many_connections_middle_close_keeps_last_serving() {
    let src = format!(
        r#"import {{ Server }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
}}

let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();

let clients: Array<TcpStream> = [];
let ci = 0;
while ci < 12 {{
    let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
    await writeText(c, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
    let tagged = await readResponse(c);
    if has(tagged, "pong") {{
        clients.push(c);
    }}
    ci = ci + 1;
}}
println!("opened", clients.length(), server.connectionCount());

let last: TcpStream = clients[11];
await writeText(clients[3], "GET /ping HTTP/1.1" + eol + "Host: x" + eol + "Connection: close" + eol + eol);
let midResp = await readResponse(clients[3]);
println!("mid-closed", has(midResp, "Connection: close"));
let polls = 0;
let dropped = false;
while polls < 60 && !dropped {{
    await writeText(last, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
    let probe = await readResponse(last);
    if server.connectionCount() == 11 {{
        dropped = true;
    }}
    polls = polls + 1;
}}
println!("after-middle-close", server.connectionCount());

await writeText(last, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let again = await readResponse(last);
println!("last-still-serves", has(again, "pong"));
await writeText(last, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let again2 = await readResponse(last);
println!("last-reuse", has(again2, "pong"));

let k = 0;
while k < clients.length() {{
    clients[k].close();
    k = k + 1;
}}
server.shutdown();
await served;
println!("served", server.isShutdown(), server.connectionCount());
"#
    );
    expect_backends(
        "sock-many",
        &src,
        "opened 12 12\nmid-closed true\nafter-middle-close 11\nlast-still-serves true\nlast-reuse true\nserved true 0\n",
    );
}

#[test]
fn write_response_nonstreaming_loop_retains_no_objects_native() {
    let src = r#"import { writeResponse } from "@std/webserver";
import { Response, Headers } from "@std/web";
import { TcpListener, TcpStream } from "@std/net";
import { ByteBuffer } from "@std/bytes";
import { liveCount } from "@std/testing";

async fn sockPart(): Promise<Int> {
    let listener = TcpListener.bind("127.0.0.1", 0);
    let client: TcpStream = await TcpStream.connect("127.0.0.1", listener.port());
    let serverSock: TcpStream = await listener.accept();
    let buf: ByteBuffer = ByteBuffer.allocate(4096);
    let res: Response = new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    let warm: Bool = await writeResponse(serverSock, res, true);
    let n0: Int = await client.readIntoStatus(buf, 0, 4096, 5000);
    let before = liveCount();
    let i = 0;
    let okCount = 0;
    while i < 100 {
        let reusable: Bool = await writeResponse(serverSock, res, true);
        if reusable {
            okCount = okCount + 1;
        }
        let n: Int = await client.readIntoStatus(buf, 0, 4096, 5000);
        i = i + 1;
    }
    println!(warm, n0, okCount, liveCount() - before);
    client.close();
    serverSock.close();
    listener.close();
    return 0;
}

fn Main(): Int {
    println!(sockPart().wait().unwrapOr(-1));
    return 0;
}
"#;
    for (label, backend) in [("cranelift", "cranelift"), ("llvm", "llvm")] {
        let dir = fresh_dir(&format!("write-resp-loop-{label}"));
        let out = run_backend(&dir, src, Some(backend));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "write-resp-loop {label} failed: {stderr}");
        assert_eq!(stdout, "true 68 100 0\n0\n", "write-resp-loop {label} stdout mismatch");
    }
}

#[test]
fn socket_keepalive_20000_sequential_requests_one_connection() {
    let src = format!(
        r#"import {{ Server }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
}}

let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();
let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
let reqText = "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol;
let ok = 0;
let i = 0;
while i < 20000 {{
    await writeText(c, reqText);
    let r = await readResponse(c);
    if has(r, "200") && has(r, "pong") {{
        ok = ok + 1;
    }}
    i = i + 1;
}}
println!("ok", ok);
c.close();
server.shutdown();
await served;
println!("served", server.isShutdown(), server.connectionCount());
"#
    );
    expect_backends(
        "sock-keepalive-20k",
        &src,
        "ok 20000\nserved true 0\n",
    );
}

#[test]
fn socket_idle_fin_removes_connection() {
    let src = format!(
        r#"import {{ Server, ServerOptions }} from "@std/webserver";
import {{ Headers, Request, Response }} from "@std/web";

{SOCK_HELPERS}
let eol = "\u{{D}}\u{{A}}";

async fn app(req: Request): Promise<Response> {{
    return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
}}

async fn sleep10(): Promise<Int> {{
    let n = await awaitIntOr(Promise.timeout<Int>(10), 0);
    return n;
}}

let opts = new ServerOptions();
opts.maxConnections = 1;
opts.keepAliveTimeoutMs = 60000;
let server = Server.listen("127.0.0.1", 0, opts);
let served = server.serve((req: Request): Promise<Response> => app(req));
let port = server.port();

let c: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r1 = await readResponse(c);
println!("r1", has(r1, "pong"));
c.close();
let tries = 0;
while server.connectionCount() != 0 && tries < 300 {{
    await sleep10();
    tries = tries + 1;
}}
println!("removed-after-request-fin", server.connectionCount() == 0);

let c2: TcpStream = await TcpStream.connect("127.0.0.1", port);
let tries2 = 0;
while server.connectionCount() != 1 && tries2 < 300 {{
    await sleep10();
    tries2 = tries2 + 1;
}}
println!("accepted-idle", server.connectionCount() == 1);
c2.close();
let tries3 = 0;
while server.connectionCount() != 0 && tries3 < 300 {{
    await sleep10();
    tries3 = tries3 + 1;
}}
println!("removed-after-idle-fin", server.connectionCount() == 0);

let c3: TcpStream = await TcpStream.connect("127.0.0.1", port);
await writeText(c3, "GET /ping HTTP/1.1" + eol + "Host: x" + eol + eol);
let r3 = await readResponse(c3);
println!("still-serves", has(r3, "pong"));
c3.close();
server.shutdown();
await served;
println!("served", server.isShutdown(), server.connectionCount());
"#
    );
    expect_backends(
        "sock-idle-fin",
        &src,
        "r1 true\nremoved-after-request-fin true\naccepted-idle true\nremoved-after-idle-fin true\nstill-serves true\nserved true 0\n",
    );
}
