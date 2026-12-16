use diagnostics::{Code, Diagnostic};
use frontend::fetch::{ca_cert_fs_path, ManifestReply, RegistryAuth, RegistryReply, RegistryTransport};
use std::collections::BTreeMap;
#[cfg(test)]
use std::path::PathBuf;

const REQUEST_TIMEOUT_SECS: u64 = 30;
const CONNECT_TIMEOUT_SECS: u64 = 5;
const MAX_DOWNLOAD_BYTES: usize = 8 * 1024 * 1024;

#[cfg(not(target_arch = "wasm32"))]
pub fn load_ca_cert(raw: &str) -> Result<reqwest::Certificate, Diagnostic> {
    let path = ca_cert_fs_path(raw);
    let bytes = std::fs::read(&path).map_err(|e| {
        Diagnostic::new(
            Code::E108,
            format!("cannot read CA file `{}`: {e}", path.display()),
        )
        .with_hint("check `ca_cert` for this registry points at a readable PEM file")
    })?;
    let invalid = || {
        Diagnostic::new(
            Code::E108,
            format!("CA file `{}` is not a valid PEM certificate", path.display()),
        )
        .with_hint("check `ca_cert` for this registry points at a PEM-encoded root certificate")
    };
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Err(invalid());
    }
    if !bytes.windows(b"-----BEGIN CERTIFICATE-----".len()).any(|w| w == b"-----BEGIN CERTIFICATE-----") {
        return Err(invalid());
    }
    let cert = reqwest::Certificate::from_pem(&bytes).map_err(|_| invalid())?;
    // The rustls backend stores the bytes without parsing, so force the
    // parse now with a throwaway client: this runs the same root-store
    // load the real client will do, and a bad file fails here with the
    // file named instead of as an obscure TLS error later.
    reqwest::blocking::Client::builder()
        .add_root_certificate(cert.clone())
        .build()
        .map_err(|_| invalid())?;
    Ok(cert)
}

// One session per host, many streams on it: the chunk reads of a cold
// seed share one handshake instead of paying one per request.
#[cfg(not(target_arch = "wasm32"))]
static CA_CLIENTS: std::sync::Mutex<BTreeMap<String, reqwest::blocking::Client>> =
    std::sync::Mutex::new(BTreeMap::new());

#[cfg(not(target_arch = "wasm32"))]
static REGISTRY_CLIENT_BUILDS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How many reqwest blocking clients this process has built. Building one
/// spawns the TLS runtime thread, so commands that never touch the registry
/// must leave this at zero.
pub fn registry_client_builds() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        REGISTRY_CLIENT_BUILDS.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_registry_client(ca_cert: Option<&str>) -> Result<reqwest::blocking::Client, Diagnostic> {
    REGISTRY_CLIENT_BUILDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .connect_timeout(std::time::Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .user_agent("rnx");
    if let Some(raw) = ca_cert {
        builder = builder.add_root_certificate(load_ca_cert(raw)?);
    }
    builder.build().map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot start the registry client: {e}"))
    })
}

#[cfg(not(target_arch = "wasm32"))]
struct H2Transport {
    default: std::sync::OnceLock<Option<reqwest::blocking::Client>>,
    default_builds: std::sync::atomic::AtomicUsize,
}

