use diagnostics::{Code, Diagnostic};
use frontend::fetch::{parse_json, JsonValue};
use frontend::oci::ArtifactTransport;
use std::io::Read as _;

pub struct ReqwestArtifactTransport;

pub fn install_artifact_transport() {
    #[cfg(not(target_arch = "wasm32"))]
    frontend::oci::set_artifact_transport(std::sync::Arc::new(ReqwestArtifactTransport));
}

#[cfg(not(target_arch = "wasm32"))]
impl ArtifactTransport for ReqwestArtifactTransport {
    fn get(&self, url: &str, accept: &str, cap: usize, what: &str) -> Result<Vec<u8>, Diagnostic> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .user_agent("rnx")
        .build()
        .map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot start the artifact client: {e}"))
        })?;
    let response = client
        .get(url)
        .header("Accept", accept)
        .send()
        .map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("artifact origin unreachable ({what}: {e})"),
            )
        })?;
    if response.status().as_u16() != 401 {
        return read_artifact_response(response, cap, what);
    }
    let challenge = response
        .headers()
        .get("www-authenticate")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let credentials = oci_credentials();
    let bearer = registry_token(&client, &challenge, credentials.as_ref()).map_err(|e| {
        let mut error = Diagnostic::new(
            Code::E108,
            format!("artifact authentication failed: {}", e.message),
        );
        if credentials.is_none() {
            error = error.with_hint(format!(
                "the package may be private; set {} to a registry token, and {} when the registry needs a username",
                frontend::oci::OCI_TOKEN_ENV, frontend::oci::OCI_USERNAME_ENV
            ));
        }
        error
    })?;
    let response = client
        .get(url)
        .header("Accept", accept)
        .bearer_auth(bearer)
        .send()
        .map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("artifact origin unreachable ({what}: {e})"),
            )
        })?;
    read_artifact_response(response, cap, what)
}
}

#[cfg(not(target_arch = "wasm32"))]
fn read_artifact_response(
    response: reqwest::blocking::Response,
    cap: usize,
    what: &str,
) -> Result<Vec<u8>, Diagnostic> {
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(Diagnostic::new(
            Code::E108,
            format!("artifact origin unreachable ({what} answered HTTP {status})"),
        ));
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    response
        .take((cap + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("artifact origin unreachable ({what} unreadable: {e})"),
            )
        })?;
    if bytes.len() > cap {
        return Err(Diagnostic::new(
            Code::E108,
            format!("artifact {what} exceeds its size cap"),
        ));
    }
    Ok(bytes)
}

#[cfg(not(target_arch = "wasm32"))]
fn oci_credentials() -> Option<(String, String)> {
    let token = std::env::var(frontend::oci::OCI_TOKEN_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())?;
    let username = std::env::var(frontend::oci::OCI_USERNAME_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_default();
    Some((username, token))
}

#[cfg(not(target_arch = "wasm32"))]
fn registry_token(
    client: &reqwest::blocking::Client,
    challenge: &str,
    credentials: Option<&(String, String)>,
) -> Result<String, Diagnostic> {
    let (realm, service, scope) = parse_bearer_challenge(challenge);
    if realm.is_empty() {
        return Err(Diagnostic::new(
            Code::E108,
            "registry returned HTTP 401 without a bearer challenge",
        ));
    }
    let mut url = realm;
    let mut separator = if url.contains('?') { '&' } else { '?' };
    if !service.is_empty() {
        url.push(separator);
        url.push_str("service=");
        url.push_str(&encode_query(&service));
        separator = '&';
    }
    if !scope.is_empty() {
        url.push(separator);
        url.push_str("scope=");
        url.push_str(&encode_query(&scope));
    }
    let mut request = client.get(&url);
    if let Some((username, token)) = credentials
        && !username.is_empty()
    {
        request = request.basic_auth(username, Some(token));
    }
    let response = request.send().map_err(|e| {
        Diagnostic::new(Code::E108, format!("token endpoint unreachable: {e}"))
    })?;
    if !response.status().is_success() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("token endpoint answered HTTP {}", response.status().as_u16()),
        ));
    }
    let bytes = response.bytes().map_err(|e| {
        Diagnostic::new(Code::E108, format!("cannot read the token response: {e}"))
    })?;
    let value: frontend::fetch::JsonValue = frontend::fetch::parse_json(&bytes)
        .map_err(|_| Diagnostic::new(Code::E108, "token response is not JSON"))?;
    value
        .get("token")
        .or_else(|| value.get("access_token"))
        .and_then(|token| token.as_str())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .ok_or_else(|| Diagnostic::new(Code::E108, "token response carries no token"))
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_bearer_challenge(value: &str) -> (String, String, String) {
    let rest = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
        .unwrap_or(value);
    let mut realm = String::new();
    let mut service = String::new();
    let mut scope = String::new();
    let mut quoted = false;
    let mut current = String::new();
    let mut parts = Vec::new();
    for c in rest.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            ',' if !quoted => {
                parts.push(current.trim().to_string());
                current.clear();
            }
            c => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    for part in parts {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_string();
        match key.trim().to_ascii_lowercase().as_str() {
            "realm" => realm = value,
            "service" => service = value,
            "scope" => scope = value,
            _ => {}
        }
    }
    (realm, service, scope)
}

#[cfg(not(target_arch = "wasm32"))]
fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[test]
    fn bearer_challenge_parses_realm_service_scope() {
        let (realm, service, scope) = parse_bearer_challenge(
            "Bearer realm=\"https://auth.example/token\",service=\"svc\",scope=\"repo:pull\"",
        );
        assert_eq!(realm, "https://auth.example/token");
        assert_eq!(service, "svc");
        assert_eq!(scope, "repo:pull");
    }

    #[test]
    fn reqwest_artifact_transport_follows_bearer_challenge() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().port();
        let token_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = token_paths.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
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
                let path = text
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                if path.starts_with("/token") {
                    seen.lock().unwrap_or_else(|e| e.into_inner()).push(path.clone());
                    let body = br#"{"token":"test-token"}"#;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                } else if text.to_ascii_lowercase().contains("authorization: bearer test-token") {
                    let body = b"blob-bytes";
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                } else {
                    let challenge = format!(
                        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer realm=\"http://127.0.0.1:{addr}/token\",service=\"svc\",scope=\"repo:pull\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(challenge.as_bytes());
                }
                let _ = stream.flush();
            }
        });
        let transport = ReqwestArtifactTransport;
        let url = format!("http://127.0.0.1:{addr}/v2/org/x/blobs/sha256:{}", "ab".repeat(32));
        let bytes = transport.get(&url, "application/octet-stream", 1024, "blob").unwrap();
        assert_eq!(bytes, b"blob-bytes");
        let token_paths = token_paths.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(token_paths.len(), 1, "{token_paths:?}");
        assert!(token_paths[0].contains("service=svc"), "{}", token_paths[0]);
        assert!(token_paths[0].contains("scope=repo%3Apull"), "{}", token_paths[0]);
    }
}

