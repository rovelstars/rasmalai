use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .expect("repo root")
}

struct NodeProc {
    child: crate::scratch::ChildGuard,
    lines: Arc<Mutex<Vec<String>>>,
    _dir: crate::scratch::Scratch,
}

impl NodeProc {
    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn wait_for(&self, needle: &str) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let lines = self.lines();
            if lines.iter().any(|l| l.contains(needle)) {
                return lines;
            }
            if Instant::now() >= deadline {
                panic!(
                    "timed out waiting for `{needle}`; node output:\n{}",
                    lines.join("\n")
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn udp_addr(&self) -> SocketAddr {
        let lines = self.wait_for("udp discovery on ");
        for line in &lines {
            if let Some(pos) = line.find("udp discovery on ") {
                let rest = line[pos + "udp discovery on ".len()..].trim();
                if let Ok(addr) = rest.parse::<SocketAddr>() {
                    return addr;
                }
            }
        }
        panic!("no udp addr in node output:\n{}", lines.join("\n"));
    }

    fn stop(mut self) -> Vec<String> {
        let pid = self.child.id();
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-INT", &pid.to_string()])
                .status();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
        self.lines()
    }
}

fn spawn_node(tag: &str, extra: &[&str]) -> NodeProc {
    let dir = crate::scratch::dir(&format!("mesh-coord-{tag}"));
    let mut args: Vec<String> = vec![
        "node".to_string(),
        "--listen".to_string(),
        "127.0.0.1:0".to_string(),
        "--discovery-addr".to_string(),
        "127.0.0.1:0".to_string(),
        "--storage".to_string(),
        "ram".to_string(),
        "--slots".to_string(),
        "2".to_string(),
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    let mut cmd = Command::new(rnx());
    cmd.args(&args)
        .current_dir(dir.path())
        .env_remove("RNX_MESH_TOKEN")
        .env_remove("RNX_MESH_INSECURE")
        .env_remove("RNX_MESH")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = crate::scratch::ChildGuard::spawn(&mut cmd).unwrap();
    let stderr = child.stderr.take().unwrap();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = lines.clone();
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            sink.lock().unwrap().push(line);
        }
    });
    NodeProc {
        child,
        lines,
        _dir: dir,
    }
}

fn top_version(top: &str) -> String {
    let text =
        std::fs::read_to_string(repo().join("compiler/stdlib/src").join(top).join("Project.config"))
            .unwrap_or_default();
    for line in text.lines() {
        if line.contains("version") {
            if let Some(pos) = line.find("version") {
                let rest = &line[pos..];
                if let Some(start) = rest.find('"') {
                    if let Some(end) = rest[start + 1..].find('"') {
                        return rest[start + 1..start + 1 + end].to_string();
                    }
                }
            }
        }
    }
    "0.5.1".to_string()
}

fn write_pin(cache: &Path, tops: &[&str]) {
    std::fs::create_dir_all(cache).unwrap();
    let mut packages = String::new();
    for (i, top) in tops.iter().enumerate() {
        if i > 0 {
            packages.push_str(", ");
        }
        packages.push_str(&format!("\"@std/{top}\": \"{}\"", top_version(top)));
    }
    let text = format!(
        "{{\"version\": 1, \"date\": 1, \"registry\": \"https://example.com\", \"packages\": {{{packages}}}}}"
    );
    std::fs::write(cache.join("std-pin.json"), text).unwrap();
}

struct Fixture {
    _dir: crate::scratch::Scratch,
    root: PathBuf,
    cache: PathBuf,
}

