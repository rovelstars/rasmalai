#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn source(body: &str, version: &str, with_new_route: bool) -> String {
    let route = if with_new_route {
        "    if req.url.pathname() == \"/new\" {\n        return Promise.resolve(new Response(201, \"Created\", Headers.fromPairs([[\"X-Route\", \"new\"]]), \"new-route\"));\n    }\n"
    } else {
        ""
    };
    format!(
        "import {{ Server }} from \"@std/webserver\";\n\
         import {{ Headers, Request, Response }} from \"@std/web\";\n\
         \n\
         fn handle(req: Request): Promise<Response> {{\n\
         \x20   if req.url.pathname() == \"/ping\" {{\n\
         \x20       return Promise.resolve(new Response(200, \"OK\", Headers.fromPairs([[\"Content-Type\", \"text/plain\"], [\"X-Version\", \"{version}\"]]), \"{body}\"));\n\
         \x20   }}\n\
         {route}\
         \x20   return Promise.resolve(new Response(404, \"Not Found\", new Headers(), \"missing\"));\n\
         }}\n\
         \n\
         async fn Main(): Int {{\n\
         \x20   let server = Server.listen(\"127.0.0.1\", 0);\n\
         \x20   println!(\"PORT\", server.port());\n\
         \x20   let served = server.serve((req: Request): Promise<Response> => handle(req));\n\
         \x20   await served;\n\
         \x20   return 0;\n\
         }}\n"
    )
}

const BROKEN: &str = "import { Server } from \"@std/webserver\";\n\
import { Headers, Request, Response } from \"@std/web\";\n\
\n\
async fn handle(req: Request): Promise<Response> {\n\
    return new Response(200, \"OK\", new Headers(), \"broken\"\n\
\n\
async fn Main(): Int { return 0; }\n";

#[derive(Debug, Clone)]
struct HttpResponse {
    status: u16,
    version_header: Option<String>,
    route_header: Option<String>,
    body: String,
}

fn parse_response(raw: &[u8]) -> Option<HttpResponse> {
    let text = String::from_utf8_lossy(raw);
    let mut parts = text.splitn(2, "\r\n\r\n");
    let head = parts.next()?;
    let body = parts.next().unwrap_or("");
    let mut lines = head.lines();
    let status: u16 = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let mut version_header = None;
    let mut route_header = None;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        let mut kv = line.splitn(2, ':');
        let name = kv.next()?.trim().to_ascii_lowercase();
        let value = kv.next()?.trim().to_string();
        match name.as_str() {
            "x-version" => version_header = Some(value),
            "x-route" => route_header = Some(value),
            "content-length" => content_length = value.parse().ok(),
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => chunked = true,
            _ => {}
        }
    }
    let body = if chunked {
        decode_chunked(body)
    } else if let Some(n) = content_length {
        body.chars().take(n).collect()
    } else {
        body.to_string()
    };
    Some(HttpResponse { status, version_header, route_header, body })
}

fn decode_chunked(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    loop {
        let Some(nl) = rest.find("\r\n") else { break };
        let Ok(size) = usize::from_str_radix(rest[..nl].trim(), 16) else { break };
        if size == 0 {
            break;
        }
        let start = nl + 2;
        let end = (start + size).min(rest.len());
        out.push_str(&rest[start..end]);
        rest = &rest[end.min(rest.len())..];
        rest = rest.strip_prefix("\r\n").unwrap_or(rest);
    }
    out
}

fn http_get(port: u16, path: &str) -> Result<HttpResponse, String> {
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse::<SocketAddr>().map_err(|e| e.to_string())?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("connect: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if raw.is_empty() => return Err(format!("read: {e}")),
            Err(_) => break,
        }
    }
    parse_response(&raw).ok_or_else(|| format!("unparseable response: {:?}", String::from_utf8_lossy(&raw)))
}

struct WaitOutcome {
    latency: Duration,
    failed_fetches: usize,
    max_consecutive_fail: Duration,
}

