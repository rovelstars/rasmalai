fn resolve_src(src: &str, tag: &str) -> (lir::instr::Module, crate::scratch::Scratch) {
    let dir = crate::scratch::dir(&format!("web-{tag}"));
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

const PRELUDE: &str = "import { URL, Headers, URLSearchParams, HttpStatus, statusCode, statusReason, statusFromCode, encodeComponent, decodeComponent, isSuccess, isClientError, isServerError, parseAcceptHeader, negotiateContentType, mediaTypeAccepted } from \"@std/web\";\n";

#[test]
fn status_codes_round_trip() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        assert(statusCode(HttpStatus.Ok) == 200, \"ok\");\n\
        assert(statusCode(HttpStatus.NotFound) == 404, \"not found\");\n\
        assert(statusCode(HttpStatus.GatewayTimeout) == 504, \"timeout\");\n\
        assert(statusReason(HttpStatus.Ok) == \"OK\", \"reason ok\");\n\
        assert(statusReason(HttpStatus.NotFound) == \"Not Found\", \"reason 404\");\n\
        assert((statusCode(statusFromCode(201) ?? HttpStatus.Ok)) == 201, \"from 201\");\n\
        assert(statusFromCode(999) == null, \"unknown none\");\n\
        assert(isSuccess(200) && isSuccess(204) && !isSuccess(404), \"success\");\n\
        assert(isClientError(404) && !isClientError(200), \"client\");\n\
        assert(isServerError(503) && !isServerError(302), \"server\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "status",
    );
}

#[test]
fn headers_case_insensitive_crud() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let h = new Headers();\n\
        assert(h.len() == 0, \"empty\");\n\
        h.set(\"Content-Type\", \"text/plain\");\n\
        assert((h.get(\"content-type\") ?? \"\") == \"text/plain\", \"lower\");\n\
        assert((h.get(\"CONTENT-TYPE\") ?? \"\") == \"text/plain\", \"upper\");\n\
        assert(h.has(\"Content-Type\"), \"has\");\n\
        h.set(\"Content-Type\", \"text/html\");\n\
        assert(h.len() == 1, \"overwrite keeps one\");\n\
        assert((h.get(\"content-type\") ?? \"\") == \"text/html\", \"overwritten\");\n\
        assert(h.delete(\"CONTENT-type\"), \"delete\");\n\
        assert(!h.has(\"content-type\"), \"gone\");\n\
        assert(!h.delete(\"content-type\"), \"delete missing\");\n\
        let m = Headers.fromPairs([[\"X-A\", \"1\"], [\"X-B\", \"2\"], [\"short\"]]);\n\
        assert(m.len() == 2, \"pairs skip short\");\n\
        assert(m.keys().length() == 2, \"keys\");\n\
        assert(m.values()[1] == \"2\", \"values\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "headers",
    );
}

#[test]
fn headers_multi_value_append_entries_iteration() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let h = new Headers();\n\
        h.append(\"X-Tag\", \"a\");\n\
        h.append(\"x-tag\", \"b\");\n\
        h.set(\"Content-Type\", \"text/plain\");\n\
        assert(h.len() == 3, \"len counts entries\");\n\
        assert(h.keys().join(\",\") == \"x-tag,content-type\", \"keys unique first order\");\n\
        assert(h.values().join(\"|\") == \"a, b|text/plain\", \"values joined per key\");\n\
        assert((h.get(\"X-TAG\") ?? \"\") == \"a, b\", \"get joins values\");\n\
        assert(h.getAll(\"x-tag\").join(\",\") == \"a,b\", \"getAll separate\");\n\
        assert(h.getAll(\"missing\").length() == 0, \"getAll missing empty\");\n\
        let es = h.entries();\n\
        assert(es.length() == 3 && es[0][0] == \"x-tag\" && es[1][1] == \"b\" && es[2][0] == \"content-type\", \"entries pairs\");\n\
        es[0][1] = \"mutated\";\n\
        assert((h.getAll(\"x-tag\")[0]) == \"a\", \"entries are copies\");\n\
        let seen: Array<String> = [];\n\
        for pair in h {{\n\
        seen.push(pair[0] + \"=\" + pair[1]);\n\
        }}\n\
        assert(seen.join(\";\") == \"x-tag=a;x-tag=b;content-type=text/plain\", \"iteration pairs\");\n\
        h.set(\"x-tag\", \"only\");\n\
        assert(h.len() == 2 && h.getAll(\"X-Tag\").join(\",\") == \"only\", \"set replaces all values\");\n\
        assert(h.keys().join(\",\") == \"x-tag,content-type\", \"set keeps first position\");\n\
        let m = Headers.fromPairs([[\"Set-Cookie\", \"a=1\"], [\"set-cookie\", \"b=2\"], [\"X-A\", \"1\"]]);\n\
        assert(m.len() == 3 && m.getAll(\"set-cookie\").join(\",\") == \"a=1,b=2\", \"fromPairs appends\");\n\
        assert(m.delete(\"SET-cookie\"), \"delete all values\");\n\
        assert(!m.has(\"set-cookie\") && m.len() == 1, \"delete removes every entry\");\n\
        h.clear();\n\
        assert(h.len() == 0 && h.keys().length() == 0 && h.get(\"x-tag\") == null, \"clear\");\n\
        h.append(\"X-Empty\", \"\");\n\
        assert(h.get(\"x-empty\") != null && (h.get(\"x-empty\") ?? \"z\") == \"\", \"empty appended value\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "headers-multi",
    );
}

#[test]
fn content_negotiation_parse_and_pick() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let ranges = parseAcceptHeader(\"text/html;q=0.5, application/json, text/*;q=0.8, \" + \"*\" + \"/\" + \"*;q=0.1\");\n\
        assert(ranges.length() == 4, \"four ranges\");\n\
        assert(ranges[0].mediaType == \"application/json\" && ranges[0].quality == 1.0, \"quality first\");\n\
        assert(ranges[1].mediaType == \"text/*\" && ranges[1].specificity() == 1, \"wildcard second\");\n\
        assert(ranges[2].mediaType == \"text/html\" && ranges[2].qualityMilli == 500, \"exact third\");\n\
        assert(ranges[3].specificity() == 0, \"any-any last\");\n\
        let withParams = parseAcceptHeader(\"text/html;level=1;q=0.7\");\n\
        assert(withParams[0].parameters.get(\"level\") == \"1\" && withParams[0].parameters.get(\"q\") == null, \"params exclude q\");\n\
        assert(withParams[0].qualityMilli == 700, \"milli quality\");\n\
        assert(parseAcceptHeader(\"\").length() == 0, \"empty header\");\n\
        assert(parseAcceptHeader(\"bogus, text/html;q=2, */x, text/plain;q=abc\").length() == 0, \"bad entries skipped\");\n\
        assert(parseAcceptHeader(\"TEXT/HTML;Q=0.25\")[0].mediaType == \"text/html\", \"case folded\");\n\
        assert((negotiateContentType(\"\", [\"text/plain\", \"application/json\"]) ?? \"\") == \"text/plain\", \"absent accept first\");\n\
        assert((negotiateContentType(\"text/html;q=0.5, application/json\", [\"text/plain\", \"application/json\", \"text/html\"]) ?? \"\") == \"application/json\", \"highest quality\");\n\
        assert((negotiateContentType(\"text/html;q=0, */*;q=1\", [\"text/html\", \"text/plain\"]) ?? \"\") == \"text/plain\", \"q0 exact excluded\");\n\
        assert(negotiateContentType(\"text/html;q=0\", [\"text/html\"]) == null, \"only q0 gives null\");\n\
        assert(negotiateContentType(\"image/png\", [\"text/plain\"]) == null, \"no match null\");\n\
        assert(negotiateContentType(\"text/html\", []) == null, \"empty available null\");\n\
        assert((negotiateContentType(\"text/*\", [\"application/json\", \"text/plain\"]) ?? \"\") == \"text/plain\", \"type wildcard\");\n\
        assert((negotiateContentType(\"text/html;q=0.9, text/*;q=0.9\", [\"text/plain\", \"text/html\"]) ?? \"\") == \"text/html\", \"specificity breaks quality tie\");\n\
        assert((negotiateContentType(\"application/json\", [\"Application/JSON; Charset=UTF-8\"]) ?? \"\") == \"Application/JSON; Charset=UTF-8\", \"available returned as written\");\n\
        assert(mediaTypeAccepted(\"text/html\", \"text/html; charset=utf-8\"), \"accepted with params\");\n\
        assert(!mediaTypeAccepted(\"text/html;q=0, */*;q=0.5\", \"text/html\"), \"q0 not accepted\");\n\
        assert(mediaTypeAccepted(\"\", \"anything/any\"), \"empty accept accepts\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "negotiate",
    );
}

#[test]
fn url_absolute_parse() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let u = new URL(\"https://example.com:8080/a/b?x=1#frag\");\n\
        assert(u.href() == \"https://example.com:8080/a/b?x=1#frag\", \"href\");\n\
        assert(u.protocol() == \"https:\", \"protocol\");\n\
        assert(u.hostname() == \"example.com\", \"host\");\n\
        assert(u.host() == \"example.com:8080\", \"hostport\");\n\
        assert(u.port() == \"8080\", \"port\");\n\
        assert(u.pathname() == \"/a/b\", \"path\");\n\
        assert(u.search() == \"?x=1\", \"search\");\n\
        assert(u.hash() == \"#frag\", \"hash\");\n\
        assert(u.origin() == \"https://example.com:8080\", \"origin\");\n\
        let d = new URL(\"http://example.com/a\");\n\
        assert(d.href() == \"http://example.com/a\", \"no port\");\n\
        let p = new URL(\"https://example.com:443/a\");\n\
        assert(p.href() == \"https://example.com/a\", \"default port dropped\");\n\
        assert(p.host() == \"example.com\", \"host no port\");\n\
        let q = new URL(\"https://EXAMPLE.com/A\");\n\
        assert(q.hostname() == \"example.com\", \"host lowered\");\n\
        assert(q.pathname() == \"/A\", \"path case kept\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "absolute",
    );
}