fn fixture(tag: &str) -> Fixture {
    let dir = crate::scratch::dir(&format!("mesh-coord-app-{tag}"));
    let root = dir.join("app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let fs_version = top_version("fs");
    std::fs::write(
        root.join("Project.config"),
        format!(
            "export default {{\n    project: {{\n        name: \"meshapp\",\n        version: \"0.1.0\"\n    }},\n    entries: {{\n        main: \"src/main.rnx\"\n    }},\n    dependencies: {{\n        \"@std/fs\": {{ version: \"{fs_version}\" }}\n    }}\n}}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.rnx"),
        "import \"@std/fs\";\nfn Main(): Int { return 0; }\n",
    )
    .unwrap();
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    Fixture {
        _dir: dir,
        root,
        cache,
    }
}

fn run_build(fx: &Fixture, extra_args: &[&str], token: Option<&str>, insecure: bool) -> Output {
    let mut cmd = Command::new(rnx());
    cmd.arg("build");
    cmd.args(extra_args)
        .current_dir(&fx.root)
        .env("RNX_CACHE_HOME", &fx.cache)
        .env("RNX_VENDOR_DIR", repo().join("compiler/stdlib/src"))
        .env("NO_COLOR", "1")
        .env_remove("RNX_MESH")
        .stdin(Stdio::null());
    match token {
        Some(value) => {
            cmd.env("RNX_MESH_TOKEN", value);
        }
        None => {
            cmd.env_remove("RNX_MESH_TOKEN");
        }
    }
    if insecure {
        cmd.env("RNX_MESH_INSECURE", "1");
    } else {
        cmd.env_remove("RNX_MESH_INSECURE");
    }
    cmd.output().unwrap()
}

fn combined(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn any_product_under(cache: &Path, needle: &str) -> bool {
    let mut stack = vec![cache.join("products")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.to_string_lossy().contains(needle)
                && path
                    .file_name()
                    .map(|n| n.to_string_lossy().starts_with("product-"))
                    .unwrap_or(false)
            {
                return true;
            }
        }
    }
    false
}

#[test]
fn mesh_build_dispatches_remote_and_installs_product() {
    let node = spawn_node("e2e", &["--name", "phone-1"]);
    let udp = node.udp_addr().to_string();
    let fx = fixture("e2e");
    write_pin(&fx.cache, &["fs"]);

    let out = run_build(
        &fx,
        &["--mesh", "--mesh-peer", &udp, "--verbose"],
        None,
        false,
    );
    assert!(
        out.status.success(),
        "mesh build failed\n{}",
        combined(&out)
    );
    let stderr = stderr_of(&out);
    assert!(stderr.contains("mesh:"), "no mesh summary:\n{stderr}");
    assert!(
        stderr.contains("1 remote"),
        "expected one remote action:\n{stderr}"
    );
    assert!(
        any_product_under(&fx.cache, "@std/fs"),
        "no @std/fs product installed under {}",
        fx.cache.display()
    );

    let out = run_build(&fx, &[], None, false);
    assert!(
        out.status.success(),
        "second build failed\n{}",
        combined(&out)
    );
    assert!(
        combined(&out).contains("(fresh)"),
        "second build should be a local hit:\n{}",
        combined(&out)
    );

    let node_lines = node.stop();
    let joined = node_lines.join("\n");
    assert!(joined.contains("done in"), "node logs:\n{joined}");
}

#[test]
fn mesh_build_dispatches_path_dep_remote() {
    let node = spawn_node("pathdep", &["--name", "pathdep-node"]);
    let udp = node.udp_addr().to_string();
    let dir = crate::scratch::dir("mesh-coord-pathdep-app");
    let root = dir.join("app");
    let widget = dir.join("widget");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(widget.join("src")).unwrap();
    std::fs::write(
        widget.join("Project.config"),
        "export default {\n    project: {\n        name: \"@acme/widget\",\n        version: \"1.2.0\"\n    },\n    entries: {\n        main: \"src/main.rnx\"\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        widget.join("src/main.rnx"),
        "export fn hello(): Int { return 42; }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Project.config"),
        "export default {\n    project: {\n        name: \"meshapp\",\n        version: \"0.1.0\"\n    },\n    entries: {\n        main: \"src/main.rnx\"\n    },\n    dependencies: {\n        \"@acme/widget\": { path: \"../widget\" }\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.rnx"),
        "import { hello } from \"@acme/widget\";\nfn Main(): Int { return hello(); }\n",
    )
    .unwrap();
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let fx = Fixture {
        _dir: dir,
        root,
        cache,
    };
    write_pin(&fx.cache, &[]);

    let out = run_build(
        &fx,
        &["--mesh", "--mesh-peer", &udp, "--verbose"],
        None,
        false,
    );
    assert!(
        out.status.success(),
        "path dep mesh build failed\n{}",
        combined(&out)
    );
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("1 remote"),
        "expected the path dep action to dispatch remotely:\n{stderr}"
    );
    assert!(
        !stderr.contains("\u{1b}["),
        "live segment bytes on non-TTY stderr:\n{stderr}"
    );
    assert!(
        any_product_under(&fx.cache, "@acme/widget"),
        "no @acme/widget product installed under {}",
        fx.cache.display()
    );

    let node_lines = node.stop();
    let joined = node_lines.join("\n");
    assert!(joined.contains("done in"), "node logs:\n{joined}");
}