fn wait_for_body(port: u16, path: &str, want_status: u16, want_body: &str, timeout: Duration) -> (HttpResponse, WaitOutcome) {
    let started = Instant::now();
    let deadline = started + timeout;
    let mut failed = 0usize;
    let mut fail_since: Option<Instant> = None;
    let mut max_consecutive = Duration::ZERO;
    let mut last_seen = String::new();
    loop {
        match http_get(port, path) {
            Ok(resp) if resp.status == want_status && resp.body == want_body => {
                if let Some(since) = fail_since {
                    max_consecutive = max_consecutive.max(since.elapsed());
                }
                return (
                    resp,
                    WaitOutcome { latency: started.elapsed(), failed_fetches: failed, max_consecutive_fail: max_consecutive },
                );
            }
            Ok(resp) => {
                if let Some(since) = fail_since.take() {
                    max_consecutive = max_consecutive.max(since.elapsed());
                }
                last_seen = format!("{} {:?}", resp.status, resp.body);
            }
            Err(e) => {
                failed += 1;
                if fail_since.is_none() {
                    fail_since = Some(Instant::now());
                }
                last_seen = e;
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out after {timeout:?} waiting for {path} -> {want_status} {want_body:?}; last seen: {last_seen}"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn rss_kb(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("VmRSS:")?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    })
}

fn dir_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += dir_bytes(&p);
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}

fn child_pids(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(child_pid) = name.parse::<u32>() else { continue };
            if let Ok(status) = std::fs::read_to_string(format!("/proc/{child_pid}/status")) {
                for line in status.lines() {
                    if let Some(ppid) = line.strip_prefix("PPid:") {
                        if ppid.trim().parse::<u32>().ok() == Some(pid) {
                            out.push(child_pid);
                        }
                        break;
                    }
                }
            }
        }
    }
    out
}