#[test]
fn url_relative_resolution() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let b = \"https://example.com/a/b?x=1#frag\";\n\
        assert(new URL(\"../c?y=2\", b).href() == \"https://example.com/c?y=2\", \"dotdot\");\n\
        assert(new URL(\"/root\", b).href() == \"https://example.com/root\", \"root\");\n\
        assert(new URL(\"?z=3\", b).href() == \"https://example.com/a/b?z=3\", \"query only\");\n\
        assert(new URL(\"#n2\", b).href() == \"https://example.com/a/b?x=1#n2\", \"frag only\");\n\
        assert(new URL(\"//other.com/p\", b).href() == \"https://other.com/p\", \"protocol relative\");\n\
        assert(new URL(\"./sib\", b).href() == \"https://example.com/a/sib\", \"dot\");\n\
        assert(new URL(\"https://a.com/x\", b).href() == \"https://a.com/x\", \"absolute wins\");\n\
        let sp = new URL(\"https://h.com/p?a=1&b=2\").searchParams();\n\
        assert((sp.get(\"b\") ?? \"\") == \"2\", \"search params\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "relative",
    );
}

#[test]
fn url_mutation() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let u = new URL(\"https://example.com/a?x=1#f\");\n\
        u.setPathname(\"/b/c\");\n\
        assert(u.pathname() == \"/b/c\", \"path set\");\n\
        u.setSearch(\"?y=2\");\n\
        assert(u.search() == \"?y=2\", \"search set\");\n\
        u.setHash(\"n\");\n\
        assert(u.hash() == \"#n\", \"hash set\");\n\
        assert(u.href() == \"https://example.com/b/c?y=2#n\", \"href rebuilt\");\n\
        u.setSearch(\"\");\n\
        assert(u.search() == \"\", \"search cleared\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "mutate",
    );
}

#[test]
fn url_non_ascii_native_literals() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let u = new URL(\"http://127.0.0.1:8080/café?tag=🚀\");\n\
        assert(u.hostname() == \"127.0.0.1\", \"host\");\n\
        assert(u.port() == \"8080\", \"port\");\n\
        assert(u.pathname() == \"/café\", \"accent path\");\n\
        assert((u.searchParams().get(\"tag\") ?? \"\") == \"🚀\", \"emoji param\");\n\
        assert(u.href() == \"http://127.0.0.1:8080/café?tag=🚀\", \"href round trip\");\n\
        let e = encodeComponent(\"café 🚀\", false);\n\
        assert(e == \"caf%C3%A9%20%F0%9F%9A%80\", \"encode\");\n\
        assert(decodeComponent(e, false) == \"café 🚀\", \"decode round trip\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "unicode",
    );
}

#[test]
fn params_crud_and_encoding() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let p = new URLSearchParams(\"a=1&a=2&b=3\");\n\
        assert(p.size() == 3, \"size\");\n\
        assert((p.get(\"a\") ?? \"\") == \"1\", \"first\");\n\
        assert(p.getAll(\"a\").length() == 2, \"all\");\n\
        assert(p.get(\"missing\") == null, \"none\");\n\
        assert(p.has(\"b\") && !p.has(\"z\"), \"has\");\n\
        p.set(\"a\", \"9\");\n\
        assert(p.getAll(\"a\").length() == 1 && (p.get(\"a\") ?? \"\") == \"9\", \"set\");\n\
        p.append(\"a\", \"10\");\n\
        assert(p.getAll(\"a\").length() == 2, \"append\");\n\
        assert(p.delete(\"b\"), \"delete\");\n\
        assert(!p.has(\"b\"), \"gone\");\n\
        let q = new URLSearchParams(\"b=2&a=1&b=1\");\n\
        q.sort();\n\
        assert(q.toString() == \"a=1&b=2&b=1\", \"sorted\");\n\
        let e = new URLSearchParams();\n\
        e.append(\"q\", \"a b&c\");\n\
        assert(e.toString() == \"q=a+b%26c\", \"form encoded\");\n\
        let d = new URLSearchParams(e.toString());\n\
        assert((d.get(\"q\") ?? \"\") == \"a b&c\", \"round trip\");\n\
        let u = new URLSearchParams(\"n=%C3%A9\");\n\
        assert((u.get(\"n\") ?? \"\") == \"é\", \"utf8 decode\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "params",
    );
}

#[test]
fn params_iteration() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        let p = new URLSearchParams(\"x=1&y=2\");\n\
        let names: Array<String> = [];\n\
        let vals: Array<String> = [];\n\
        for pair in p {{\n\
        names.push(pair[0]);\n\
        vals.push(pair[1]);\n\
        }}\n\
        assert(names.length() == 2, \"iter count\");\n\
        assert(names[0] == \"x\" && vals[1] == \"2\", \"iter order\");\n\
        let e = p.entries();\n\
        assert(e.length() == 2 && e[1][0] == \"y\", \"entries\");\n\
        assert(p.keys()[0] == \"x\" && p.values()[1] == \"2\", \"keys values\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "iterate",
    );
}

