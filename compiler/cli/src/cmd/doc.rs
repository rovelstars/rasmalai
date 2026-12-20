use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn run_doc(package: Option<String>, open: bool, no_deps: bool, all: bool, json: bool, serve: bool, out_dir: Option<std::path::PathBuf>, stdlib: bool, quiet: bool) {
            let include_private = all;
            let theme = diagnostics::theme::AuraTheme::active();
            let cwd = std::env::current_dir().unwrap_or_else(|e| {
                eprintln!("error: cannot read working directory: {e}");
                std::process::exit(1);
            });
            if json && serve {
                eprintln!("error: `--json` and `--serve` cannot be combined; `--serve` serves the HTML site");
                std::process::exit(1);
            }
            if json && stdlib {
                let dir = out_dir
                    .unwrap_or_else(|| cwd.join("target").join("doc"));
                match cli::generate_stdlib_docs_json(&dir) {
                    Ok(path) => {
                        if !quiet {
                            println!(
                                "{} {}.",
                                theme.paint(
                                    diagnostics::theme::AuraColor::Purple,
                                    "Docs written to"
                                ),
                                theme.paint(
                                    diagnostics::theme::AuraColor::Cyan,
                                    &path.display().to_string()
                                )
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            if json {
                match cli::generate_docs_json(&cwd, package.as_deref(), no_deps, include_private) {
                    Ok(path) => {
                        if !quiet {
                            println!(
                                "{} {}.",
                                theme.paint(
                                    diagnostics::theme::AuraColor::Purple,
                                    "Docs written to"
                                ),
                                theme.paint(
                                    diagnostics::theme::AuraColor::Cyan,
                                    &path.display().to_string()
                                )
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            match cli::generate_docs(&cwd, package.as_deref(), no_deps, include_private) {
                Ok(index) => {
                    if serve {
                        let out_root = index
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_else(|| PathBuf::from("."));
                        if let Err(e) = serve_docs(&out_root, open) {
                            eprintln!("error: cannot serve docs: {e}");
                            std::process::exit(1);
                        }
                        return;
                    }
                    if !quiet {
                        println!(
                            "{} {}.",
                            theme.paint(
                                diagnostics::theme::AuraColor::Purple,
                                "Docs written to"
                            ),
                            theme.paint(
                                diagnostics::theme::AuraColor::Cyan,
                                &index.display().to_string()
                            )
                        );
                    }
                    if open && open_browser(&index).is_err() {
                        eprintln!("warning: could not open {}", index.display());
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
}

fn serve_docs(out_root: &Path, open: bool) -> std::io::Result<()> {
    let root = std::fs::canonicalize(out_root)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{port}/");
    println!("Serving docs at {url}");
    let _ = std::io::stdout().flush();
    if open && open_browser(Path::new(&url)).is_err() {
        eprintln!("warning: could not open {url}");
    }
    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                handle_request(&mut stream, &root);
            }
            Err(_) => continue,
        }
    }
    Ok(())
}

fn handle_request(stream: &mut TcpStream, root: &Path) {
    let request_line = match read_request_line(stream) {
        Some(line) => line,
        None => return,
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() {
        write_response(stream, 400, "Bad Request", "text/plain; charset=utf-8", b"400 Bad Request\n", false);
        return;
    }
    let head = method == "HEAD";
    if method != "GET" && !head {
        write_response_allow(stream, 405, "Method Not Allowed", "text/plain; charset=utf-8", b"405 Method Not Allowed\n", false, Some("GET, HEAD"));
        return;
    }
    let path = target.split(['?', '#']).next().unwrap_or("/");
    let decoded = match percent_decode(path) {
        Some(decoded) => decoded,
        None => {
            write_response(stream, 400, "Bad Request", "text/plain; charset=utf-8", b"400 Bad Request\n", head);
            return;
        }
    };
    if decoded.contains('\0') {
        write_response(stream, 400, "Bad Request", "text/plain; charset=utf-8", b"400 Bad Request\n", head);
        return;
    }
    let mut segments: Vec<&str> = Vec::new();
    let mut traversal = false;
    for segment in decoded.split('/') {
        match segment {
            "" | "." => {}
            ".." => traversal = true,
            other => segments.push(other),
        }
    }
    if traversal {
        write_response(stream, 404, "Not Found", "text/plain; charset=utf-8", b"404 Not Found\n", head);
        return;
    }
    if segments.is_empty() || decoded.ends_with('/') {
        segments.push("index.html");
    }
    let mut candidate = root.to_path_buf();
    for segment in &segments {
        candidate.push(segment);
    }
    let resolved = match resolve_under_root(root, &candidate) {
        Some(path) => path,
        None => {
            write_response(stream, 404, "Not Found", "text/plain; charset=utf-8", b"404 Not Found\n", head);
            return;
        }
    };
    let resolved = if resolved.is_dir() {
        match resolve_under_root(root, &resolved.join("index.html")) {
            Some(path) if path.is_file() => path,
            _ => {
                write_response(stream, 404, "Not Found", "text/plain; charset=utf-8", b"404 Not Found\n", head);
                return;
            }
        }
    } else if resolved.is_file() {
        resolved
    } else {
        write_response(stream, 404, "Not Found", "text/plain; charset=utf-8", b"404 Not Found\n", head);
        return;
    };
    match std::fs::read(&resolved) {
        Ok(body) => {
            let content_type = content_type_for(&resolved);
            write_response(stream, 200, "OK", content_type, &body, head);
        }
        Err(_) => {
            write_response(stream, 404, "Not Found", "text/plain; charset=utf-8", b"404 Not Found\n", head);
        }
    }
}

fn resolve_under_root(root: &Path, candidate: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(candidate).ok()?;
    if canonical.starts_with(root) {
        Some(canonical)
    } else {
        None
    }
}

fn read_request_line(stream: &mut TcpStream) -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 64 * 1024 {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&buf);
    let line = text.lines().next()?;
    Some(line.trim().to_string())
}

fn write_response(stream: &mut TcpStream, status: u16, reason: &str, content_type: &str, body: &[u8], head: bool) {
    write_response_allow(stream, status, reason, content_type, body, head, None);
}

fn write_response_allow(stream: &mut TcpStream, status: u16, reason: &str, content_type: &str, body: &[u8], head: bool, allow: Option<&str>) {
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(allow) = allow {
        header.push_str(&format!("Allow: {allow}\r\n"));
    }
    header.push_str("\r\n");
    let _ = stream.write_all(header.as_bytes());
    if !head {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn content_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decodes_traversal() {
        assert_eq!(percent_decode("/%2e%2e/secret").unwrap(), "/../secret");
        assert_eq!(percent_decode("/a%20b").unwrap(), "/a b");
        assert!(percent_decode("/%zz").is_none());
        assert!(percent_decode("/%2").is_none());
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type_for(Path::new("x.html")), "text/html; charset=utf-8");
        assert_eq!(content_type_for(Path::new("x.css")), "text/css; charset=utf-8");
        assert_eq!(content_type_for(Path::new("x.js")), "text/javascript; charset=utf-8");
        assert_eq!(content_type_for(Path::new("x.json")), "application/json");
        assert_eq!(content_type_for(Path::new("x.md")), "text/markdown; charset=utf-8");
        assert_eq!(content_type_for(Path::new("x.png")), "image/png");
        assert_eq!(content_type_for(Path::new("x.svg")), "image/svg+xml");
        assert_eq!(content_type_for(Path::new("x.txt")), "text/plain; charset=utf-8");
        assert_eq!(content_type_for(Path::new("x.bin")), "application/octet-stream");
    }
}
