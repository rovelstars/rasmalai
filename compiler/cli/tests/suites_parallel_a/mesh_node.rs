use cli::mesh_proto::{read_frame, sha256_hex, write_frame, Frame};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

struct NodeProc {
    child: Child,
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
                panic!("timed out waiting for `{needle}`; node output:\n{}", lines.join("\n"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn tcp_port(&self) -> u16 {
        let lines = self.wait_for("listening on ");
        for line in &lines {
            if let Some(pos) = line.find("listening on ") {
                let rest = &line[pos + "listening on ".len()..];
                let addr = rest.split_whitespace().next().unwrap_or("");
                if let Some((_, port)) = addr.rsplit_once(':') {
                    if let Ok(port) = port.parse::<u16>() {
                        return port;
                    }
                }
            }
        }
        panic!("no tcp port in node output:\n{}", lines.join("\n"));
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

impl Drop for NodeProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_node(tag: &str, extra: &[&str]) -> NodeProc {
    let dir = crate::scratch::dir(&format!("mesh-node-{tag}"));
    let mut args: Vec<String> = vec![
        "node".to_string(),
        "--listen".to_string(),
        "127.0.0.1:0".to_string(),
        "--discovery-addr".to_string(),
        "127.0.0.1:0".to_string(),
        "--slots".to_string(),
        "2".to_string(),
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    let mut child = Command::new(rnx())
        .args(&args)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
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

#[derive(Debug)]
struct AcceptAnyCert {
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl rustls::client::danger::ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn tls_connect(port: u16) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let algorithms = provider.signature_verification_algorithms;
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCert { algorithms }))
        .with_no_client_auth();
    let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let conn = rustls::ClientConnection::new(Arc::new(config), server_name).unwrap();
    rustls::StreamOwned::new(conn, sock)
}

fn plain_connect(port: u16) -> TcpStream {
    let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10))).ok();
    sock
}

fn exchange<S: Read + Write>(
    stream: &mut S,
    frame: &Frame,
    payload: &[u8],
) -> (Frame, Vec<u8>) {
    write_frame(stream, frame, payload).unwrap();
    read_frame(stream).unwrap()
}

#[test]
fn node_help_lists_options() {
    let dir = crate::scratch::dir("mesh-node-help");
    let out = Command::new(rnx())
        .args(["node", "--help"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    for needle in [
        "--probe",
        "--timeout-ms",
        "--json",
        "--listen",
        "--discovery-addr",
        "--storage",
        "--storage-dir",
        "--ram-limit-mb",
        "--idle-ttl",
        "--slots",
        "--name",
        "--token",
        "--insecure",
    ] {
        assert!(stdout.contains(needle), "help missing {needle}:\n{stdout}");
    }
    assert!(stdout.contains("disk"), "help should note disk persistence:\n{stdout}");
}

#[test]
fn probe_finds_spawned_node_on_loopback() {
    let node = spawn_node("probe", &["--name", "probe-node"]);
    let port = node.tcp_port();
    let udp = node.udp_addr().to_string();

    let out = Command::new(rnx())
        .args([
            "node",
            "--probe",
            "--discovery-addr",
            &udp,
            "--timeout-ms",
            "2500",
        ])
        .current_dir(node._dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stdout.contains("NODE"), "table header missing:\n{stdout}");
    assert!(stdout.contains("probe-node"), "node name missing:\n{stdout}");
    assert!(stdout.contains(&format!("{port}")), "tcp port missing:\n{stdout}");
    assert!(stdout.contains("match"), "toolchain should match:\n{stdout}");
    assert!(stdout.contains("2/2"), "slots missing:\n{stdout}");
    assert!(stderr.contains("probe took"), "summary missing:\n{stderr}");
    assert!(stderr.contains("1 node"), "summary count missing:\n{stderr}");

    let out = Command::new(rnx())
        .args([
            "node",
            "--probe",
            "--json",
            "--discovery-addr",
            &udp,
            "--timeout-ms",
            "2500",
        ])
        .current_dir(node._dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["schema"], 1, "{stdout}");
    let nodes = doc["nodes"].as_array().expect("nodes array");
    assert_eq!(nodes.len(), 1, "{stdout}");
    assert_eq!(nodes[0]["name"], "probe-node", "{stdout}");
    assert_eq!(nodes[0]["tcp_port"], port, "{stdout}");
    assert_eq!(nodes[0]["toolchain_match"], true, "{stdout}");
    assert_eq!(nodes[0]["storage"], "ram", "{stdout}");
    assert!(
        nodes[0]["host"].as_str().is_some_and(|h| !h.is_empty()),
        "host missing:\n{stdout}"
    );

    node.stop();
}

#[test]
fn tls_put_get_roundtrip_and_digest_rejection() {
    let node = spawn_node("tls", &[]);
    let port = node.tcp_port();
    let mut stream = tls_connect(port);

    let (frame, _) = exchange(&mut stream, &Frame::Hello { token: None }, &[]);
    match frame {
        Frame::HelloAck {
            toolchain_digest,
            slots_total,
            storage,
            ..
        } => {
            assert!(!toolchain_digest.is_empty());
            assert_eq!(slots_total, 2);
            assert_eq!(storage, "ram");
        }
        other => panic!("expected HelloAck, got {other:?}"),
    }

    let payload: Vec<u8> = (0u32..5000).map(|i| (i % 251) as u8).collect();
    let digest = sha256_hex(&payload);

    let (frame, _) = exchange(
        &mut stream,
        &Frame::Have {
            digests: vec![digest.clone()],
        },
        &[],
    );
    match frame {
        Frame::HaveAck { missing } => assert_eq!(missing, vec![digest.clone()]),
        other => panic!("expected HaveAck, got {other:?}"),
    }

    let (frame, _) = exchange(&mut stream, &Frame::Put { digest: digest.clone() }, &payload);
    match frame {
        Frame::PutAck { ok, error } => {
            assert!(ok, "put failed: {error:?}");
            assert!(error.is_none());
        }
        other => panic!("expected PutAck, got {other:?}"),
    }

    let (frame, _) = exchange(
        &mut stream,
        &Frame::Have {
            digests: vec![digest.clone()],
        },
        &[],
    );
    match frame {
        Frame::HaveAck { missing } => assert!(missing.is_empty(), "missing after put: {missing:?}"),
        other => panic!("expected HaveAck, got {other:?}"),
    }

    let (frame, got) = exchange(&mut stream, &Frame::Get { digest: digest.clone() }, &[]);
    match frame {
        Frame::GetAck { digest: got_digest } => assert_eq!(got_digest, digest),
        other => panic!("expected GetAck, got {other:?}"),
    }
    assert_eq!(got, payload, "GET bytes differ from PUT bytes");

    let bad_digest = sha256_hex(b"different bytes entirely");
    let (frame, _) = exchange(&mut stream, &Frame::Put { digest: bad_digest }, &payload);
    match frame {
        Frame::PutAck { ok, error } => {
            assert!(!ok, "mismatched digest must be rejected");
            assert!(error.is_some());
        }
        other => panic!("expected PutAck, got {other:?}"),
    }

    let (frame, _) = exchange(&mut stream, &Frame::Ping, &[]);
    match frame {
        Frame::Pong {
            slots_free,
            cache_bytes,
            cache_chunks,
            ..
        } => {
            assert_eq!(slots_free, 2);
            assert_eq!(cache_chunks, 1);
            assert_eq!(cache_bytes, payload.len() as u64);
        }
        other => panic!("expected Pong, got {other:?}"),
    }

    node.stop();
}

#[test]
fn token_mismatch_is_refused() {
    let node = spawn_node("token", &["--token", "s3cret", "--insecure"]);
    let port = node.tcp_port();
    let mut stream = plain_connect(port);

    let (frame, _) = exchange(
        &mut stream,
        &Frame::Hello {
            token: Some("wrong".to_string()),
        },
        &[],
    );
    match frame {
        Frame::Error { message } => {
            assert!(message.contains("token"), "unexpected error: {message}");
        }
        other => panic!("expected Error for bad token, got {other:?}"),
    }

    let mut stream = plain_connect(port);
    let (frame, _) = exchange(
        &mut stream,
        &Frame::Hello {
            token: Some("s3cret".to_string()),
        },
        &[],
    );
    match frame {
        Frame::HelloAck { .. } => {}
        other => panic!("expected HelloAck for good token, got {other:?}"),
    }

    node.stop();
}

#[test]
fn ram_storage_stats_reported_and_shutdown_summary() {
    let node = spawn_node("ramstats", &["--insecure", "--ram-limit-mb", "64"]);
    let port = node.tcp_port();
    let mut stream = plain_connect(port);
    let (frame, _) = exchange(&mut stream, &Frame::Hello { token: None }, &[]);
    assert!(matches!(frame, Frame::HelloAck { .. }), "{frame:?}");

    let payload = b"ram stats chunk payload".to_vec();
    let digest = sha256_hex(&payload);
    let (frame, _) = exchange(&mut stream, &Frame::Put { digest }, &payload);
    assert!(
        matches!(frame, Frame::PutAck { ok: true, .. }),
        "{frame:?}"
    );
    let (frame, _) = exchange(&mut stream, &Frame::Ping, &[]);
    match frame {
        Frame::Pong {
            cache_bytes,
            cache_chunks,
            slots_free,
            ..
        } => {
            assert_eq!(cache_chunks, 1);
            assert_eq!(cache_bytes, payload.len() as u64);
            assert_eq!(slots_free, 2);
        }
        other => panic!("expected Pong, got {other:?}"),
    }
    drop(stream);

    let lines = node.stop();
    let joined = lines.join("\n");
    assert!(joined.contains("shutdown:"), "no shutdown summary:\n{joined}");
    assert!(
        joined.contains("cache discarded (ram storage)"),
        "no cache discard line:\n{joined}"
    );
    assert!(
        joined.contains("scratch wiped"),
        "no scratch line:\n{joined}"
    );
}