#[test]
fn percent_codec_edges() {
    check_all_backends(
        &format!("{PRELUDE}fn Main(): Int {{\n\
        assert(encodeComponent(\"abc-_.~123\", false) == \"abc-_.~123\", \"unreserved\");\n\
        assert(encodeComponent(\"a b\", true) == \"a+b\", \"form space\");\n\
        assert(encodeComponent(\"a b\", false) == \"a%20b\", \"url space\");\n\
        assert(decodeComponent(\"a+b\", true) == \"a b\", \"plus\");\n\
        assert(decodeComponent(\"a+b\", false) == \"a+b\", \"plus kept\");\n\
        assert(decodeComponent(\"%41%42\", false) == \"AB\", \"hex\");\n\
        assert(decodeComponent(\"%zz\", false) == \"%zz\", \"bad passthrough\");\n\
        assert(decodeComponent(\"100%\", false) == \"100%\", \"lone percent\");\n\
        assert(decodeComponent(\"%C3%A9\", false) == \"é\", \"multibyte\");\n\
        assert(decodeComponent(\"%E2%82%AC\", false) == \"€\", \"euro\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "codec",
    );
}

const URLPATTERN_PRELUDE: &str = "import { URLPattern, Headers } from \"@std/web\";\nimport { Map } from \"@std/collections\";\n";

#[test]
fn url_pattern_captures_and_edges() {
    check_all_backends(
        &format!("{URLPATTERN_PRELUDE}fn Main(): Int {{\n\
        let p = new URLPattern(\"/users/:id/posts/:post\");\n\
        let m = p.match(\"/users/42/posts/7\");\n\
        assert(m != null, \"matched\");\n\
        if m != null {{\n\
        assert((m.get(\"id\") ?? \"\") == \"42\", \"id\");\n\
        assert((m.get(\"post\") ?? \"\") == \"7\", \"post\");\n\
        assert(m.keys().join(\",\") == \"id,post\", \"order\");\n\
        }}\n\
        assert(p.match(\"/users/42\") == null, \"short\");\n\
        assert(p.match(\"/users/42/posts/7/\") != null, \"trailing slash\");\n\
        assert(p.test(\"/users/42/posts/7\") && !p.test(\"/teams/42/posts/7\"), \"test\");\n\
        let lit = new URLPattern(\"/ping\");\n\
        let a = lit.match(\"/ping\");\n\
        let b = lit.match(\"/ping\");\n\
        assert(a != null && b != null, \"literal maps\");\n\
        if a != null && b != null {{\n\
        a.set(\"x\", \"y\");\n\
        assert(b.len() == 0 && (b.get(\"x\") ?? \"\") == \"\", \"fresh map per match\");\n\
        }}\n\
        assert(new URLPattern(\"/u/:bad-name\").match(\"/u/42\") == null, \"invalid name\");\n\
        assert(new URLPattern(\"/u/:\").match(\"/u/42\") == null, \"empty name\");\n\
        assert(new URLPattern(\"/u/:9lives_2\").test(\"/u/x\"), \"digit underscore name\");\n\
        assert(new URLPattern(\"/users/:id/x\").match(\"/users//x\") == null, \"empty capture\");\n\
        let w = new URLPattern(\"/files/*rest\");\n\
        let wm = w.match(\"/files/a/b.txt\");\n\
        assert(wm != null, \"wildcard matched\");\n\
        if wm != null {{\n\
        assert((wm.get(\"rest\") ?? \"\") == \"a/b.txt\", \"wildcard rest\");\n\
        }}\n\
        let we = w.match(\"/files\");\n\
        assert(we != null, \"wildcard empty matched\");\n\
        if we != null {{\n\
        assert((we.get(\"rest\") ?? \"x\") == \"\", \"wildcard empty\");\n\
        }}\n\
        let ws = new URLPattern(\"/files/*\").match(\"/files/a\");\n\
        assert(ws != null, \"star matched\");\n\
        if ws != null {{\n\
        assert((ws.get(\"*\") ?? \"\") == \"a\", \"wildcard star\");\n\
        }}\n\
        let mid = new URLPattern(\"/a/*/b\");\n\
        assert(mid.test(\"/a/*/b\") && !mid.test(\"/a/x/b\"), \"mid star literal\");\n\
        assert(new URLPattern(\"/\").test(\"/\") && !new URLPattern(\"/\").test(\"\"), \"root\");\n\
        assert(new URLPattern(\"\").test(\"\") && !new URLPattern(\"\").test(\"/\"), \"empty pattern\");\n\
        assert(new URLPattern(\"https://ex.com/u/:id\").test(\"/u/9\"), \"url pattern\");\n\
        let fi = new URLPattern(\"/u/:id\").match(\"https://ex.com/u/9?q=1\");\n\
        assert(fi != null, \"url input matched\");\n\
        if fi != null {{\n\
        assert((fi.get(\"id\") ?? \"\") == \"9\", \"url input\");\n\
        }}\n\
        assert(new URLPattern(\"/ping\").test(\"/ping?a=1#frag\"), \"query frag dropped\");\n\
        let d = new URLPattern(\"/:id/:id/x/:id\").match(\"/a/b/x/c\");\n\
        assert(d != null, \"dup matched\");\n\
        if d != null {{\n\
        assert((d.get(\"id\") ?? \"\") == \"c\" && d.len() == 1, \"dup overwrite\");\n\
        }}\n\
        let pc = new URLPattern(\"/u/:id\").match(\"/u/a%20b\");\n\
        assert(pc != null, \"percent matched\");\n\
        if pc != null {{\n\
        assert((pc.get(\"id\") ?? \"\") == \"a%20b\", \"percent kept\");\n\
        }}\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "pattern",
    );
}

#[test]
fn headers_missing_is_null_empty_is_value() {
    check_all_backends(
        &format!("{URLPATTERN_PRELUDE}fn Main(): Int {{\n\
        let h = new Headers();\n\
        assert(h.get(\"missing\") == null, \"missing null\");\n\
        h.set(\"X-Empty\", \"\");\n\
        assert(h.get(\"x-empty\") != null, \"empty not null\");\n\
        assert((h.get(\"x-empty\") ?? \"z\") == \"\", \"empty value\");\n\
        assert((h.get(\"X-EMPTY\") ?? \"z\") == \"\", \"upper empty\");\n\
        h.set(\"content-type\", \"text/plain\");\n\
        assert((h.get(\"Content-Type\") ?? \"\") == \"text/plain\", \"mixed\");\n\
        assert((h.get(\"CONTENT-TYPE\") ?? \"\") == \"text/plain\", \"upper\");\n\
        h.set(\"X-Mixed-CaSe\", \"1\");\n\
        assert((h.get(\"x-mixed-case\") ?? \"\") == \"1\", \"lower get\");\n\
        assert(h.has(\"X-EMPTY\") && !h.has(\"nope\"), \"has\");\n\
        assert(h.delete(\"x-empty\") && h.get(\"x-empty\") == null, \"delete then null\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "headers-null",
    );
}

const HANDLER_PRELUDE: &str = "import { Request, Response, Headers, URLPattern, lowerAscii } from \"@std/web\";\nimport { Map } from \"@std/collections\";\n";

const HANDLER_HELPERS: &str = r#"
fn textRes(body: String): Response {
    let h = new Headers();
    h.set("Content-Type", "text/plain");
    return new Response(200, "OK", h, body);
}
fn emptyRes(status: Int, reason: String, allow: String): Response {
    let h = new Headers();
    if allow != "" {
        h.set("Allow", allow);
    }
    return new Response(status, reason, h, "");
}
async fn appDispatch(req: Request): Promise<Response> {
    let path = req.url.pathname();
    let m = lowerAscii(req.method);
    let allow = "";
    let px = new URLPattern("/a/:x");
    let matched = px.match(path);
    if matched != null {
        if m == "get" {
            return textRes("getx " + (matched.get("x") ?? ""));
        }
        if m == "post" {
            return textRes("post");
        }
        allow = "GET, POST";
    }
    if path == "/a/static" {
        if m == "get" {
            return textRes("static");
        }
        if allow == "" {
            allow = "GET";
        }
    }
    let py = new URLPattern("/a/:y");
    if py.match(path) != null {
        if m == "delete" {
            return textRes("del");
        }
        if allow == "" {
            allow = "DELETE";
        } else if allow != "GET, POST, DELETE" {
            allow = allow + ", DELETE";
        }
    }
    if allow != "" {
        return emptyRes(405, "Method Not Allowed", allow);
    }
    return emptyRes(404, "Not Found", "");
}
async fn appOrder(req: Request): Promise<Response> {
    let path = req.url.pathname();
    let m = lowerAscii(req.method);
    if m == "get" && path == "/a/static" {
        return textRes("static");
    }
    if m == "get" && new URLPattern("/a/:x").match(path) != null {
        return textRes("param");
    }
    let wild = new URLPattern("/files/*rest").match(path);
    if m == "get" && wild != null {
        return textRes(wild.get("rest") ?? "none");
    }
    if m == "get" && new URLPattern("/ping").match(path) != null {
        return textRes("clean");
    }
    return emptyRes(404, "Not Found", "");
}
"#;

#[test]
fn handler_dispatch_statuses_and_allow() {
    check_all_backends(
        &format!("{HANDLER_PRELUDE}{HANDLER_HELPERS}fn Main(): Int {{\n\
        let ok: Response = appDispatch(new Request(\"get\", \"/a/42\")).wait().unwrap();\n\
        assert(ok.status == 200 && ok.text() == \"getx 42\", \"ok lowercase method\");\n\
        let del: Response = appDispatch(new Request(\"DELETE\", \"/a/static\")).wait().unwrap();\n\
        assert(del.status == 200 && del.text() == \"del\", \"lowercase registration\");\n\
        let miss: Response = appDispatch(new Request(\"GET\", \"/nope\")).wait().unwrap();\n\
        assert(miss.status == 404 && miss.text() == \"\", \"miss 404\");\n\
        assert(miss.headers.get(\"allow\") == null, \"miss no allow\");\n\
        let wrong: Response = appDispatch(new Request(\"PATCH\", \"/a/static\")).wait().unwrap();\n\
        assert(wrong.status == 405 && wrong.text() == \"\", \"wrong 405\");\n\
        assert((wrong.headers.get(\"allow\") ?? \"\") == \"GET, POST, DELETE\", \"allow order dedup\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "handler",
    );

    check_all_backends(
        &format!("{HANDLER_PRELUDE}{HANDLER_HELPERS}fn Main(): Int {{\n\
        let rstatic: Response = appOrder(new Request(\"GET\", \"/a/static\")).wait().unwrap();
        assert(rstatic.text() == \"static\", \"first wins\");\n\
        let rparam: Response = appOrder(new Request(\"GET\", \"/a/other\")).wait().unwrap();
        assert(rparam.text() == \"param\", \"param fallback\");\n\
        let rwild: Response = appOrder(new Request(\"GET\", \"/files/a/b.txt\")).wait().unwrap();
        assert(rwild.text() == \"a/b.txt\", \"wildcard\");\n\
        let rping1: Response = appOrder(new Request(\"GET\", \"/ping\")).wait().unwrap();
        assert(rping1.text() == \"clean\", \"ping first clean\");\n\
        let rping2: Response = appOrder(new Request(\"GET\", \"/ping\")).wait().unwrap();
        assert(rping2.text() == \"clean\", \"ping second clean\");\n\
        let pm = new URLPattern(\"/ping\").match(\"/ping\");\n\
        assert(pm != null && pm.len() == 0, \"fresh params per match\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "handler-order",
    );
}

const FORM_PRELUDE: &str = "import { FormData, parseCookieHeader, serializeCookie, URLSearchParams } from \"@std/web\";\n";

#[test]
fn formdata_multipart_edges() {
    check_all_backends(
        &format!("{FORM_PRELUDE}fn Main(): Int {{\n\
        let eol = \"\\u{{D}}\\u{{A}}\";\n\
        let lf = \"\\n\";\n\
        let body = \"--abc\" + eol + \"Content-Disposition: form-data; name=\\\"name\\\"\" + eol + eol + \"ada\" + eol + \"--abc\" + eol + \"Content-Disposition: form-data; name=\\\"upload\\\"; filename=\\\"a.txt\\\"\" + eol + eol + \"filebytes\" + eol + \"--abc\" + eol + \"garbage-no-blank-line\" + eol + \"--abc\" + eol + \"Content-Disposition: form-data; name=\\\"tag\\\"\" + eol + eol + \"x\" + eol + \"--abc\" + eol + \"Content-Disposition: form-data; name=\\\"tag\\\"\" + eol + eol + \"y\" + eol + \"--abc--\" + eol;\n\
        let f = FormData.parseMultipartBody(body, \"abc\");\n\
        assert(f.size() == 3, \"file and malformed parts skipped\");\n\
        assert((f.get(\"name\") ?? \"\") == \"ada\", \"name\");\n\
        assert(f.getAll(\"tag\").join(\",\") == \"x,y\", \"tag order\");\n\
        assert(f.get(\"upload\") == null, \"file part skipped\");\n\
        let lfbody = \"--abc\" + lf + \"Content-Disposition: form-data; name=\\\"name\\\"\" + lf + lf + \"ada\" + lf + \"--abc--\" + lf;\n\
        let lf2 = FormData.parseMultipartBody(lfbody, \"abc\");\n\
        assert(lf2.size() == 1 && (lf2.get(\"name\") ?? \"\") == \"ada\", \"lf body\");\n\
        let body2 = \"--b\" + eol + \"Content-Disposition: form-data; name=\\\"v\\\"\" + eol + eol + \"line1\" + eol + \"line2\" + eol + eol + \"--b--\" + eol;\n\
        let f2 = FormData.parseMultipartBody(body2, \"b\");\n\
        assert((f2.get(\"v\") ?? \"\") == \"line1\" + eol + \"line2\" + eol, \"one trailing eol stripped\");\n\
        assert(FormData.parseMultipartBody(body, \"\").size() == 0, \"empty boundary\");\n\
        assert(FormData.parseMultipartBody(\"plain text\", \"abc\").size() == 0, \"no marker\");\n\
        let f3 = FormData.parse(body, \"multipart/form-data; boundary=\\\"abc\\\"\");\n\
        assert(f3.size() == 3 && (f3.get(\"name\") ?? \"\") == \"ada\", \"parse quoted boundary\");\n\
        let g = new FormData();\n\
        let i = 0;\n\
        while i < 60 {{\n\
        g.append(\"f\" + i.toString(), \"v\".repeat(50));\n\
        i = i + 1;\n\
        }}\n\
        let rt = FormData.parseMultipartBody(g.toMultipart(\"xyz\"), \"xyz\");\n\
        assert(rt.size() == 60, \"roundtrip size\");\n\
        assert((rt.get(\"f59\") ?? \"\").length() == 50, \"roundtrip last\");\n\
        let u = FormData.parseUrlEncodedBody(\"a=1&a=2&flag&b=x+y\");\n\
        assert(u.size() == 4, \"urlencoded size\");\n\
        assert(u.getAll(\"a\").join(\",\") == \"1,2\", \"urlencoded dup\");\n\
        assert(u.get(\"flag\") != null && (u.get(\"flag\") ?? \"z\") == \"\", \"flag empty\");\n\
        assert((u.get(\"b\") ?? \"\") == \"x y\", \"plus space\");\n\
        u.append(\"c\", \"3\");\n\
        assert(u.size() == 5 && (u.get(\"c\") ?? \"\") == \"3\", \"append after parse\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "multipart",
    );
}

#[test]
fn cookie_header_edges() {
    check_all_backends(
        &format!("{FORM_PRELUDE}fn Main(): Int {{\n\
        let m = parseCookieHeader(\"session=abc; theme=dark; empty=; flag; =novalue; quoted=\\\"a b\\\"; dup=1; dup=2;  spaced  =  val  \");\n\
        assert(m.len() == 6, \"valid count\");\n\
        assert(m.keys().join(\",\") == \"session,theme,empty,quoted,dup,spaced\", \"key order\");\n\
        assert((m.get(\"empty\") ?? \"x\") == \"\", \"empty value\");\n\
        assert(m.get(\"flag\") == null, \"no equals skipped\");\n\
        assert(m.get(\"\") == null, \"empty name skipped\");\n\
        assert((m.get(\"quoted\") ?? \"\") == \"a b\", \"quoted\");\n\
        assert((m.get(\"dup\") ?? \"\") == \"2\", \"later wins\");\n\
        assert((m.get(\"spaced\") ?? \"\") == \"val\", \"trimmed\");\n\
        let t = parseCookieHeader(\"a\\t=1;\\tb=2\\t\");\n\
        assert(t.len() == 2 && (t.get(\"a\") ?? \"\") == \"1\" && (t.get(\"b\") ?? \"\") == \"2\", \"tab trim\");\n\
        let nb = parseCookieHeader(\"\\u{{A0}}nbsp=1\");\n\
        assert((nb.get(\"nbsp\") ?? \"\") == \"1\", \"nbsp trim\");\n\
        let q = parseCookieHeader(\"q=\\\"\");\n\
        assert((q.get(\"q\") ?? \"\") == \"\\\"\", \"lone quote kept\");\n\
        let e2 = parseCookieHeader(\"x=\\\"\\\"\");\n\
        assert(e2.get(\"x\") != null && (e2.get(\"x\") ?? \"z\") == \"\", \"empty quotes\");\n\
        assert(serializeCookie(\"session\", \"abc\", \"/\", \"\", true, true, \"Lax\", \"example.com\", 3600) == \"session=abc; Path=/; Domain=example.com; Max-Age=3600; HttpOnly; Secure; SameSite=Lax\", \"domain and max-age\");
        assert(serializeCookie(\"session\", \"\") == \"session=\", \"plain cookie unchanged\");
        assert(serializeCookie(\"gone\", \"\", \"/\", \"\", false, false, \"\", \"\", 0) == \"gone=; Path=/; Max-Age=0\", \"max-age zero expires\");
        assert(parseCookieHeader(\"\").len() == 0, \"empty header\");\n\
        assert(parseCookieHeader(\"   \").len() == 0, \"blank header\");\n\
        assert(parseCookieHeader(\";;;\").len() == 0, \"only separators\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "cookies",
    );
}

const URL2_PRELUDE: &str = "import { URL, removeDotSegments, decodeComponent, encodeComponent, lowerAscii, URLSearchParams } from \"@std/web\";\n";

#[test]
fn url_parser_edges() {
    check_all_backends(
        &format!("{URL2_PRELUDE}fn Main(): Int {{\n\
        let u = new URL(\"https://a.com/x#f?notquery\");\n\
        assert(u.pathname() == \"/x\" && u.search() == \"\" && u.hash() == \"#f?notquery\", \"frag holds question\");\n\
        assert(u.href() == \"https://a.com/x#f?notquery\", \"href frag\");\n\
        let mt = new URL(\"mailto:someone@example.com\");\n\
        assert(mt.protocol() == \"mailto:\" && mt.hostname() == \"\" && mt.pathname() == \"someone@example.com\", \"mailto no host\");\n\
        assert(mt.origin() == \"null\", \"mailto origin\");\n\
        let bad = new URL(\"1http://x\");\n\
        assert(bad.protocol() == \"\" && bad.pathname() == \"1http://x\", \"digit scheme rejected\");\n\
        assert(new URL(\"HTTPS://EXAMPLE.COM/Path\").href() == \"https://example.com/Path\", \"scheme host folded\");\n\
        assert(removeDotSegments(\"/a/b/../c\") == \"/a/c\", \"dotdot\");\n\
        assert(removeDotSegments(\"/a/./b/\") == \"/a/b/\", \"dot\");\n\
        assert(removeDotSegments(\"/a/../../b\") == \"/b\", \"dotdot past root\");\n\
        assert(removeDotSegments(\"/x.y/z..w\") == \"/x.y/z..w\", \"dots inside segments kept\");\n\
        assert(removeDotSegments(\"\") == \"\", \"empty path\");\n\
        assert(removeDotSegments(\"/a/b/.\") == \"/a/b/\", \"trailing dot\");\n\
        assert(removeDotSegments(\"/a/b/..\") == \"/a/\", \"trailing dotdot\");\n\
        let plain = \"abcxyz-._~09\".repeat(300);\n\
        assert(decodeComponent(plain, true) == plain, \"decode plain identity\");\n\
        assert(encodeComponent(plain, true) == plain, \"encode plain identity\");\n\
        assert(lowerAscii(plain) == plain, \"lower plain identity\");\n\
        assert(lowerAscii(\"ABCDEF\".repeat(100)) == \"abcdef\".repeat(100), \"lower upper\");\n\
        assert(decodeComponent(\"a+b%20c%zz%41%25\", true) == \"a b c%zzA%\", \"decode mixed\");\n\
        assert(encodeComponent(\"a b&c=d\", true) == \"a+b%26c%3Dd\", \"encode mixed\");\n\
        let long = new URL(\"https://example.com/\" + \"seg/\".repeat(500) + \"?a=1&b=2#frag\");\n\
        assert(long.pathname().length() == 2001, \"long pathname\");\n\
        assert(long.search() == \"?a=1&b=2\", \"long search\");\n\
        assert((long.searchParams().get(\"b\") ?? \"\") == \"2\", \"long params\");\n\
        let p = new URLSearchParams(\"?a=1&&b=2&\");\n\
        assert(p.size() == 4, \"empty pieces counted\");\n\
        assert(p.getAll(\"\").length() == 2, \"empty names\");\n\
        assert(p.toString() == \"a=1&=&b=2&=\", \"empty pieces roundtrip\");\n\
        let p2 = new URLSearchParams(\"a&b=\");\n\
        assert(p2.size() == 2 && p2.get(\"a\") != null && (p2.get(\"a\") ?? \"z\") == \"\", \"flag value empty\");\n\
        assert(new URLSearchParams(\"\").size() == 0, \"empty query\");\n\
        assert(new URLSearchParams(\"?\").size() == 0, \"bare question\");\n\
        let parts: Array<String> = [];\n\
        let i = 0;\n\
        while i < 2000 {{\n\
        parts.push(\"k\" + i.toString() + \"=v\" + i.toString());\n\
        i = i + 1;\n\
        }}\n\
        let big = new URLSearchParams(parts.join(\"&\"));\n\
        assert(big.size() == 2000, \"big query size\");\n\
        assert((big.get(\"k1999\") ?? \"\") == \"v1999\", \"big query last\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "url-edges",
    );
}

#[test]
fn url_pattern_method_and_query() {
    check_all_backends(
        &format!("{HANDLER_PRELUDE}fn Main(): Int {{\n\
        let p = new URLPattern(\"/users/:id?tab=:tab\", \"GET\");\n\
        let m = p.matchRequest(new Request(\"GET\", \"https://a.com/users/42?tab=posts\"));\n\
        assert(m != null, \"request matched\");\n\
        if m != null {{\n\
        assert((m.get(\"id\") ?? \"\") == \"42\" && (m.get(\"tab\") ?? \"\") == \"posts\", \"path and query captures\");\n\
        }}\n\
        assert(p.matchRequest(new Request(\"POST\", \"https://a.com/users/42?tab=posts\")) == null, \"method mismatch\");\n\
        assert(!p.testRequest(new Request(\"GET\", \"https://a.com/users/42\")), \"missing query param\");\n\
        assert(!p.testRequest(new Request(\"GET\", \"https://a.com/users/42?other=x\")), \"wrong query param\");\n\
        assert(p.test(\"/users/42?tab=likes\"), \"path text with query\");\n\
        assert(!p.test(\"/users/42\"), \"path text without query\");\n\
        assert(new URLPattern(\"/s?mode=full\").test(\"/s?mode=full&x=1\"), \"literal query value\");\n\
        assert(!new URLPattern(\"/s?mode=full\").test(\"/s?mode=part\"), \"literal query mismatch\");\n\
        assert(new URLPattern(\"/s?mode=full\").test(\"/s?mode=part&mode=full\"), \"literal matches any value\");\n\
        assert(new URLPattern(\"/s?flag\").test(\"/s?flag\"), \"bare flag present\");\n\
        assert(new URLPattern(\"/s?flag\").test(\"/s?flag=\"), \"bare flag empty value\");\n\
        assert(!new URLPattern(\"/s?flag\").test(\"/s?other=1\"), \"bare flag missing\");\n\
        assert(new URLPattern(\"/s?q=*\").test(\"/s?q=hello\"), \"star query present\");\n\
        assert(!new URLPattern(\"/s?q=:bad-name\").test(\"/s?q=x\"), \"invalid query capture never matches\");\n\
        let anyMethod = new URLPattern(\"/ping\");\n\
        assert(anyMethod.testRequest(new Request(\"DELETE\", \"https://a.com/ping?x=1\")), \"no method constraint\");\n\
        assert(new URLPattern(\"/ping\").match(\"/ping?x=1\") != null, \"no query spec ignores query\");\n\
        let rel = new URLPattern(\"/a/:x?y=:y\").match(\"a/9?y=2\");\n\
        assert(rel != null, \"relative input with query matched\");\n\
        if rel != null {{\n\
        assert((rel.get(\"x\") ?? \"\") == \"9\" && (rel.get(\"y\") ?? \"\") == \"2\", \"relative captures\");\n\
        }}\n\
        let full = new URLPattern(\"https://ex.com/u/:id?tab=:tab\", \"GET\").matchRequest(new Request(\"GET\", \"https://a.com/u/7?tab=posts\"));\n\
        assert(full != null, \"full url pattern with query\");\n\
        if full != null {{\n\
        assert((full.get(\"id\") ?? \"\") == \"7\" && (full.get(\"tab\") ?? \"\") == \"posts\", \"full url captures\");\n\
        }}\n\
        let enc = new URLPattern(\"/s?q=:term\").match(\"/s?q=a+b%26c\");\n\
        assert(enc != null && (enc.get(\"term\") ?? \"\") == \"a b&c\", \"query capture decoded\");\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "pattern-method-query",
    );
}

#[test]
fn pattern_range_edges() {
    check_all_backends(
        &format!("{URLPATTERN_PRELUDE}fn Main(): Int {{\n\
        let long = \"a\".repeat(40);\n\
        let lp = new URLPattern(\"/\" + long);\n\
        assert(lp.test(\"/\" + long), \"long literal hit\");\n\
        assert(!lp.test(\"/\" + \"a\".repeat(39) + \"b\"), \"long literal miss\");\n\
        let uni = new URLPattern(\"/café/:x\");\n\
        assert(uni.test(\"/café/9\"), \"unicode literal\");\n\
        let um = uni.match(\"/café/9\");\n\
        assert(um != null, \"unicode matched\");\n\
        if um != null {{\n\
        assert((um.get(\"x\") ?? \"\") == \"9\", \"unicode capture\");\n\
        }}\n\
        assert(new URLPattern(\"/a/b\").test(\"a/b\"), \"relative input\");\n\
        let rm = new URLPattern(\"/a/:x\").match(\"a/9\");\n\
        assert(rm != null, \"relative matched\");\n\
        if rm != null {{\n\
        assert((rm.get(\"x\") ?? \"\") == \"9\", \"relative capture\");\n\
        }}\n\
        assert(new URLPattern(\"/a/b\").test(\"/a/b//\"), \"double trailing slash\");\n\
        assert(new URLPattern(\"/a/b/\").test(\"/a/b\"), \"pattern trailing slash\");\n\
        let wm = new URLPattern(\"/f/*rest\").match(\"/f/a/b/c\");\n\
        assert(wm != null, \"deep wildcard matched\");\n\
        if wm != null {{\n\
        assert((wm.get(\"rest\") ?? \"\") == \"a/b/c\", \"deep wildcard rest\");\n\
        }}\n\
        return 0;\n\
        }}\n"),
        0,
        &[],
        "pattern-range",
    );
}

#[test]
fn handler_large_table() {
    let body = r#"
fn parseRouteIndex(path: String): Int {
    if !path.startsWith("/r") {
        return 0 - 1;
    }
    let trimmed = path;
    while trimmed.length() > 1 && trimmed.endsWith("/") {
        trimmed = trimmed.slice(0, trimmed.length() - 1);
    }
    let rest = trimmed.slice(2, trimmed.length());
    if rest == "" {
        return 0 - 1;
    }
    let v = 0;
    let i = 0;
    while i < rest.length() {
        let c = rest.charCodeAt(i);
        if c < 48 || c > 57 {
            return 0 - 1;
        }
        v = v * 10 + (c - 48);
        i = i + 1;
    }
    return v;
}
async fn appLarge(req: Request): Promise<Response> {
    let path = req.url.pathname();
    let idx: Int = parseRouteIndex(path);
    if idx >= 0 && idx < 300 {
        if lowerAscii(req.method) == "get" {
            return textRes("hit");
        }
        return emptyRes(405, "Method Not Allowed", "GET");
    }
    if lowerAscii(req.method) == "get" && new URLPattern("/a/:x").match(path) != null && new URLPattern("/a/:x/:y").match(path) == null {
        return textRes("one");
    }
    if lowerAscii(req.method) == "get" && new URLPattern("/a/:x/:y").match(path) != null {
        return textRes("two");
    }
    if path == "/thing" {
        let m = lowerAscii(req.method);
        if m == "get" {
            return textRes("g");
        }
        if m == "post" {
            return textRes("p");
        }
        if m == "put" {
            return textRes("u");
        }
        if m == "delete" {
            return textRes("d");
        }
        return emptyRes(405, "Method Not Allowed", "GET, POST, PUT, DELETE");
    }
    return emptyRes(404, "Not Found", "");
}
fn Main(): Int {
    let r299: Response = appLarge(new Request("GET", "/r299")).wait().unwrap();
    assert(r299.text() == "hit", "last route");
    let r0: Response = appLarge(new Request("GET", "/r0/")).wait().unwrap();
    assert(r0.text() == "hit", "trailing slash");
    let r7: Response = appLarge(new Request("GET", "https://ex.com/r7")).wait().unwrap();
    assert(r7.text() == "hit", "full url request");
    let miss: Response = appLarge(new Request("GET", "/r300")).wait().unwrap();
    assert(miss.status == 404, "miss 404");
    let wrong: Response = appLarge(new Request("POST", "/r5")).wait().unwrap();
    assert(wrong.status == 405 && (wrong.headers.get("allow") ?? "") == "GET", "wrong method allow");
    let a1: Response = appLarge(new Request("GET", "/a/1")).wait().unwrap();
    assert(a1.text() == "one", "arity one");
    let a2: Response = appLarge(new Request("GET", "/a/1/2")).wait().unwrap();
    assert(a2.text() == "two", "arity two");
    let a3: Response = appLarge(new Request("GET", "/a/1/2/3")).wait().unwrap();
    assert(a3.status == 404, "arity miss");
    let patch: Response = appLarge(new Request("PATCH", "/thing")).wait().unwrap();
    assert(patch.status == 405, "patch 405");
    assert((patch.headers.get("allow") ?? "") == "GET, POST, PUT, DELETE", "allow order");
    let thingGet: Response = appLarge(new Request("get", "/thing")).wait().unwrap();
    assert(thingGet.text() == "g", "lowercase method dispatch");
    return 0;
}
"#;
    check_all_backends(
        &format!("{HANDLER_PRELUDE}{HANDLER_HELPERS}{body}"),
        0,
        &[],
        "handler-large",
    );
}

const STREAM_PRELUDE: &str = "import { ByteStream, ByteSink, pipe, AbortController } from \"@std/web\";\nimport { ByteBuffer } from \"@std/bytes\";\n";

#[test]
fn byte_stream_bounded_queue_and_cancel() {
    let body = r#"
fn errOfBuf(r: Result<ByteBuffer, String>): String {
    switch r {
    case .Ok(c):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn errOfInt(r: Result<Int, String>): String {
    switch r {
    case .Ok(v):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn Main(): Int {
    let src: ByteStream = new ByteStream(2);
    let sink: ByteSink = src.sink();
    sink.write(ByteBuffer.fromString("one")).wait().unwrap();
    sink.write(ByteBuffer.fromString("two")).wait().unwrap();
    assert(src.buffered() == 2, "bound reached");
    let w3: Promise<Int> = sink.write(ByteBuffer.fromString("three"));
    assert(w3.settled() == false, "third write parks on the bound");
    let c1: ByteBuffer = src.read().wait().unwrap();
    assert(c1.readString(0, c1.length()) == "one", "first chunk");
    w3.wait().unwrap();
    assert(src.buffered() == 2, "third chunk queued after read");
    sink.close().wait().unwrap();
    let collected: ByteBuffer = src.collect().wait().unwrap();
    assert(collected.readString(0, 8) == "twothree", "drain after close");
    let tailChunk: ByteBuffer = src.read().wait().unwrap();
    assert(tailChunk.length() == 0, "empty at end of stream");
    let closedWrite: Result<Int, String> = sink.write(ByteBuffer.fromString("late")).wait();
    assert(errOfInt(closedWrite) == "ByteStream closed", "write after close rejects");

    let live: ByteStream = new ByteStream(4);
    let liveSink: ByteSink = live.sink();
    let pending: Promise<ByteBuffer> = live.read();
    let written: Promise<Int> = liveSink.write(ByteBuffer.fromString("wake"));
    assert(live.buffered() == 0, "pending read checkpoint");
    let woke: ByteBuffer = pending.wait().unwrap();
    assert(woke.readString(0, woke.length()) == "wake", "pending read receives chunk");
    written.wait().unwrap();
    let pr2: Promise<ByteBuffer> = live.read();
    live.cancel("reader gone");
    let cancelRes: Result<ByteBuffer, String> = pr2.wait();
    assert(errOfBuf(cancelRes) == "reader gone", "pending read rejects on cancel");
    assert(live.cancelled() == true, "cancelled flag");
    let afterCancel: Result<ByteBuffer, String> = live.read().wait();
    assert(errOfBuf(afterCancel) == "reader gone", "read after cancel rejects");
    let writeAfter: Result<Int, String> = liveSink.write(ByteBuffer.fromString("x")).wait();
    assert(errOfInt(writeAfter) == "reader gone", "write after cancel rejects");

    let empty: ByteStream = new ByteStream(2);
    let emptySink: ByteSink = empty.sink();
    emptySink.write(ByteBuffer.fromString("")).wait().unwrap();
    emptySink.close().wait().unwrap();
    let emptyChunk: ByteBuffer = empty.read().wait().unwrap();
    assert(emptyChunk.length() == 0, "empty chunk writes nothing");

    let teeSrc: ByteStream = ByteStream.fromString("both branches");
    let branches: Array<ByteStream> = teeSrc.tee();
    let branchOne: String = branches[0].text().wait().unwrap();
    assert(branchOne == "both branches", "tee branch one");
    let branchTwo: String = branches[1].text().wait().unwrap();
    assert(branchTwo == "both branches", "tee branch two");
    let teedRes: Result<ByteBuffer, String> = teeSrc.read().wait();
    assert(errOfBuf(teedRes) == "ByteStream already tee'd: read from one of its branches", "original locked after tee");

    let psrc: ByteStream = ByteStream.fromString("piped bytes here");
    let pdst: ByteStream = new ByteStream(1);
    let moved: Int = pipe(psrc, pdst.sink()).wait().unwrap();
    assert(moved == 16, "pipe byte count");
    let pipedText: String = pdst.text().wait().unwrap();
    assert(pipedText == "piped bytes here", "pipe payload");

    let controller: AbortController = new AbortController();
    controller.abort("stop now");
    let sigSrc: ByteStream = new ByteStream(2, controller.signal);
    let sigRead: Result<ByteBuffer, String> = sigSrc.read().wait();
    assert(errOfBuf(sigRead) == "stop now", "aborted signal cancels read");
    assert(sigSrc.cancelled() == true, "signal abort marks stream cancelled");

    let abortPipeSrc: ByteStream = ByteStream.fromString("never moves");
    let abortPipeDst: ByteStream = new ByteStream(2);
    let pipeCtrl: AbortController = new AbortController();
    pipeCtrl.abort("pipe halt");
    let pipeRes: Result<Int, String> = pipe(abortPipeSrc, abortPipeDst.sink(), pipeCtrl.signal).wait();
    assert(errOfInt(pipeRes) == "pipe halt", "pipe rejects on abort");
    assert(abortPipeDst.cancelled() == true, "aborted pipe cancels destination");
    return 0;
}
"#;
    check_all_backends(
        &format!("{STREAM_PRELUDE}{body}"),
        0,
        &[],
        "streams",
    );
}

#[test]
fn byte_stream_signal_wakes_parked_read() {
    let body = r#"
fn errOfBuf(r: Result<ByteBuffer, String>): String {
    switch r {
    case .Ok(c):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn Main(): Int {
    let ctrl: AbortController = new AbortController();
    let src: ByteStream = new ByteStream(2, ctrl.signal);
    let pending: Promise<ByteBuffer> = src.read();
    assert(pending.settled() == false, "read parked before abort");
    ctrl.abort("wake up");
    assert(src.cancelled(), "abort cancels stream");
    let readRes: Result<ByteBuffer, String> = pending.wait();
    assert(errOfBuf(readRes) == "wake up", "parked read rejects with abort reason");
    return 0;
}
"#;
    check_all_backends(
        &format!("{STREAM_PRELUDE}{body}"),
        0,
        &[],
        "stream-signal-read",
    );
}

#[test]
fn byte_stream_signal_wakes_parked_write() {
    let body = r#"
fn errOfInt(r: Result<Int, String>): String {
    switch r {
    case .Ok(v):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn Main(): Int {
    let ctrl: AbortController = new AbortController();
    let full: ByteStream = new ByteStream(1, ctrl.signal);
    let fsink: ByteSink = full.sink();
    fsink.write(ByteBuffer.fromString("one")).wait().unwrap();
    let parkedWrite: Promise<Int> = fsink.write(ByteBuffer.fromString("two"));
    assert(parkedWrite.settled() == false, "write parked on bound");
    ctrl.abort("writer halt");
    assert(full.cancelled(), "abort cancels full stream");
    let writeRes: Result<Int, String> = parkedWrite.wait();
    assert(errOfInt(writeRes) == "writer halt", "parked write rejects with abort reason");
    return 0;
}
"#;
    check_all_backends(
        &format!("{STREAM_PRELUDE}{body}"),
        0,
        &[],
        "stream-signal-write",
    );
}

#[test]
fn byte_stream_signal_preaborted_and_pipe() {
    let body = r#"
fn errOfBuf(r: Result<ByteBuffer, String>): String {
    switch r {
    case .Ok(c):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn errOfInt(r: Result<Int, String>): String {
    switch r {
    case .Ok(v):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn Main(): Int {
    let ctrl3: AbortController = new AbortController();
    let pre: ByteStream = new ByteStream(2, ctrl3.signal);
    ctrl3.abort("already fired");
    assert(pre.cancelled(), "pre-aborted signal cancels at construction");
    let preRes: Result<ByteBuffer, String> = pre.read().wait();
    assert(errOfBuf(preRes) == "already fired", "read on pre-aborted stream rejects");
    return 0;
}
"#;
    check_all_backends(
        &format!("{STREAM_PRELUDE}{body}"),
        0,
        &[],
        "stream-signal-preaborted",
    );
}

#[test]
fn byte_stream_signal_wakes_parked_pipe() {
    let body = r#"
fn errOfInt(r: Result<Int, String>): String {
    switch r {
    case .Ok(v):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn Main(): Int {
    let live: ByteStream = new ByteStream(2);
    let dst: ByteStream = new ByteStream(2);
    let pipeCtrl: AbortController = new AbortController();
    let pipePending: Promise<Int> = pipe(live, dst.sink(), pipeCtrl.signal);
    pipeCtrl.abort("pipe stop");
    assert(dst.cancelled(), "aborted pipe cancels destination");
    let pipeRes: Result<Int, String> = pipePending.wait();
    assert(errOfInt(pipeRes) == "pipe stop", "parked pipe read rejects on abort");
    assert(dst.cancelled(), "aborted pipe cancels destination");
    return 0;
}
"#;
    check_all_backends(
        &format!("{STREAM_PRELUDE}{body}"),
        0,
        &[],
        "stream-signal-pipe",
    );
}

#[test]
fn byte_stream_signal_wakes_tee_branch() {
    let body = r#"
fn errOfBuf(r: Result<ByteBuffer, String>): String {
    switch r {
    case .Ok(c):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn Main(): Int {
    let teeCtrl: AbortController = new AbortController();
    let teeSrc: ByteStream = new ByteStream(4, teeCtrl.signal);
    let branches: Array<ByteStream> = teeSrc.tee();
    let branchRead: Promise<ByteBuffer> = branches[0].read();
    teeCtrl.abort("tee branch halt");
    assert(branches[0].cancelled(), "abort cancels tee branch stream");
    let branchRes: Result<ByteBuffer, String> = branchRead.wait();
    assert(errOfBuf(branchRes) == "tee branch halt", "parked branch read rejects on abort");
    return 0;
}
"#;
    check_all_backends(
        &format!("{STREAM_PRELUDE}{body}"),
        0,
        &[],
        "stream-signal-tee",
    );
}

const RESPONSE_PRELUDE: &str = "import { Response, Headers, ByteStream, Request, RequestOptions, AbortController, HttpStatus, statusCode, FormData } from \"@std/web\";\nimport { ByteBuffer } from \"@std/bytes\";\nimport { JSON } from \"@std/json\";\n";

#[test]
fn response_stream_readers_and_constructors() {
    let body = r#"
fn errOfStr(r: Result<String, String>): String {
    switch r {
    case .Ok(v):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn errOfBuf2(r: Result<ByteBuffer, String>): String {
    switch r {
    case .Ok(c):
        return "";
    case .Err(e):
        return e as String;
    }
    return "";
}
fn Main(): Int {
    let t: Response = Response.textBody("hello", 201);
    assert(t.status == 201 && t.ok && t.statusText == "Created", "textBody status");
    assert(t.text() == "hello", "sync text on materialized");
    assert((t.headers.get("content-type") ?? "") == "text/plain", "textBody content type");
    assert(t.url == "" && !t.redirected, "default url and redirected");
    assert(t.bodyStream() == null, "materialized bodyStream is null");

    let j: Response = Response.jsonBody(JSON.parse("\{\"n\":7}"), 202);
    assert(j.status == 202 && j.ok, "jsonBody status");
    let jv: Any = j.jsonAsync().wait().unwrap();
    assert(JSON.stringify(jv) == "\{\"n\":7}", "jsonAsync round trip");
    assert((j.headers.get("content-type") ?? "") == "application/json", "jsonBody content type");

    let bin: Response = Response.bytesBody(ByteBuffer.fromArray([0, 1, 255]));
    assert(bin.bytes().length() == 3, "bytesBody length");
    let binBytes: ByteBuffer = bin.bytesAsync().wait().unwrap();
    assert(binBytes.length() == 3, "bytesAsync length");

    let red: Response = Response.redirect("/elsewhere", 301);
    assert(red.status == 301 && !red.ok, "redirect status");
    assert((red.headers.get("location") ?? "") == "/elsewhere", "redirect location");
    assert(red.text() == "", "redirect empty body");

    let s: Response = Response.stream(ByteStream.fromString("streamed"));
    assert(s.ok && s.status == 200, "stream defaults");
    let sText: String = s.textAsync().wait().unwrap();
    assert(sText == "streamed", "textAsync drains stream");
    assert(s.text() == "streamed", "sync text reads cached drain");
    let secondRes: Result<String, String> = s.textAsync().wait();
    assert(errOfStr(secondRes) == "Response body already used", "second stream read rejects");

    let handed: Response = Response.stream(ByteStream.fromString("handed out"));
    let bs: ByteStream? = handed.bodyStream();
    assert(bs != null, "bodyStream hands out stream");
    if bs != null {
        let stream: ByteStream = bs;
        let handedText: String = stream.text().wait().unwrap();
        assert(handedText == "handed out", "handed stream drains");
    }
    let handedRes: Result<ByteBuffer, String> = handed.bytesAsync().wait();
    assert(errOfBuf2(handedRes) == "Response body already used", "promise reader after bodyStream rejects");

    let orig: Response = Response.stream(ByteStream.fromString("clone me"));
    let copy: Response = orig.clone();
    let origText: String = orig.textAsync().wait().unwrap();
    assert(origText == "clone me", "clone original reads full");
    let copyText: String = copy.textAsync().wait().unwrap();
    assert(copyText == "clone me", "clone copy reads full");

    let plain: Response = Response.textBody("plain clone");
    let plainCopy: Response = plain.clone();
    plainCopy.headers.set("X-Extra", "1");
    assert(plain.headers.get("x-extra") == null, "clone headers are independent");
    assert(plainCopy.text() == "plain clone", "materialized clone body");

    let notFound: Response = new Response(404, "Not Found", new Headers(), "nope");
    assert(!notFound.ok && statusCode(HttpStatus.NotFound) == 404, "ok derived from status");

    let reqStream: Request = new Request("POST", "https://a.com/x", null, "", null, null, ByteStream.fromString("req body"));
    let reqText1: String = reqStream.text().wait().unwrap();
    assert(reqText1 == "req body", "request stream text");
    let reqText2: String = reqStream.text().wait().unwrap();
    assert(reqText2 == "req body", "request stream text repeatable after drain");
    let reqBytesData: ByteBuffer = reqStream.bytes().wait().unwrap();
    assert(reqBytesData.length() == 8, "request stream bytes cached");

    let reqJson: Request = new Request("POST", "https://a.com/j", null, "", null, null, ByteStream.fromString("\{\"ok\":true}"));
    let reqJsonVal: Any = reqJson.json().wait().unwrap();
    assert(JSON.stringify(reqJsonVal) == "\{\"ok\":true}", "request stream json");

    let reqForm: Request = new Request("POST", "https://a.com/f", Headers.fromPairs([["Content-Type", "application/x-www-form-urlencoded"]]), "", null, null, ByteStream.fromString("name=ada"));
    let form: FormData = reqForm.formData().wait().unwrap();
    assert((form.get("name") ?? "") == "ada", "request stream formData");

    let reqBytes: Request = new Request("POST", "https://a.com/b", null, "text", ByteBuffer.fromString("rawbytes"));
    let rs1: ByteStream = reqBytes.bodyStream();
    let rs2: ByteStream = reqBytes.bodyStream();
    let rs1Text: String = rs1.text().wait().unwrap();
    assert(rs1Text == "rawbytes", "materialized request bodyStream uses raw");
    let rs2Text: String = rs2.text().wait().unwrap();
    assert(rs2Text == "rawbytes", "materialized request bodyStream is fresh each call");

    let opts: RequestOptions = new RequestOptions("POST");
    assert(opts.redirectMode() == "manual", "redirect default manual");
    assert(opts.requestBytes() == null, "no body bytes by default");
    opts.bodyBytes = ByteBuffer.fromString("raw");
    let ob: ByteBuffer? = opts.requestBytes();
    assert(ob != null, "explicit bodyBytes present");
    if ob != null {
        let obBytes: ByteBuffer = ob;
        assert(obBytes.length() == 3, "explicit bodyBytes win");
    }
    let ctrl: AbortController = new AbortController();
    opts.signal = ctrl.signal;
    assert(opts.abortSignal() == ctrl.signal, "signal accessor");
    return 0;
}
"#;
    check_all_backends(
        &format!("{RESPONSE_PRELUDE}{body}"),
        0,
        &[],
        "resp-stream",
    );
}

const DOM_PRELUDE: &str = "import { Document, Element, Text, Node, Event, CustomEvent, EventTarget, AbortController, DOMException } from \"@std/web\";\n";

#[test]
fn dom_tree_queries_and_edits() {
    let body = r##"
fn Main(): Int {
    let doc = new Document();
    let div = doc.createElement("DIV");
    assert(div.tagName() == "DIV", "tag upper");
    div.setAttribute("ID", "main");
    div.addClass("hero");
    let p = doc.createElement("p");
    p.addClass("item");
    p.appendChild(doc.createTextNode("hello"));
    let b = doc.createElement("b");
    b.appendChild(doc.createTextNode("bold"));
    p.appendChild(b);
    div.appendChild(p);
    doc.appendChild(div);
    assert(doc.documentElement() == div, "document element");
    assert(p.isConnected() == true && div.parentNode() == doc, "connected and parent");
    assert(p.textContent() == "hellobold", "textContent concatenation");
    assert(div.children().length() == 1 && div.childNodes().length() == 1, "children elements");
    assert(p.firstChild() != null && p.lastChild() == b, "first and last child");
    assert(div.firstChild() == p && p.previousSibling() == null && p.nextSibling() == null, "siblings at edges");
    assert(doc.getElementById("main") == div, "getElementById");
    assert(doc.querySelector("#main") == div, "query by id");
    let byDesc: Array<Element> = doc.querySelectorAll("div p.item");
    assert(byDesc.length() == 1, "descendant combinator");
    assert(doc.querySelector("div > p") == p, "child combinator");
    assert(doc.querySelector("div > b") == null, "child combinator misses grandchild");
    assert(p.matches("div p.item") && !p.matches("span"), "matches");
    let byTag: Array<Element> = doc.getElementsByTagName("P");
    assert(byTag.length() == 1, "by tag");
    let byClass: Array<Element> = doc.getElementsByClassName("item");
    assert(byClass.length() == 1, "by class");
    assert(div.outerHTML() == "<div id=\"main\" class=\"hero\"><p class=\"item\">hello<b>bold</b></p></div>", "outerHTML");
    assert(p.innerHTML() == "hello<b>bold</b>", "innerHTML");
    assert(div.hasClass("hero") == true, "hasClass");
    assert(div.toggleClass("hero") == false && (div.hasClass("hero") == false), "toggle off");
    assert(div.toggleClass("hero", true) == true && div.hasClass("hero") == true, "toggle force on");
    assert(div.toggleClass("hero", true) == true && div.hasClass("hero") == true, "toggle force idempotent");
    div.removeClass("hero");
    assert(div.className() == "", "removeClass clears attribute");
    let frag = doc.createDocumentFragment();
    frag.appendChild(doc.createTextNode("A"));
    frag.appendChild(doc.createTextNode("B"));
    let host = doc.createElement("span");
    host.appendChild(frag);
    assert(host.textContent() == "AB" && frag.childNodes().length() == 0, "fragment moves children");
    return 0;
}
"##;
    check_all_backends(
        &format!("{DOM_PRELUDE}{body}"),
        0,
        &[],
        "dom-tree",
    );

    let body = r##"
fn shallowCloneCheck(p: Element): Bool {
    let c = p.cloneNode(false) as Element;
    return c.childNodes().length() == 0 && c.tagName() == "P";
}
fn deepCloneCheck(p: Element): Bool {
    let c = p.cloneNode(true) as Element;
    if c.textContent() != "hellobold" {
        return false;
    }
    if c.childNodes().length() != 2 {
        return false;
    }
    if c.tagName() != "P" {
        return false;
    }
    c.setAttribute("id", "copy");
    return c.id() == "copy" && p.id() == "";
}
fn Main(): Int {
    let doc = new Document();
    let div = doc.createElement("div");
    let p = doc.createElement("p");
    p.addClass("item");
    p.appendChild(doc.createTextNode("hello"));
    let b = doc.createElement("b");
    b.appendChild(doc.createTextNode("bold"));
    p.appendChild(b);
    div.appendChild(p);
    doc.appendChild(div);
    assert(shallowCloneCheck(p) == true, "shallow clone");
    assert(deepCloneCheck(p) == true, "deep clone and attribute independence");
    return 0;
}
"##;
    check_all_backends(
        &format!("{DOM_PRELUDE}{body}"),
        0,
        &[],
        "dom-tree-clone",
    );

    let body = r##"
fn Main(): Int {
    let doc = new Document();
    let div = doc.createElement("div");
    let p = doc.createElement("p");
    p.appendChild(doc.createTextNode("hello"));
    let b = doc.createElement("b");
    b.appendChild(doc.createTextNode("bold"));
    p.appendChild(b);
    div.appendChild(p);
    doc.appendChild(div);
    let mid = doc.createTextNode("mid");
    div.insertBefore(mid, p);
    assert(div.textContent() == "midhellobold", "insertBefore");
    div.removeChild(mid);
    assert(div.textContent() == "hellobold", "removeChild");
    let swap = doc.createElement("section");
    let removed = div.replaceChild(swap, p);
    assert(removed == p && div.firstChild() == swap && p.parentNode() == null, "replaceChild");
    div.appendChild(p);
    assert(div.textContent() == "hellobold", "reappend after replace");
    return 0;
}
"##;
    check_all_backends(
        &format!("{DOM_PRELUDE}{body}"),
        0,
        &[],
        "dom-tree-replace",
    );

    let body = r##"
fn Main(): Int {
    let doc2 = new Document();
    let p2 = doc2.createElement("p");
    p2.appendChild(doc2.createTextNode("hello"));
    let b2 = doc2.createElement("b");
    b2.appendChild(doc2.createTextNode("bold"));
    p2.appendChild(b2);
    p2.setTextContent("fresh");
    assert(p2.textContent() == "fresh" && p2.childNodes().length() == 1, "setTextContent replaces children");
    let tnOpt: Node? = p2.firstChild();
    assert(tnOpt != null, "text child exists");
    if tnOpt != null {
        let tn: Node = tnOpt;
        tn.setTextContent("changed");
    }
    assert(p2.textContent() == "changed", "text node setTextContent through Node ref");
    p2.setTextContent("");
    assert(p2.childNodes().length() == 0, "empty textContent clears");

    let ex = new DOMException("missing", "NotFoundError");
    assert(ex.name == "NotFoundError" && ex.toString() == "NotFoundError: missing", "DOMException value");
    return 0;
}
"##;
    check_all_backends(
        &format!("{DOM_PRELUDE}{body}"),
        0,
        &[],
        "dom-tree-text",
    );
}

#[test]
fn dom_events_dispatch_phases_and_options() {
    let body = r##"
fn Main(): Int {
    let doc = new Document();
    let div = doc.createElement("div");
    let p = doc.createElement("p");
    div.appendChild(p);
    doc.appendChild(div);

    let order: Array<String> = [];
    let cap = (ev: Event): Void => order.push("doc-cap-" + ev.eventPhase.toString());
    doc.addEventListener("ping", cap, true);
    doc.addEventListener("ping", cap, true);
    div.addEventListener("ping", (ev: Event): Void => order.push("div-cap"), true);
    div.addEventListener("ping", (ev: Event): Void => order.push("div-bubble"));
    p.addEventListener("ping", (ev: Event): Void => order.push("target"));
    let ev = new Event("ping", true);
    assert(p.dispatchEvent(ev) == true, "dispatch returns true");
    assert(ev.target == p, "event target set");
    assert(ev.composedPath().length() == 3, "composed path length");
    assert(order.join(",") == "doc-cap-1,div-cap,target,div-bubble", "phase order with dedup");

    while order.length() > 0 { order.pop(); }
    div.addEventListener("halt", (e: Event): Void => {
        order.push("div-first");
        e.stopPropagation();
    });
    div.addEventListener("halt", (e: Event): Void => order.push("div-second"));
    doc.addEventListener("halt", (e: Event): Void => order.push("doc-bubble"));
    p.addEventListener("halt", (e: Event): Void => order.push("target"));
    let ev2 = new Event("halt", true);
    p.dispatchEvent(ev2);
    assert(order.join(",") == "target,div-first,div-second", "stopPropagation keeps same-node listeners");

    while order.length() > 0 { order.pop(); }
    p.addEventListener("stopnow", (e: Event): Void => {
        order.push("first");
        e.stopImmediatePropagation();
    });
    p.addEventListener("stopnow", (e: Event): Void => order.push("second"));
    div.addEventListener("stopnow", (e: Event): Void => order.push("div"));
    p.dispatchEvent(new Event("stopnow", true));
    assert(order.join(",") == "first", "stopImmediatePropagation skips rest");

    let save = new Event("save", false, true);
    p.addEventListener("save", (e: Event): Void => e.preventDefault());
    assert(p.dispatchEvent(save) == false && save.defaultPrevented(), "cancelable preventDefault");

    let plain = new Event("plain", false, false);
    p.addEventListener("plain", (e: Event): Void => e.preventDefault());
    assert(p.dispatchEvent(plain) == true && !plain.defaultPrevented(), "non-cancelable ignores preventDefault");

    let passiveEv = new Event("passive-test", false, true);
    p.addEventListener("passive-test", (e: Event): Void => e.preventDefault(), false, false, true);
    assert(p.dispatchEvent(passiveEv) == true && !passiveEv.defaultPrevented(), "passive listener cannot preventDefault");

    let onceN: Array<Int> = [0];
    p.addEventListener("once-test", (e: Event): Void => { onceN[0] = onceN[0] + 1; }, false, true);
    p.dispatchEvent(new Event("once-test"));
    p.dispatchEvent(new Event("once-test"));
    assert(onceN[0] == 1, "once listener fires once");

    let heard: Array<Int> = [0];
    let hear = (e: Event): Void => { heard[0] = heard[0] + 1; };
    p.addEventListener("hear", hear);
    p.removeEventListener("hear", hear);
    p.dispatchEvent(new Event("hear"));
    assert(heard[0] == 0, "removeEventListener");

    let ctrl = new AbortController();
    p.addEventListener("sig-test", (e: Event): Void => { heard[0] = heard[0] + 10; }, false, false, false, ctrl.signal);
    ctrl.abort("off");
    p.dispatchEvent(new Event("sig-test"));
    assert(heard[0] == 0, "aborted signal listener not called");

    let preCtrl = new AbortController();
    preCtrl.abort("already");
    p.addEventListener("pre-test", (e: Event): Void => { heard[0] = heard[0] + 100; }, false, false, false, preCtrl.signal);
    p.dispatchEvent(new Event("pre-test"));
    assert(heard[0] == 0, "pre-aborted signal never registers");

    let ce = new CustomEvent("score", 42, true);
    assert(ce.type == "score" && ce.bubbles && ce.detail() == 42, "CustomEvent detail");

    let solo = new EventTarget();
    let soloSeen: Array<String> = [];
    solo.addEventListener("x", (e: Event): Void => soloSeen.push(e.type));
    solo.dispatchEvent(new Event("x"));
    assert(soloSeen.length() == 1 && solo.parentTarget() == null, "plain target dispatch");
    return 0;
}
"##;
    check_all_backends(
        &format!("{DOM_PRELUDE}{body}"),
        0,
        &[],
        "dom-events",
    );
}

#[test]
fn string_scope_and_partial_feed_cycles_do_not_leak() {
    let src = r#"import { liveCount } from "@std/testing";
import { HttpRequestParser } from "@std/webserver";
import { ByteBuffer } from "@std/bytes";

fn Main(): Int {
    let srcText = "GET /plaintext HTTP/1.1 Host: 127.0.0.1";
    let before = liveCount();
    let i = 0;
    while i < 20000 {
        let piece = srcText.slice(0, 20);
        i = i + 1;
    }
    let wire = ByteBuffer.fromString("GET /plaintext HTTP/1.1\u{D}\nHost: 12");
    let j = 0;
    while j < 20000 {
        let p = new HttpRequestParser();
        let r = p.feed(wire, 0, wire.length());
        j = j + 1;
    }
    let delta = liveCount() - before;
    println!("bounded", delta <= 100);
    if delta > 100 {
        return 1;
    }
    return 0;
}
"#;
    check_all_backends(src, 0, &["bounded true".to_string()], "scope-leak");
}

#[test]
fn loop_carried_overwrite_cycles_do_not_leak() {
    let src = r#"import { liveCount } from "@std/testing";
import { URL, Request, Headers, removeDotSegments } from "@std/web";
import { Promise } from "@std/async";
import { Thread } from "@std/sync";

fn worker42(): Int { return 42; }

async fn awaitConst(): Promise<Int> { let v = await Promise.resolve(42); return v; }

class P { let x: Int; init(x: Int) { this.x = x; } }
class H { let p: P; init(p: P) { this.p = p; } }

fn churn(p: P): Int {
    let q = p;
    let i = 0;
    while i < 10 {
        q = new P(i);
        i = i + 1;
    }
    return q.x + p.x;
}

fn castChurn(p: P): Int {
    let a: Any = p;
    let q = a as P;
    let i = 0;
    while i < 10 {
        q = new P(i);
        i = i + 1;
    }
    return q.x + p.x;
}

fn Main(): Int {
    let fails = 0;
    let b0 = liveCount();
    let p = new P(0);
    let i0 = 0;
    while i0 < 500 {
        p = new P(i0);
        i0 = i0 + 1;
    }
    if liveCount() - b0 > 3 || p.x != 499 {
        fails = fails + 1;
    }
    let b1 = liveCount();
    let s = "a";
    let i1 = 0;
    while i1 < 500 {
        s = "v" + "x";
        i1 = i1 + 1;
    }
    if liveCount() - b1 > 3 || s.length() != 2 {
        fails = fails + 1;
    }
    let b2 = liveCount();
    let arr: Array<Int> = [0];
    let i2 = 0;
    while i2 < 500 {
        arr = [i2, i2 + 1];
        i2 = i2 + 1;
    }
    if liveCount() - b2 > 3 || arr[0] != 499 {
        fails = fails + 1;
    }
    let b3 = liveCount();
    let h = new H(new P(0));
    let i3 = 0;
    while i3 < 500 {
        h.p = new P(i3);
        i3 = i3 + 1;
    }
    if liveCount() - b3 > 6 || h.p.x != 499 {
        fails = fails + 1;
    }
    let b4 = liveCount();
    let i4 = 0;
    let total = 0;
    while i4 < 500 {
        let u = new URL("https://example.com/a/b/../c/./d?x=1#frag");
        total = total + u.path.length() + u.href().length();
        let r = new Request("GET", "/a/b/../c");
        total = total + r.url.path.length();
        let hd = new Headers();
        hd.append("X-Test", "value" + "1");
        total = total + (hd.get("X-Test") ?? "").length();
        let rp = removeDotSegments("/a/b/../c/./d");
        total = total + rp.length();
        i4 = i4 + 1;
    }
    if liveCount() - b4 > 10 || total <= 0 {
        fails = fails + 1;
    }
    let b5 = liveCount();
    let i5 = 0;
    while i5 < 500 {
        let v = awaitConst().wait().unwrap();
        if v != 42 {
            fails = fails + 1;
        }
        i5 = i5 + 1;
    }
    if liveCount() - b5 > 6 {
        fails = fails + 1;
    }
    let b6 = liveCount();
    let i6 = 0;
    while i6 < 500 {
        let hv = Thread.spawn(worker42).join().unwrap();
        if hv != 42 {
            fails = fails + 1;
        }
        i6 = i6 + 1;
    }
    if liveCount() - b6 > 6 {
        fails = fails + 1;
    }
    let victim = new P(42);
    if churn(victim) != 51 || victim.x != 42 {
        fails = fails + 1;
    }
    if castChurn(victim) != 51 || victim.x != 42 {
        fails = fails + 1;
    }
    println!("fails", fails);
    if fails > 0 {
        return 1;
    }
    return 0;
}
"#;
    check_all_backends(src, 0, &["fails 0".to_string()], "loop-overwrite-leak");
}

#[test]
fn subclass_typed_fields_do_not_leak() {
    let src = r#"import { liveCount } from "@std/testing";

class Base { let b: String; init() { this.b = "base"; } }
class Sub extends Base { let s: String; init() { this.s = "sub"; } }
class OuterSub { let sub: Sub; let n: Int; init(n: Int) { this.sub = new Sub(); this.n = n; } }

fn Main(): Int {
    let b0 = liveCount();
    let i = 0;
    while i < 500 {
        let o = new OuterSub(i);
        if o.n < 0 {
            println!("never");
        }
        i = i + 1;
    }
    if liveCount() - b0 > 3 {
        return 1;
    }
    return 0;
}
"#;
    check_all_backends(src, 0, &[], "subclass-field-leak");
}