fn port_open(port: u16) -> bool {
    let addr: SocketAddr = match format!("127.0.0.1:{port}").parse() {
        Ok(a) => a,
        Err(_) => return false,
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}

fn wait_for_log(log: &Path, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(log)
            && text.contains(needle)
        {
            return text;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for `{needle}` in {}\n{}",
                log.display(),
                std::fs::read_to_string(log).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct DevChild {
    child: Child,
    log: PathBuf,
    port: u16,
}

impl DevChild {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn shutdown_clean(&mut self) {
        let pid = self.pid().to_string();
        let _ = Command::new("kill").args(["-TERM", &pid]).output();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if !self.is_running() {
                break;
            }
            if Instant::now() >= deadline {
                panic!("dev child {} did not exit after SIGTERM\n{}", self.pid(), self.log_text());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!Path::new(&format!("/proc/{}", self.pid())).exists(), "dev child {} still in /proc", self.pid());
        assert!(!port_open(self.port), "port {} still accepting after shutdown", self.port);
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for DevChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn make_project(tag: &str) -> (crate::scratch::Scratch, PathBuf, PathBuf) {
    let base = scratch::dir(tag);
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::create_dir_all(app.join("cache-home")).unwrap();
    std::fs::create_dir_all(app.join("logs")).unwrap();
    let main = app.join("src/main.rnx");
    std::fs::write(&main, source("v1-body", "v1", false)).unwrap();
    (base, app, main)
}

fn start_dev(app: &Path) -> DevChild {
    let log = app.join("logs/dev.log");
    let file = std::fs::File::create(&log).unwrap();
    let err_file = file.try_clone().unwrap();
    let started = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rnx"))
        .arg("dev")
        .arg("--no-rerun")
        .arg(app.join("src/main.rnx"))
        .current_dir(app)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor())
        .env("RNX_CACHE_HOME", app.join("cache-home"))
        .env("RNX_DEV_TRACE", "1")
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(err_file))
        .spawn()
        .unwrap();
    let port = wait_for_port(&log, &mut child, Duration::from_secs(90));
    eprintln!("web hmr: startup {} ms port {port}", started.elapsed().as_millis());
    DevChild { child, log, port }
}

fn wait_for_port(log: &Path, child: &mut Child, timeout: Duration) -> u16 {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(log) {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("PORT ") {
                    if let Ok(port) = rest.trim().parse::<u16>() {
                        return port;
                    }
                }
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("rnx dev exited early ({status}):\n{}", std::fs::read_to_string(log).unwrap_or_default());
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for PORT in {}\n{}", log.display(), std::fs::read_to_string(log).unwrap_or_default());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn web_dev_hot_swap_and_error_recovery() {
    let (_guard, app, main) = make_project("web-hmr-swap");
    let mut dev = start_dev(&app);
    let port = dev.port;

    let first = http_get(port, "/ping").expect("initial /ping");
    assert_eq!(first.status, 200);
    assert_eq!(first.body, "v1-body");
    assert_eq!(first.version_header.as_deref(), Some("v1"));
    let missing = http_get(port, "/new").expect("initial /new");
    assert_eq!(missing.status, 404);

    std::fs::write(&main, source("v2-body", "v2", false)).unwrap();
    let (resp, wait) = wait_for_body(port, "/ping", 200, "v2-body", Duration::from_secs(20));
    eprintln!(
        "web hmr: body edit latency {} ms failed_fetches {} max_consecutive_fail {} ms",
        wait.latency.as_millis(),
        wait.failed_fetches,
        wait.max_consecutive_fail.as_millis()
    );
    assert_eq!(resp.version_header.as_deref(), Some("v2"));
    assert!(wait.latency < Duration::from_secs(10), "latency {:?}", wait.latency);
    assert_eq!(wait.failed_fetches, 0, "listener dropped connections during a pure swap");
    assert_eq!(wait.max_consecutive_fail, Duration::ZERO);
    let log = wait_for_log(&dev.log, "hot swapped handle", Duration::from_secs(10));
    assert!(log.contains("dev: hot swapped handle"), "{log}");

    std::fs::write(&main, source("v3-body", "v3", true)).unwrap();
    let (created, wait) = wait_for_body(port, "/new", 201, "new-route", Duration::from_secs(20));
    eprintln!("web hmr: new route latency {} ms", wait.latency.as_millis());
    assert_eq!(created.route_header.as_deref(), Some("new"));
    assert!(wait.latency < Duration::from_secs(10), "latency {:?}", wait.latency);
    let (ping, _) = wait_for_body(port, "/ping", 200, "v3-body", Duration::from_secs(10));
    assert_eq!(ping.version_header.as_deref(), Some("v3"));

    std::fs::write(&main, BROKEN).unwrap();
    wait_for_log(&dev.log, "Build failed", Duration::from_secs(20));
    assert!(dev.is_running(), "dev exited on a broken edit");
    let (kept, _) = wait_for_body(port, "/ping", 200, "v3-body", Duration::from_secs(10));
    assert_eq!(kept.version_header.as_deref(), Some("v3"), "broken edit replaced the last good build");
    let (kept_new, _) = wait_for_body(port, "/new", 201, "new-route", Duration::from_secs(10));
    assert_eq!(kept_new.body, "new-route");

    std::fs::write(&main, source("v4-body", "v4", true)).unwrap();
    let (recovered, wait) = wait_for_body(port, "/ping", 200, "v4-body", Duration::from_secs(20));
    eprintln!("web hmr: recovery latency {} ms", wait.latency.as_millis());
    assert_eq!(recovered.version_header.as_deref(), Some("v4"));
    assert!(wait.latency < Duration::from_secs(10), "latency {:?}", wait.latency);

    dev.shutdown_clean();
}

#[test]
fn web_dev_keepalive_connection_survives_hot_swap() {
    let (_guard, app, main) = make_project("web-hmr-keepalive");
    let mut dev = start_dev(&app);
    let port = dev.port;

    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buffered: Vec<u8> = Vec::new();

    let first = exchange(&mut stream, &mut buffered, "/ping");
    assert_eq!(first.body, "v1-body");

    std::fs::write(&main, source("v2-body", "v2", false)).unwrap();
    let started = Instant::now();
    let (_resp, wait) = wait_for_body(port, "/ping", 200, "v2-body", Duration::from_secs(20));
    eprintln!("web hmr: keepalive swap visible after {} ms", wait.latency.as_millis());
    assert!(started.elapsed() < Duration::from_secs(20));

    let second = exchange(&mut stream, &mut buffered, "/ping");
    assert_eq!(second.body, "v2-body", "kept-alive connection did not survive the swap");
    assert_eq!(second.version_header.as_deref(), Some("v2"));
    drop(stream);

    dev.shutdown_clean();
}

fn exchange(stream: &mut TcpStream, buffered: &mut Vec<u8>, path: &str) -> HttpResponse {
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(pos) = buffered.windows(4).position(|w| w == b"\r\n\r\n") {
            let head_end = pos + 4;
            let head = String::from_utf8_lossy(&buffered[..head_end]).into_owned();
            let mut content_length = 0usize;
            let mut chunked = false;
            for line in head.lines().skip(1) {
                let mut kv = line.splitn(2, ':');
                let name = kv.next().unwrap_or("").trim().to_ascii_lowercase();
                let value = kv.next().unwrap_or("").trim();
                if name == "content-length" {
                    content_length = value.parse().unwrap_or(0);
                }
                if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                    chunked = true;
                }
            }
            if chunked {
                panic!("fixture responses are not chunked");
            }
            if buffered.len() >= head_end + content_length {
                let raw: Vec<u8> = buffered.drain(..head_end + content_length).collect();
                return parse_response(&raw).expect("parse keep-alive response");
            }
        }
        if Instant::now() >= deadline {
            panic!("timed out reading keep-alive response");
        }
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).expect("keep-alive read");
        assert!(n > 0, "connection closed by server");
        buffered.extend_from_slice(&buf[..n]);
    }
}

#[test]
fn web_dev_hmr_soak_bounds_rss_and_storage() {
    let (_guard, app, main) = make_project("web-hmr-soak");
    let mut dev = start_dev(&app);
    let port = dev.port;
    let pid = dev.pid();

    let (_resp, _) = wait_for_body(port, "/ping", 200, "v1-body", Duration::from_secs(15));
    std::thread::sleep(Duration::from_millis(300));
    let rss_before = rss_kb(pid).expect("dev rss before soak");
    let cache_before = dir_bytes(&app.join(".rnx-cache")) + dir_bytes(&app.join("cache-home"));
    eprintln!("web hmr soak: rss_before {rss_before} KiB cache_before {cache_before} bytes");

    const EDITS: usize = 30;
    let mut total_failed = 0usize;
    let mut slowest = Duration::ZERO;
    for i in 1..=EDITS {
        let body = format!("soak-{i}-body");
        let version = format!("soak-{i}");
        std::fs::write(&main, source(&body, &version, false)).unwrap();
        let (resp, wait) = wait_for_body(port, "/ping", 200, &body, Duration::from_secs(20));
        assert_eq!(resp.version_header.as_deref(), Some(version.as_str()));
        assert!(wait.latency < Duration::from_secs(15), "edit {i} latency {:?}", wait.latency);
        total_failed += wait.failed_fetches;
        slowest = slowest.max(wait.latency);
    }
    eprintln!(
        "web hmr soak: {EDITS} edits slowest {} ms total_failed_fetches {total_failed}",
        slowest.as_millis()
    );
    assert_eq!(total_failed, 0, "listener dropped connections during soak");

    std::thread::sleep(Duration::from_millis(300));
    let rss_after = rss_kb(pid).expect("dev rss after soak");
    let cache_after = dir_bytes(&app.join(".rnx-cache")) + dir_bytes(&app.join("cache-home"));
    let rss_growth = rss_after.saturating_sub(rss_before);
    let cache_growth = cache_after.saturating_sub(cache_before);
    eprintln!(
        "web hmr soak: rss_after {rss_after} KiB growth {rss_growth} KiB cache_after {cache_after} bytes growth {cache_growth} bytes"
    );
    assert!(
        rss_growth <= 128 * 1024,
        "rss grew {rss_growth} KiB over {EDITS} edits (before {rss_before} KiB)"
    );
    assert!(
        cache_growth <= 64 * 1024 * 1024,
        "cache grew {cache_growth} bytes over {EDITS} edits"
    );

    let children = child_pids(pid);
    eprintln!("web hmr soak: dev children {children:?}");
    assert!(children.is_empty(), "dev spawned child processes: {children:?}");

    dev.shutdown_clean();
}