#[test]
fn mesh_build_without_nodes_falls_back_local() {
    let fx = fixture("nonodes");
    write_pin(&fx.cache, &["fs"]);
    let out = run_build(
        &fx,
        &["--mesh", "--mesh-peer", "127.0.0.1:9"],
        None,
        false,
    );
    assert!(
        out.status.success(),
        "build without nodes failed\n{}",
        combined(&out)
    );
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("mesh: no nodes found, building locally"),
        "missing no-nodes line:\n{stderr}"
    );
    assert!(
        combined(&out).contains("artifact:"),
        "no artifact line:\n{}",
        combined(&out)
    );
}

#[test]
fn mesh_build_skips_present_product() {
    let fx = fixture("present");
    write_pin(&fx.cache, &["fs"]);
    let product_dir = fx
        .cache
        .join("products/fake/@std/fs")
        .join(top_version("fs"))
        .join("tool");
    std::fs::create_dir_all(&product_dir).unwrap();
    std::fs::write(product_dir.join("product-fake.bin"), b"not a product").unwrap();
    let manifest = [
        "@std/fs".to_string(),
        "std".to_string(),
        "std".to_string(),
        top_version("fs"),
        "tool".to_string(),
        "d".repeat(64),
        "e".repeat(64),
        "https://example.com".to_string(),
        String::new(),
    ]
    .join("\n")
        + "\n";
    std::fs::write(product_dir.join("manifest"), manifest).unwrap();

    let node = spawn_node("present", &["--name", "present-node"]);
    let udp = node.udp_addr().to_string();
    let out = run_build(&fx, &["--mesh", "--mesh-peer", &udp], None, false);
    assert!(
        out.status.success(),
        "build with present product failed\n{}",
        combined(&out)
    );
    assert!(
        !stderr_of(&out).contains("1 remote"),
        "present product must not dispatch:\n{}",
        stderr_of(&out)
    );
    let node_lines = node.stop();
    let joined = node_lines.join("\n");
    assert!(
        !joined.contains("done in"),
        "node must not run an action:\n{joined}"
    );
}

#[test]
fn mesh_build_token_mismatch_falls_back_local() {
    let node = spawn_node(
        "token",
        &["--name", "token-node", "--insecure", "--token", "s3cret"],
    );
    let udp = node.udp_addr().to_string();
    let fx = fixture("token");
    write_pin(&fx.cache, &["fs"]);
    let out = run_build(
        &fx,
        &["--mesh", "--mesh-peer", &udp],
        Some("wrong"),
        true,
    );
    assert!(
        out.status.success(),
        "token mismatch build failed\n{}",
        combined(&out)
    );
    let stderr = stderr_of(&out);
    assert!(stderr.contains("mesh:"), "no mesh summary:\n{stderr}");
    assert!(
        stderr.contains("0 remote"),
        "token mismatch must not dispatch remotely:\n{stderr}"
    );
    let node_lines = node.stop();
    let joined = node_lines.join("\n");
    assert!(
        !joined.contains("done in"),
        "node must not complete an action:\n{joined}"
    );
}