#[cfg(not(target_arch = "wasm32"))]
impl H2Transport {
    fn new() -> H2Transport {
        H2Transport {
            default: std::sync::OnceLock::new(),
            default_builds: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn default_client(&self) -> Option<&reqwest::blocking::Client> {
        self.default
            .get_or_init(|| {
                self.default_builds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                build_registry_client(None).ok()
            })
            .as_ref()
    }

    fn client_for(
        &self,
        auth: &RegistryAuth,
    ) -> Result<Option<reqwest::blocking::Client>, Diagnostic> {
        let Some(raw) = auth.ca_cert.as_deref() else {
            return Ok(self.default_client().cloned());
        };
        if let Some(hit) = CA_CLIENTS.lock().unwrap_or_else(|e| e.into_inner()).get(raw) {
            return Ok(Some(hit.clone()));
        }
        let client = build_registry_client(Some(raw))?;
        CA_CLIENTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(raw.to_string(), client.clone());
        Ok(Some(client))
    }

    fn reply(
        what: &str,
        result: Result<reqwest::blocking::Response, reqwest::Error>,
    ) -> Result<(RegistryReply, Option<String>), Diagnostic> {
        use std::io::Read;
        let response = result.map_err(|e| {
            if e.is_timeout() {
                Diagnostic::new(
                    Code::E108,
                    format!("{what} timed out after {REQUEST_TIMEOUT_SECS}s"),
                )
            } else {
                Diagnostic::new(Code::E108, format!("{what} failed: {}", reqwest_chain(&e)))
            }
        })?;
        let status = response.status().as_u16();
        let spec_header = response
            .headers()
            .get("rnx-registry-spec")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let content_encoding = response
            .headers()
            .get("content-encoding")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string());
        let mut body = Vec::new();
        response
            .take((MAX_DOWNLOAD_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|e| Diagnostic::new(Code::E108, format!("{what} failed: {e}")))?;
        if body.len() > MAX_DOWNLOAD_BYTES {
            return Err(Diagnostic::new(Code::E108, "registry response too large"));
        }
        Ok((RegistryReply { status, spec_header, body }, content_encoding))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl RegistryTransport for H2Transport {
    fn get(&self, url: &str, auth: &RegistryAuth) -> Result<RegistryReply, Diagnostic> {
        let Some(client) = self.client_for(auth)? else {
            return frontend::fetch::default_transport().get(url, auth);
        };
        let mut req = client.get(url).header("Accept", "application/json");
        if let Some(header) = auth.bearer_header() {
            req = req.header("Authorization", header);
        }
        let result = req.send();
        Self::reply("registry request", result).map(|(reply, _)| reply)
    }

    fn post_json(&self, url: &str, body: &str, auth: &RegistryAuth) -> Result<RegistryReply, Diagnostic> {
        let Some(client) = self.client_for(auth)? else {
            return frontend::fetch::default_transport().post_json(url, body, auth);
        };
        let mut req = client
            .post(url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .body(body.to_string());
        if let Some(header) = auth.bearer_header() {
            req = req.header("Authorization", header);
        }
        let result = req.send();
        Self::reply("registry request", result).map(|(reply, _)| reply)
    }

    fn manifest_get(&self, url: &str, auth: &RegistryAuth) -> Result<ManifestReply, Diagnostic> {
        let Some(client) = self.client_for(auth)? else {
            return frontend::fetch::default_transport().manifest_get(url, auth);
        };
        let mut req = client
            .get(url)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "gzip");
        if let Some(header) = auth.bearer_header() {
            req = req.header("Authorization", header);
        }
        let result = req.send();
        let (reply, content_encoding) = Self::reply("registry request", result)?;
        Ok(ManifestReply { reply, content_encoding })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn reqwest_chain(error: &reqwest::Error) -> String {
    use std::error::Error;
    let mut out = error.to_string();
    let mut next = error.source();
    while let Some(source) = next {
        out.push_str(": ");
        out.push_str(&source.to_string());
        next = source.source();
    }
    out
}

pub fn http2_transport() -> std::sync::Arc<dyn RegistryTransport> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static CLIENT: std::sync::OnceLock<std::sync::Arc<dyn RegistryTransport>> =
            std::sync::OnceLock::new();
        CLIENT.get_or_init(|| std::sync::Arc::new(H2Transport::new())).clone()
    }
    #[cfg(target_arch = "wasm32")]
    {
        frontend::fetch::default_transport()
    }
}

/// Installs the built-in HTTP/2 client. The registry answers ALPN with
/// h2, so one session per host carries the whole chunk burst of a cold
/// seed: the streams multiplex over it instead of every request paying
/// its own handshake. Installing builds nothing: the reqwest client (and
/// its runtime thread) is created on the first actual request.
pub fn install_http2_transport() {
    frontend::fetch::set_registry_transport(http2_transport());
}

#[cfg(test)]
const TEST_CA_PEM: &str = concat!(
        "-----BEGIN CERTIFICATE-----\n",
        "MIIDDTCCAfWgAwIBAgIUdWih3/71Dj74u64DIoGHx0uQ2M8wDQYJKoZIhvcNAQEL\n",
        "BQAwFjEUMBIGA1UEAwwLcm54LXRlc3QtY2EwHhcNMjYxMDI4MTEzMDI0WhcNMzYx\n",
        "MDI1MTEzMDI0WjAWMRQwEgYDVQQDDAtybngtdGVzdC1jYTCCASIwDQYJKoZIhvcN\n",
        "AQEBBQADggEPADCCAQoCggEBAOODVObYvvXch4wJYTAv9Scvoe3rW20NnJUKDa/O\n",
        "wA5FSEP0Y7rOE6/gZpWqnBWCc1kVINYz8a2kNM6UGNAcF1zHoUjtQPPOvm88XfzQ\n",
        "fgTvr8/3AFNsznJwHVVZZSdIKsZLTjpGzJkyTU9yYW55LkGTenl+UaKMyWFZ5hm1\n",
        "5dkrQK5f5wH325PZsKRW5YxWGUHclFjBrWNYB7X1TEWZk8t4yZgEktXR+zrUhJg2\n",
        "LzPfrRoTAufPGKTPrkbekdxBeIk2D/SrwL8Rebyey8e0YES1bB9YRFmUZLOjZYga\n",
        "ky46yM1EiXfXSne6MuWFJ7OSWT8q61NmZTA0Lj2ZemCR/qMCAwEAAaNTMFEwHQYD\n",
        "VR0OBBYEFOuzsfVRBI8xqZRP2TUnbA8IbwkOMB8GA1UdIwQYMBaAFOuzsfVRBI8x\n",
        "qZRP2TUnbA8IbwkOMA8GA1UdEwEB/wQFMAMBAf8wDQYJKoZIhvcNAQELBQADggEB\n",
        "AIPfCBbADPg1bbk5HJ2TS+/V8GA4Rbh3Prjln6TgYwRwkFMY2n+JnGBvqHbId75S\n",
        "i8uLyJ9EvtvEFJiSTb1hkMFmfsoPRBISmsfpeWyIvrSC44nKbzmx1cv9NTxnHwNU\n",
        "tyQPbxbvlh4NuPKnHHp5XczO5q8YPti3G/8+NoQHCnERO2YlaSK1EbELhuADVm+p\n",
        "rUtCl2FbVh2UcdxwRUVEKiLfjTYDDv7BK+1sbWbg72tDPdGbrpqfbq6ZF/hj2GrT\n",
        "ncPQ8DdSL100p8ZzG0NBMx7zlmCWz16CqbDA4XVYsfdv9fENoiHHCOprjKS9qiNE\n",
        "Jwx5VbwyD57Lkj+U51L3lJc=\n",
        "-----END CERTIFICATE-----\n",
    );

#[cfg(test)]
mod tests {
    use super::*;
    use frontend::fetch::{ManifestReply, RegistryAuth, RegistryReply, RegistryTransport};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn temp_pem(tag: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("rnx-registry-test-{}-{tag}.pem", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn auth_ca_cert_loads_and_builds_a_client() {
        let pem_path = temp_pem("good-ca", TEST_CA_PEM);
        let raw = pem_path.to_str().unwrap();
        let auth = RegistryAuth {
            base: "https://example.invalid".to_string(),
            token_env: None,
            ca_cert: Some(raw.to_string()),
        };
        assert!(auth.ca_cert.is_some());
        load_ca_cert(raw).unwrap();
        build_registry_client(Some(raw)).unwrap();
        build_registry_client(None).unwrap();
        let _ = std::fs::remove_file(&pem_path);
    }

    #[test]
    fn h2_transport_builds_its_client_on_first_request_only() {
        let transport = H2Transport::new();
        assert_eq!(transport.default_builds.load(std::sync::atomic::Ordering::SeqCst), 0);
        let auth = RegistryAuth::none("http://127.0.0.1:9");
        let _ = transport.get("http://127.0.0.1:9/api/version", &auth);
        assert_eq!(transport.default_builds.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = transport.get("http://127.0.0.1:9/api/version", &auth);
        assert_eq!(transport.default_builds.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn auth_ca_cert_missing_file_is_actionable() {
        let missing = "/nonexistent-dir-rnx-test/missing-ca.pem";
        let err = load_ca_cert(missing).unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E108);
        assert!(err.message.contains(missing), "{}", err.message);
        assert!(err.hint.as_deref().unwrap_or_default().contains("ca_cert"), "{err:?}");
        let err = build_registry_client(Some(missing)).unwrap_err();
        assert!(err.message.contains(missing), "{}", err.message);
    }

    #[test]
    fn auth_ca_cert_garbage_is_rejected_without_echo() {
        for (tag, contents) in [
            ("plain", "not-a-certificate-rnx-probe-7721"),
            ("armored", "-----BEGIN CERTIFICATE-----\n!!!not-base64!!!\n-----END CERTIFICATE-----\n"),
        ] {
            let path = temp_pem(tag, contents);
            let raw = path.to_str().unwrap();
            let err = load_ca_cert(raw).unwrap_err();
            assert_eq!(err.code, diagnostics::Code::E108);
            assert!(err.message.contains(raw), "{tag}: {}", err.message);
            assert!(!err.message.contains(contents), "{tag}: {}", err.message);
            assert!(!format!("{err:?}").contains(contents), "{tag}");
            let err = build_registry_client(Some(raw)).unwrap_err();
            assert!(err.message.contains(raw), "{tag}: {}", err.message);
            assert!(!err.message.contains(contents), "{tag}: {}", err.message);
            let _ = std::fs::remove_file(&path);
        }
    }

    struct MockServer {
        base: String,
        requests: Arc<Mutex<Vec<(String, String, Vec<(String, String)>, Vec<u8>)>>>,
    }

    fn start_mock(manifest_body: Vec<u8>) -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests: Arc<Mutex<Vec<(String, String, Vec<(String, String)>, Vec<u8>)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let manifest_body = Arc::new(manifest_body);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let seen = seen.clone();
                let manifest_body = manifest_body.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        match stream.read(&mut byte) {
                            Ok(0) => break,
                            Ok(_) => head.push(byte[0]),
                            Err(_) => break,
                        }
                        if head.len() > 65536 { break; }
                    }
                    let text = String::from_utf8_lossy(&head).into_owned();
                    let mut lines = text.lines();
                    let request_line = lines.next().unwrap_or_default().to_string();
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_string();
                    let path = parts.next().unwrap_or_default().to_string();
                    let headers: Vec<(String, String)> = lines
                        .filter_map(|line| line.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
                        .collect();
                    let content_length = headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, v)| v.parse::<usize>().ok())
                        .unwrap_or(0)
                        .min(65536);
                    // Closing with unread request bytes sends RST instead of FIN, which can discard the response before the client reads it.
                    let mut request_body = vec![0u8; content_length];
                    let _ = stream.read_exact(&mut request_body);
                    seen.lock().unwrap_or_else(|e| e.into_inner()).push((method.clone(), path.clone(), headers, request_body));
                    let route = path.split('?').next().unwrap_or_default();
                    let (status, extra, body): (&str, String, Vec<u8>) = if route.ends_with("/api/version") {
                        ("200 OK", "rnx-registry-spec: 0\r\n".to_string(), br#"{"spec": 0}"#.to_vec())
                    } else if route.ends_with("/api/v0/resolve") {
                        ("200 OK", String::new(), b"{}".to_vec())
                    } else if route.ends_with("/chunks") {
                        ("200 OK", "content-encoding: gzip\r\n".to_string(), (*manifest_body).clone())
                    } else {
                        ("404 Not Found", String::new(), Vec::new())
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    let mut sink = [0u8; 1024];
                    loop {
                        match stream.read(&mut sink) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                    }
                });
            }
        });
        MockServer { base: format!("http://{addr}"), requests }
    }

    #[test]
    fn the_http2_transport_speaks_the_registry_protocol() {
        let manifest = br#"{"entries": []}"#.to_vec();
        let gz = frontend::gzip::compress_gzip(&manifest);
        let server = start_mock(gz.clone());
        let transport = H2Transport::new();
        let version = transport.get(&format!("{}/api/version", server.base), &RegistryAuth::none(&server.base)).unwrap();
        assert_eq!(version.status, 200);
        assert_eq!(version.spec_header.as_deref(), Some("0"));
        assert!(String::from_utf8_lossy(&version.body).contains("\"spec\": 0"));
        let resolved = transport.post_json(&format!("{}/api/v0/resolve", server.base), "{}", &RegistryAuth::none(&server.base)).unwrap();
        assert_eq!(resolved.status, 200);
        let manifest_reply: ManifestReply = transport
            .manifest_get(&format!("{}/api/v0/packages/test/interop@1.0.0/chunks", server.base), &RegistryAuth::none(&server.base))
            .unwrap();
        assert_eq!(manifest_reply.reply.status, 200);
        assert_eq!(manifest_reply.content_encoding.as_deref(), Some("gzip"));
        assert_eq!(manifest_reply.reply.body, gz);
        let mut manifests = 0;
        for (method, path, headers, body) in server.requests.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            let expected_body: &[u8] = if method == "POST" { b"{}" } else { b"" };
            assert_eq!(body.as_slice(), expected_body, "request body for {method} {path}");
            let asks_gzip = headers.iter().any(|(k, v)| {
                k.eq_ignore_ascii_case("accept-encoding") && v.trim().eq_ignore_ascii_case("gzip")
            });
            let route = path.split('?').next().unwrap_or_default();
            if method == "GET" && route.ends_with("/chunks") {
                assert!(asks_gzip, "the chunk manifest read must ask for gzip: {headers:?}");
                manifests += 1;
            } else {
                assert!(
                    !asks_gzip,
                    "only the chunk manifest read asks for gzip: {method} {path} {headers:?}"
                );
            }
        }
        assert_eq!(manifests, 1);
    }

    #[test]
    fn http2_transport_refused_connection_fails_fast_with_one_attempt() {
        struct Counting {
            inner: Arc<dyn RegistryTransport>,
            calls: Mutex<u32>,
        }
        impl RegistryTransport for Counting {
            fn get(&self, url: &str, auth: &RegistryAuth) -> Result<RegistryReply, Diagnostic> {
                *self.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                self.inner.get(url, auth)
            }
            fn post_json(&self, url: &str, body: &str, auth: &RegistryAuth) -> Result<RegistryReply, Diagnostic> {
                *self.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                self.inner.post_json(url, body, auth)
            }
        }
        struct RestoreTransport;
        impl Drop for RestoreTransport {
            fn drop(&mut self) {
                frontend::fetch::set_registry_transport(http2_transport());
            }
        }
        let _restore = RestoreTransport;
        let counting = Arc::new(Counting { inner: http2_transport(), calls: Mutex::new(0) });
        let probe = counting.clone();
        frontend::fetch::set_registry_transport(counting);
        let err = frontend::fetch::registry_get("http://127.0.0.1:9/api/version", "registry discovery").unwrap_err();
        assert_eq!(err.code, diagnostics::Code::E113);
        assert!(
            err.message.to_ascii_lowercase().contains("connection refused"),
            "{}",
            err.message
        );
        assert!(
            err.hint.as_deref().unwrap_or_default().contains("rnx download"),
            "{err:?}"
        );
        assert_eq!(
            *probe.calls.lock().unwrap_or_else(|e| e.into_inner()),
            1,
            "one attempt, no doomed retries"
        );
    }
}

