use diagnostics::{Code, Diagnostic};
use sha2::Digest;
use std::path::Path;

pub struct Sha256 {
    inner: sha2::Sha256,
}

impl Default for Sha256 {
    fn default() -> Sha256 {
        Sha256::new()
    }
}

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 { inner: sha2::Sha256::new() }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.inner.update(bytes);
    }

    pub fn finish(self) -> [u8; 32] {
        let digest = self.inner.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    pub fn hexdigest(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        hex_of(&h.finish())
    }
}

pub fn hex_of(digest: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap_or('0'));
    }
    out
}

pub struct DigestEntry {
    pub name: String,
    pub size: u64,
    pub dir: bool,
    pub chunks: Vec<String>,
}

fn hex_byte(hi: u8, lo: u8) -> Result<u8, Diagnostic> {
    let digit = |b: u8| -> Result<u8, Diagnostic> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            b'A'..=b'F' => Ok(b - b'A' + 10),
            _ => Err(Diagnostic::new(Code::E108, "manifest digest holds a non-hex chunk hash")),
        }
    };
    Ok((digit(hi)? << 4) | digit(lo)?)
}

fn for_each_digest_entry<'a>(
    entries: impl IntoIterator<Item = (&'a str, u64, bool, &'a [String])>,
    emit: &mut dyn FnMut(&[u8]),
) -> Result<(), Diagnostic> {
    for (name, size, dir, chunks) in entries {
        let name = name.as_bytes();
        emit(&(name.len() as u32).to_le_bytes());
        emit(name);
        emit(&size.to_le_bytes());
        emit(&[if dir { 1 } else { 0 }]);
        emit(&(chunks.len() as u32).to_le_bytes());
        for h in chunks {
            let raw = h.as_bytes();
            if raw.len() != 64 {
                return Err(Diagnostic::new(Code::E108, "manifest digest holds a malformed chunk hash"));
            }
            let mut decoded = [0u8; 32];
            for i in 0..32 {
                decoded[i] = hex_byte(raw[2 * i], raw[2 * i + 1])?;
            }
            emit(&decoded);
        }
    }
    Ok(())
}

// The version identity: sha256 over the canonical entry bytes, one entry
// after the other in stored order. Byte-identical with the registry
// server's `manifestDigestBytes` (`website/src/lib/server/chunks.ts`);
// the golden vectors in both test suites pin the encoding.
pub fn manifest_digest_bytes(entries: &[DigestEntry]) -> Result<Vec<u8>, Diagnostic> {
    let mut out = Vec::new();
    let mut emit = |bytes: &[u8]| out.extend_from_slice(bytes);
    for_each_digest_entry(
        entries.iter().map(|e| (e.name.as_str(), e.size, e.dir, e.chunks.as_slice())),
        &mut emit,
    )?;
    Ok(out)
}

pub fn manifest_digest_hex(entries: &[DigestEntry]) -> Result<String, Diagnostic> {
    Ok(Sha256::hexdigest(&manifest_digest_bytes(entries)?))
}

pub fn manifest_digest_hex_borrowed(
    entries: &[(&str, u64, bool, &[String])],
) -> Result<String, Diagnostic> {
    let mut h = Sha256::new();
    let mut emit = |bytes: &[u8]| h.update(bytes);
    for_each_digest_entry(entries.iter().copied(), &mut emit)?;
    Ok(hex_of(&h.finish()))
}

