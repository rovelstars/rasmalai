use std::path::PathBuf;

const LIB_SRC: &str = "/** Adds two numbers together. */\npub fn add(a: Int, b: Int): Int { return a + b; }\n\n/** Represents a 2D coordinate. */\npub class Point {\n    let x: Float;\n    let y: Float;\n    init(x: Float, y: Float) { this.x = x; this.y = y; }\n}\n\nfn privateHelper(): Void {}\n";

fn manifest(name: &str, _entry: &str) -> String {
    format!(
        "export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\",\n        description: \"Docs for {name}.\"\n    }}\n}}\n"
    )
}

fn write_project(tag: &str, name: &str, src: &str) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir(&format!("doc-{tag}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Project.config"), manifest(name, "src/main.rnx")).unwrap();
    std::fs::write(dir.join("src").join("main.rnx"), src).unwrap();
    dir
}

fn run_doc(dir: &std::path::Path, extra: &[&str]) -> std::process::Output {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let mut cmd = std::process::Command::new(rnx);
    cmd.arg("doc").current_dir(dir);
    for a in extra {
        cmd.arg(a);
    }
    cmd.output().unwrap()
}

fn run_doc_with_vendor(dir: &std::path::Path, extra: &[&str]) -> std::process::Output {
    let rnx = env!("CARGO_BIN_EXE_rnx");
    let vendor = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../stdlib/src");
    let mut cmd = std::process::Command::new(rnx);
    cmd.arg("doc").current_dir(dir).env("RNX_VENDOR_DIR", &vendor);
    for a in extra {
        cmd.arg(a);
    }
    cmd.output().unwrap()
}

fn tree_text(root: &std::path::Path) -> String {
    let mut text = String::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "html")
                && let Ok(page) = std::fs::read_to_string(&path)
            {
                text.push_str(&page);
                text.push('\n');
            }
        }
    }
    text
}

const STD_SRC: &str = "import { ByteBuffer } from \"@std/bytes\";\n\n/** Makes a byte buffer. */\npub fn makeBuffer(): Int { let b = ByteBuffer.allocate(4); return b.length(); }\n\nfn Main(): Int { return makeBuffer(); }\n";

fn sha256(path: &std::path::Path) -> String {
    let out = std::process::Command::new("sha256sum").arg(path).output().unwrap();
    assert!(out.status.success(), "sha256sum failed");
    String::from_utf8(out.stdout).unwrap().split_whitespace().next().unwrap().to_string()
}

#[test]
fn test_doc_generation_structure() {
    let dir = write_project("struct", "calc", LIB_SRC);
    let out = run_doc(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    assert!(doc.join("index.html").is_file(), "index missing");
    assert!(doc.join("style.css").is_file(), "css missing");
    let index = std::fs::read_to_string(doc.join("index.html")).unwrap();
    assert!(index.contains("calc"), "package:\n{index}");
    let pages: Vec<PathBuf> = std::fs::read_dir(&doc)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "html") && p.file_name().unwrap() != "index.html")
        .collect();
    assert!(!pages.is_empty(), "no module pages");
    let mut found_add = false;
    let mut found_point = false;
    for page in &pages {
        let text = std::fs::read_to_string(page).unwrap();
        if text.contains("fn add(a: Int, b: Int): Int") && text.contains("Adds two numbers together.") {
            found_add = true;
        }
        if text.contains("class Point") && text.contains("Represents a 2D coordinate.") {
            found_point = true;
        }
    }
    assert!(found_add, "add undocumented");
    assert!(found_point, "Point undocumented");
}