fn rel_unix(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts: Vec<String> = Vec::new();
    for c in rel.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn excluded(name: &str) -> bool {
    name == ".git" || name == "target" || name == "tests" || name.starts_with('.')
}

pub fn compute_package_checksum(dir: &Path) -> Result<String, Diagnostic> {
    let root = std::fs::canonicalize(dir)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", dir.display())))?;
    let mut files: Vec<String> = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        let entries = std::fs::read_dir(&d)
            .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", d.display())))?;
        for entry in entries {
            let entry = entry.map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", d.display()))
            })?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let ft = entry.file_type().map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", path.display()))
            })?;
            if ft.is_dir() {
                if !excluded(&name) {
                    stack.push(path);
                }
            } else if ft.is_file() {
                let is_manifest = name == crate::project::MANIFEST_FILE;
                let is_source = name.ends_with(".rnx");
                if is_manifest || is_source {
                    match rel_unix(&root, &path) {
                        Some(rel) => files.push(rel),
                        None => continue,
                    }
                }
            }
        }
    }
    files.sort();
    let mut h = Sha256::new();
    for rel in &files {
        h.update(rel.as_bytes());
        h.update(&[0x00]);
        let bytes = std::fs::read(root.join(rel)).map_err(|e| {
            Diagnostic::new(Code::E108, format!("cannot read `{rel}`: {e}"))
        })?;
        h.update(&bytes);
    }
    Ok(hex_of(&h.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            Sha256::hexdigest(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            Sha256::hexdigest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            Sha256::hexdigest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let mut h = Sha256::new();
        h.update(b"a");
        h.update(b"bc");
        assert_eq!(
            hex_of(&h.finish()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn package_checksum_is_deterministic_and_sensitive() {
        let base = crate::scratch::dir("sum");
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::write(base.join("Project.config"), "[project]\nname = \"s\"\nversion = \"1\"\n").unwrap();
        std::fs::write(base.join("src").join("main.rnx"), "fn Main(): Int { return 1; }\n").unwrap();
        let first = compute_package_checksum(&base).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(compute_package_checksum(&base).unwrap(), first);
        std::fs::write(base.join("src").join("main.rnx"), "fn Main(): Int { return 2; }\n").unwrap();
        assert_ne!(compute_package_checksum(&base).unwrap(), first);
    }

    #[test]
    fn manifest_digest_matches_server_golden() {
        let entries = vec![
            DigestEntry { name: "Project.config".to_string(), size: 7, dir: false, chunks: vec!["ab".repeat(32)] },
            DigestEntry {
                name: "src/main.rnx".to_string(),
                size: 3,
                dir: false,
                chunks: vec!["cd".repeat(32), "ef".repeat(32)],
            },
        ];
        let bytes = manifest_digest_bytes(&entries).unwrap();
        assert_eq!(
            bytes[..32].iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "0e00000050726f6a6563742e636f6e66696707000000000000000001000000ab"
        );
        assert_eq!(
            manifest_digest_hex(&entries).unwrap(),
            "ca56370c89bc36239f29b98d936594fa3ddb6558ae693343511f3bfe8025b1e6"
        );
    }

    #[test]
    fn manifest_digest_order_and_case() {
        let fwd = manifest_digest_hex(&[one_data(), two_data()]).unwrap();
        let rev = manifest_digest_hex(&[two_data(), one_data()]).unwrap();
        assert_ne!(fwd, rev);
        let upper = DigestEntry { name: "a.txt".to_string(), size: 5, dir: false, chunks: vec!["AB".repeat(32)] };
        let lower = DigestEntry { name: "a.txt".to_string(), size: 5, dir: false, chunks: vec!["ab".repeat(32)] };
        assert_eq!(manifest_digest_hex(&[upper]).unwrap(), manifest_digest_hex(&[lower]).unwrap());
        let bad = DigestEntry { name: "a.txt".to_string(), size: 5, dir: false, chunks: vec!["zz".repeat(32)] };
        assert!(manifest_digest_hex(&[bad]).is_err());
    }

    #[test]
    fn manifest_digest_borrowed_matches_owned() {
        let owned = vec![
            DigestEntry { name: "Project.config".to_string(), size: 7, dir: false, chunks: vec!["ab".repeat(32)] },
            DigestEntry {
                name: "src/main.rnx".to_string(),
                size: 3,
                dir: false,
                chunks: vec!["CD".repeat(32), "ef".repeat(32)],
            },
            DigestEntry { name: "b/".to_string(), size: 0, dir: true, chunks: vec![] },
            DigestEntry {
                name: "src/\u{fc}\u{ef}e.rnx".to_string(),
                size: 5,
                dir: false,
                chunks: vec!["00".repeat(32)],
            },
        ];
        let borrowed: Vec<(&str, u64, bool, &[String])> =
            owned.iter().map(|e| (e.name.as_str(), e.size, e.dir, e.chunks.as_slice())).collect();
        assert_eq!(manifest_digest_hex_borrowed(&borrowed).unwrap(), manifest_digest_hex(&owned).unwrap());
        assert_eq!(manifest_digest_hex_borrowed(&[]).unwrap(), manifest_digest_hex(&[]).unwrap());
        let bad_owned = vec![DigestEntry {
            name: "a.txt".to_string(),
            size: 5,
            dir: false,
            chunks: vec!["zz".repeat(32)],
        }];
        let bad_borrowed: Vec<(&str, u64, bool, &[String])> =
            bad_owned.iter().map(|e| (e.name.as_str(), e.size, e.dir, e.chunks.as_slice())).collect();
        assert!(manifest_digest_hex(&bad_owned).is_err());
        assert!(manifest_digest_hex_borrowed(&bad_borrowed).is_err());
        let short_owned = vec![DigestEntry {
            name: "a.txt".to_string(),
            size: 5,
            dir: false,
            chunks: vec!["ab".repeat(31)],
        }];
        let short_borrowed: Vec<(&str, u64, bool, &[String])> =
            short_owned.iter().map(|e| (e.name.as_str(), e.size, e.dir, e.chunks.as_slice())).collect();
        assert!(manifest_digest_hex(&short_owned).is_err());
        assert!(manifest_digest_hex_borrowed(&short_borrowed).is_err());
    }
}

#[cfg(test)]
fn one_data() -> DigestEntry {
    DigestEntry { name: "a.txt".to_string(), size: 5, dir: false, chunks: vec!["00".repeat(32)] }
}

#[cfg(test)]
fn two_data() -> DigestEntry {
    DigestEntry { name: "b/".to_string(), size: 0, dir: true, chunks: vec![] }
}