#[test]
fn test_doc_includes_imported_stdlib_package() {
    let dir = write_project("stdbytes", "calc", STD_SRC);
    let out = run_doc_with_vendor(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    let bytes_index = doc.join("@std").join("bytes").join("index.html");
    assert!(bytes_index.is_file(), "bytes index missing: {}", bytes_index.display());
    assert!(doc.join("calc").join("index.html").is_file(), "calc index missing");
    let index = std::fs::read_to_string(doc.join("index.html")).unwrap();
    assert!(
        index.contains("@std/bytes/index.html"),
        "workspace index must link to bytes:\n{index}"
    );
    let bytes_text = tree_text(&doc.join("@std").join("bytes"));
    assert!(bytes_text.contains("ByteBuffer"), "ByteBuffer missing from bytes docs");
}

#[test]
fn test_doc_no_deps_excludes_imported_stdlib_package() {
    let dir = write_project("stdnodeps", "calc", STD_SRC);
    let out = run_doc_with_vendor(&dir, &["--no-deps"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    assert!(!doc.join("@std").exists(), "@std docs leaked with --no-deps");
    let index = std::fs::read_to_string(doc.join("index.html")).unwrap();
    assert!(!index.contains("@std/bytes"), "--no-deps index links bytes:\n{index}");
}

#[test]
fn test_doc_no_std_imports_unchanged() {
    let dir = write_project("nostd", "calc", LIB_SRC);
    let out = run_doc_with_vendor(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    assert!(!doc.join("@std").exists(), "unexpected stdlib docs dir");
    let index = std::fs::read_to_string(doc.join("index.html")).unwrap();
    assert!(index.contains("calc"), "package index missing:\n{index}");
    assert!(!index.contains("@std/"), "unexpected stdlib link:\n{index}");
}

#[test]
fn test_doc_package_filter_imported_stdlib_package() {
    let dir = write_project("stdpkg", "calc", STD_SRC);
    let out = run_doc_with_vendor(&dir, &["--package", "@std/bytes"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    let text = tree_text(&doc);
    assert!(text.contains("ByteBuffer"), "filtered bytes docs missing ByteBuffer");
}

#[test]
fn test_private_items_excluded() {
    let dir = write_project("priv", "calc", LIB_SRC);
    let out = run_doc(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    let mut all = String::new();
    for entry in std::fs::read_dir(&doc).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "html") {
            all.push_str(&std::fs::read_to_string(&path).unwrap());
        }
    }
    assert!(!all.contains("privateHelper"), "private item leaked");
}

fn doc_tree_hashes(root: &std::path::Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                out.push((rel, sha256(&path)));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn test_doc_output_determinism() {
    let base = crate::scratch::dir("docdet");
    for tag in ["a", "b"] {
        let dir = base.join(tag);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Project.config"), manifest("calc", "src/main.rnx")).unwrap();
        std::fs::write(dir.join("src").join("main.rnx"), LIB_SRC).unwrap();
    }
    for tag in ["a", "b"] {
        let out = run_doc(&base.join(tag), &[]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let ha = doc_tree_hashes(&base.join("a").join("target").join("doc"));
    let hb = doc_tree_hashes(&base.join("b").join("target").join("doc"));
    assert_eq!(ha, hb, "doc trees differ");
    assert!(!ha.is_empty(), "empty doc tree");
}
#[test]
fn test_workspace_doc_generation() {

    let dir = crate::scratch::dir("docws");
    std::fs::write(
        dir.join("Project.config"),
        "export default {\n    workspace: {\n        members: [\"alpha\", \"beta\"]\n    }\n}\n",
    )
    .unwrap();
    for (member, src) in [
        ("alpha", "/** Alpha helpers. */\npub fn ahalf(x: Int): Int { return x; }\n"),
        ("beta", "/** Beta helpers. */\npub fn bhalf(x: Int): Int { return x; }\n"),
    ] {
        let mdir = dir.join(member);
        std::fs::create_dir_all(mdir.join("src")).unwrap();
        std::fs::write(mdir.join("Project.config"), manifest(member, "src/main.rnx")).unwrap();
        std::fs::write(mdir.join("src").join("main.rnx"), src).unwrap();
    }
    let out = run_doc(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let index = std::fs::read_to_string(dir.join("target").join("doc").join("index.html")).unwrap();
    assert!(index.contains("alpha"), "alpha missing:\n{index}");
    assert!(index.contains("beta"), "beta missing:\n{index}");
    assert!(dir.join("target").join("doc").join("alpha").join("index.html").is_file());
    assert!(dir.join("target").join("doc").join("beta").join("index.html").is_file());
}

#[test]
fn test_jsdoc_tags_render() {
    let src = "/**\n * Quote for one unit of ore.\n *\n * @param base price per unit before pressure.\n * @param demand buyer pressure count.\n * @returns pressure-scaled quote.\n * @example\n * quote(2.0, 3, 1)\n */\npub fn quote(base: Float, demand: Int): Float { return base; }\n";
    let dir = write_project("tags", "calc", src);
    let out = run_doc(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    let mut all = String::new();
    for entry in std::fs::read_dir(&doc).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "html") && path.file_name().unwrap() != "index.html" {
            all.push_str(&std::fs::read_to_string(&path).unwrap());
        }
    }
    assert!(all.contains("Quote for one unit of ore."), "desc missing");
    assert!(all.contains("<dt><code>base</code></dt><dd>price per unit before pressure.</dd>"), "param missing:\n{all}");
    assert!(all.contains("<dt><code>demand</code></dt><dd>buyer pressure count.</dd>"), "param missing");
    assert!(all.contains("<dt>Returns</dt><dd>pressure-scaled quote.</dd>"), "returns missing");
    assert!(all.contains("<pre><code>quote(2.0, 3, 1)</code></pre>"), "example missing");
}

#[test]
fn test_doc_all_includes_private_items() {
    let src = "/** Internal helper. */\nfn internal(x: Int): Int { return x; }\n\n/** Private helper. */\nprivate fn hidden(): Void {}\n";
    let dir = write_project("all", "calc", src);
    let out = run_doc(&dir, &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc = dir.join("target").join("doc");
    let mut plain = String::new();
    for entry in std::fs::read_dir(&doc).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "html") && path.file_name().unwrap() != "index.html" {
            plain.push_str(&std::fs::read_to_string(&path).unwrap());
        }
    }
    assert!(!plain.contains("Internal helper."), "private leaked into default docs");
    let out_all = run_doc(&dir, &["--all"]);
    assert!(out_all.status.success(), "{}", String::from_utf8_lossy(&out_all.stderr));
    let mut all = String::new();
    for entry in std::fs::read_dir(&doc).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "html") && path.file_name().unwrap() != "index.html" {
            all.push_str(&std::fs::read_to_string(&path).unwrap());
        }
    }
    assert!(all.contains("Internal helper."), "plain fn missing from --all docs:\n{all}");
    assert!(all.contains("Private helper."), "private fn missing from --all docs");
}

fn http_exchange(port: u16, raw: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn test_doc_serve_json_conflict() {
    let dir = write_project("servejson", "calc", LIB_SRC);
    let out = run_doc(&dir, &["--json", "--serve"]);
    assert!(!out.status.success(), "json+serve should be rejected");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--serve") || stderr.contains("--json"),
        "clear conflict error expected:\n{stderr}"
    );
}

#[test]
fn test_doc_serve_http() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    let dir = write_project("serve", "calc", LIB_SRC);
    std::fs::create_dir_all(dir.join("target")).unwrap();
    std::fs::write(dir.join("target").join("secret.txt"), "top secret\n").unwrap();
    std::fs::write(dir.join("secret.txt"), "top secret\n").unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let mut cmd = Command::new(rnx);
    cmd.arg("doc")
        .arg("--serve")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::scratch::ChildGuard::spawn(&mut cmd).unwrap();
    let pid = child.id();
    let stdout = child.stdout.take().unwrap();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = lines.clone();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            sink.lock().unwrap().push(line);
        }
    });

    let deadline = Instant::now() + Duration::from_secs(60);
    let port: u16 = loop {
        let snapshot = lines.lock().unwrap().clone();
        if let Some(line) = snapshot.iter().find(|l| l.starts_with("Serving docs at http://127.0.0.1:")) {
            let rest = line.strip_prefix("Serving docs at http://127.0.0.1:").unwrap();
            break rest.trim_end_matches('/').parse::<u16>().unwrap();
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("doc --serve exited early with {status}; output:\n{}", snapshot.join("\n"));
        }
        assert!(Instant::now() < deadline, "timed out waiting for Serving line; output:\n{}", snapshot.join("\n"));
        std::thread::sleep(Duration::from_millis(50));
    };

    let root = http_exchange(port, "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(root.starts_with("HTTP/1.1 200"), "GET / failed:\n{root}");
    assert!(root.to_lowercase().contains("content-type: text/html"), "html content type:\n{root}");
    assert!(root.contains("<html") || root.contains("calc"), "index marker:\n{root}");

    let css = http_exchange(port, "GET /style.css HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(css.starts_with("HTTP/1.1 200"), "GET /style.css failed:\n{css}");
    assert!(css.to_lowercase().contains("content-type: text/css"), "css content type:\n{css}");

    for target in ["/../secret.txt", "/%2e%2e/secret.txt", "/../../secret.txt"] {
        let res = http_exchange(port, &format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"));
        assert!(res.starts_with("HTTP/1.1 404"), "traversal {target} should 404:\n{res}");
        assert!(!res.contains("top secret"), "traversal {target} leaked secret:\n{res}");
    }

    let missing = http_exchange(port, "GET /nope.html HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(missing.starts_with("HTTP/1.1 404"), "missing should 404:\n{missing}");

    let head = http_exchange(port, "HEAD / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(head.starts_with("HTTP/1.1 200"), "HEAD / failed:\n{head}");
    let head_body = head.split("\r\n\r\n").nth(1).unwrap_or("");
    assert!(head_body.is_empty(), "HEAD must not return a body:\n{head}");

    let post = http_exchange(port, "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n");
    assert!(post.starts_with("HTTP/1.1 405"), "POST should 405:\n{post}");

    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).status();
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    #[cfg(target_os = "linux")]
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "doc --serve child {pid} still running after kill"
    );
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "port {port} still accepting after kill"
    );
}
