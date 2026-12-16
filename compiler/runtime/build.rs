use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

// Deps whose objects are merged into the archive so it links standalone
// under a system linker. Must stay in sync with bundle/Cargo.toml.
const MERGE_DEPS: [&str; 9] = [
    "mio",
    "log",
    "rustls",
    "webpki_roots",
    "regex",
    "regex_automata",
    "regex_syntax",
    "aho_corasick",
    "memchr",
];

fn run(cmd: &mut Command, what: &str) {
    let status = cmd.status().unwrap_or_else(|e| panic!("spawn {what}: {e}"));
    assert!(status.success(), "{what} failed");
}

fn panic_backtrace_enabled() -> bool {
    std::env::var_os("CARGO_FEATURE_PANIC_BACKTRACE").is_some()
}

fn freestanding_enabled() -> bool {
    std::env::var_os("CARGO_FEATURE_FREESTANDING").is_some()
}

fn is_none_target(target: &str) -> bool {
    target.ends_with("-none") || target.contains("-none-")
}

fn runtime_bitcode_enabled() -> bool {
    std::env::var("RNX_RUNTIME_BITCODE").ok().as_deref() == Some("1")
}

// OUT_DIR (<target>/<profile>/build/<unit>/out) to <target>.
fn workspace_target_dir(out_dir: &Path) -> Option<PathBuf> {
    let mut cur = out_dir.to_path_buf();
    loop {
        if cur.file_name().map(|n| n == "build").unwrap_or(false) {
            return cur.parent()?.parent().map(|p| p.to_path_buf());
        }
        cur = cur.parent()?.to_path_buf();
    }
}

// Profile dir (<target>/<profile>) above OUT_DIR: artifacts placed here sit
// next to the `rnx` binary so dev-mode dynamic linking finds them on disk.
fn profile_dir(out_dir: &Path, target_dir: &Path) -> Option<PathBuf> {
    let rel = out_dir.strip_prefix(target_dir).ok()?;
    let first = rel.iter().next()?;
    Some(target_dir.join(first))
}

fn run_command_output(cmd: &mut Command, what: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("spawn {what}: {e}"));
    assert!(
        out.status.success(),
        "{what} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("bundle cargo output is utf-8")
}

// Direct rustc for wasm: reactor_stub code needs no third-party crates,
// matching the previous silent-skip behavior when no rlibs were found.
fn build_wasm_archive(src: &Path, archive: &Path, target: &str) {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let mut cmd = Command::new(&rustc);
    cmd.env("CARGO_PKG_VERSION", env!("CARGO_PKG_VERSION"));
    cmd.args([
        "--edition=2024",
        "--crate-type=staticlib",
        "--crate-name",
        "runtime_native",
        "--cfg",
        "reactor_stub",
        "--cfg",
        "feature=\"native-bundle\"",
        "--target",
        target,
    ]);
    cmd.arg(src).arg("-o").arg(archive).args([
        "-C",
        "opt-level=2",
        "-C",
        "debuginfo=0",
        "-C",
        "panic=abort",
        "-C",
        "codegen-units=1",
    ]);
    if panic_backtrace_enabled() {
        cmd.args(["--cfg", "rnx_panic_backtrace"]);
    }
    run(&mut cmd, "run rustc for runtime archive");
    assert!(archive.exists(), "runtime archive build failed");
}

// Host-CPU codegen flags safe to forward into the hermetic bundle build.
// RNX_RUNTIME_TARGET_CPU (e.g. "native") is the explicit opt-in used by
// benchmarking; an explicit parent RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS
// -C target-cpu or -C target-feature is honored the same way. Everything
// else stays scrubbed so the archive is reproducible.
fn forwarded_cpu_flags() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(cpu) = std::env::var("RNX_RUNTIME_TARGET_CPU") {
        let cpu = cpu.trim();
        if !cpu.is_empty() {
            out.push(format!("-C target-cpu={cpu}"));
        }
    }
    for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"] {
        let val = std::env::var(key).unwrap_or_default();
        let mut it = val.split_whitespace().peekable();
        while let Some(arg) = it.next() {
            if arg == "-C" {
                if let Some(next) = it.next() {
                    if next.starts_with("target-cpu=") || next.starts_with("target-feature=") {
                        out.push("-C".to_string());
                        out.push(next.to_string());
                    }
                }
            } else if let Some(rest) = arg.strip_prefix("-C") {
                if rest.starts_with("target-cpu=") || rest.starts_with("target-feature=") {
                    out.push(arg.to_string());
                }
            } else if let Some(rest) = arg.strip_prefix("--target-cpu=") {
                out.push(format!("-C target-cpu={rest}"));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

// Std-only JSON extraction and SHA-256 below: serde_json and sha2 as
// build-dependencies compile a second host copy of each on native builds
// (separate build-unit profile hash), verified by fingerprint census in a
// fresh target dir. The hex digest must byte-match the sha2 crate's:
// sysroot::pack::file_sha256 recomputes it and compares.
fn json_string(s: &str, start: usize) -> Option<(String, usize)> {
    let b = s.as_bytes();
    if b.get(start) != Some(&b'"') {
        return None;
    }
    let hex4 = |at: usize| -> Option<u32> { u32::from_str_radix(s.get(at..at + 4)?, 16).ok() };
    let mut out = String::new();
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                match *b.get(i)? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let mut cp = hex4(i + 1)?;
                        i += 4;
                        if (0xD800..0xDC00).contains(&cp)
                            && b.get(i + 1) == Some(&b'\\')
                            && b.get(i + 2) == Some(&b'u')
                        {
                            let lo = hex4(i + 3)?;
                            cp = 0x10000 + ((cp - 0xD800) << 10) + lo.wrapping_sub(0xDC00);
                            i += 6;
                        }
                        out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                    }
                    _ => return None,
                }
                i += 1;
            }
            _ => {
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

fn json_value_str(line: &str, key: &str) -> Option<String> {
    json_value_str_in(line, key, 0)
}

fn json_value_str_in(line: &str, key: &str, from: usize) -> Option<String> {
    let pat = format!("\"{key}\"");
    let mut at = from;
    while let Some(pos) = line[at..].find(&pat) {
        let after = at + pos + pat.len();
        let rest = line[after..].trim_start();
        if let Some(rest) = rest.strip_prefix(':') {
            let rest = rest.trim_start();
            if rest.starts_with('"') {
                return json_string(line, line.len() - rest.len()).map(|(v, _)| v);
            }
        }
        at = after;
    }
    None
}

fn target_name(line: &str) -> Option<String> {
    let start = line.find("\"target\"")?;
    let end = line.find("\"filenames\"").unwrap_or(line.len());
    if start >= end {
        return json_value_str(line, "name");
    }
    json_value_str_in(&line[start..end], "name", 0)
}

fn json_string_array(line: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\"");
    let Some(pos) = line.find(&pat) else {
        return Vec::new();
    };
    let rest = &line[pos + pat.len()..];
    let Some(open) = rest.find('[') else {
        return Vec::new();
    };
    let mut i = pos + pat.len() + open + 1;
    let b = line.as_bytes();
    let mut out = Vec::new();
    while i < b.len() {
        match b[i] {
            b']' => break,
            b'"' => match json_string(line, i) {
                Some((v, next)) => {
                    out.push(v);
                    i = next;
                }
                None => break,
            },
            _ => i += 1,
        }
    }
    out
}

fn sha256_hex(mut msg: Vec<u8>) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bitlen = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (word, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *word = word.wrapping_add(v);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

fn stamp_field(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta = std::fs::metadata(path).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime_ns = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{name}:{len}:{mtime_ns}")
}

fn memo_stamp_path(archive: &Path) -> PathBuf {
    archive
        .parent()
        .unwrap_or(Path::new("."))
        .join("libruntime_native.a.memo")
}

fn memo_digest(archive: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(memo_stamp_path(archive)).ok()?;
    let mut lines = text.lines();
    if lines.next()? != key {
        return None;
    }
    if lines.next()? != stamp_field(archive) {
        return None;
    }
    let digest = lines.next()?;
    if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(digest.to_string())
    } else {
        None
    }
}

fn write_memo_stamp(archive: &Path, key: &str, digest: &str) {
    let _ = std::fs::write(
        memo_stamp_path(archive),
        format!("{key}\n{}\n{digest}\n", stamp_field(archive)),
    );
}

fn copy_shared_lib(so: &Path, archive: &Path, target_dir: &Path) {
    let file_name = so.file_name().expect("shared lib file name");
    std::fs::copy(so, archive.with_file_name(file_name))
        .expect("copy runtime shared lib to OUT_DIR");
    if let Some(profile) = archive.parent().and_then(|o| profile_dir(o, target_dir)) {
        let _ = std::fs::copy(so, profile.join(file_name));
    }
}

enum NativeDigest {
    Memo(String),
    Fresh(String),
}

// Native: build the hermetic bundle project with a nested cargo invocation
// and read exact artifact paths from its JSON messages. Never scans cargo's
// own artifact directories, so cold parallel builds cannot race.
fn build_native_archive(
    manifest_dir: &Path,
    archive: &Path,
    target: &str,
    target_dir: &Path,
) -> NativeDigest {
    let bundle_manifest = manifest_dir.join("bundle").join("Cargo.toml");
    let bundle_target_dir = target_dir.join("bundle");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let freestanding = freestanding_enabled() || is_none_target(target);
    let mut bundle_features = String::from(if freestanding {
        "native-bundle freestanding"
    } else {
        "native-bundle std-deps"
    });
    if panic_backtrace_enabled() {
        bundle_features.push_str(" panic-backtrace");
    }
    let mut cmd = Command::new(&cargo);
    cmd.args([
        "build",
        "--manifest-path",
        &bundle_manifest.to_string_lossy(),
        "--target-dir",
        &bundle_target_dir.to_string_lossy(),
        "--target",
        target,
        "--profile",
        "release",
        "--message-format",
        "json-render-diagnostics",
        "--config",
        "profile.release.opt-level=3",
        "--config",
        "profile.release.codegen-units=1",
        "--config",
        "profile.release.panic=\"abort\"",
        "--features",
        &bundle_features,
    ]);
    if std::env::var("RUSTC").is_ok() {
        cmd.env("RUSTC", std::env::var("RUSTC").unwrap());
    }
    if std::env::var("CARGO_NET_OFFLINE").as_deref() == Ok("true") {
        cmd.arg("--offline");
    }
    for key in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_TARGET",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_TARGET_DIR",
        "CARGO_INCREMENTAL",
    ] {
        cmd.env_remove(key);
    }
    let cpu_flags = forwarded_cpu_flags();
    if !cpu_flags.is_empty() {
        cmd.env("RUSTFLAGS", cpu_flags.join(" "));
    }
    let stdout = run_command_output(&mut cmd, "bundle cargo build");
    let mut artifacts: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut shared_lib: Option<PathBuf> = None;
    for line in stdout.lines() {
        if json_value_str(line, "reason").as_deref() != Some("compiler-artifact") {
            continue;
        }
        let name = match target_name(line) {
            Some(n) => n,
            None => continue,
        };
        let filenames = json_string_array(line, "filenames");
        // MinGW staticlibs are `.a`, MSVC ones `.lib`; accept either.
        let want_native = name == "runtime_native";
        let path = filenames
            .iter()
            .find(|f| {
                if want_native {
                    f.ends_with(".a") || f.ends_with(".lib")
                } else {
                    f.ends_with(".rlib")
                }
            })
            .map(PathBuf::from);
        if let Some(p) = path {
            artifacts.insert(name.clone(), p);
        }
        if want_native {
            if let Some(so) = filenames
                .iter()
                .find(|f| f.ends_with(".so") || f.ends_with(".dylib") || f.ends_with(".dll"))
            {
                shared_lib = Some(PathBuf::from(so));
            }
        }
    }
    let native = artifacts.get("runtime_native").unwrap_or_else(|| {
        panic!("bundle build produced no runtime_native archive")
    });
    let mut rlibs: BTreeMap<&str, PathBuf> = BTreeMap::new();
    for dep in if freestanding { &[][..] } else { &MERGE_DEPS[..] } {
        match artifacts.get(*dep) {
            Some(p) => {
                rlibs.insert(*dep, p.clone());
            }
            None => panic!("bundle build produced no rlib for {dep}"),
        }
    }
    let mut fields = vec![
        format!("target={target}"),
        format!(
            "rustc={}",
            std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string())
        ),
        format!("cpuflags={}", cpu_flags.join(",")),
        format!("panic-backtrace={}", panic_backtrace_enabled()),
        format!("freestanding={freestanding}"),
        format!("bitcode={}", runtime_bitcode_enabled()),
        format!("native={}", stamp_field(native)),
    ];
    for rlib in rlibs.values() {
        fields.push(stamp_field(rlib));
    }
    if let Some(so) = &shared_lib {
        fields.push(stamp_field(so));
    }
    let key = fields.join(" ");
    if let Some(digest) = memo_digest(archive, &key) {
        if let Some(so) = &shared_lib {
            copy_shared_lib(so, archive, target_dir);
        }
        return NativeDigest::Memo(digest);
    }
    std::fs::copy(native, archive).expect("copy runtime archive to OUT_DIR");
    if let Some(so) = &shared_lib {
        copy_shared_lib(so, archive, target_dir);
    }
    if runtime_bitcode_enabled() && !freestanding {
        swap_runtime_bitcode_member(manifest_dir, archive, target, &cpu_flags, &artifacts);
    }
    merge_objects(archive, &rlibs);
    NativeDigest::Fresh(key)
}

fn bundle_version(manifest_dir: &Path) -> String {
    let text =
        std::fs::read_to_string(manifest_dir.join("bundle").join("Cargo.toml")).unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim().trim_matches('"');
                if !rest.is_empty() {
                    return rest.to_string();
                }
            }
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

fn swap_runtime_bitcode_member(
    manifest_dir: &Path,
    archive: &Path,
    target: &str,
    cpu_flags: &[String],
    artifacts: &BTreeMap<String, PathBuf>,
) {
    let tmp = archive.parent().unwrap().join("rt-bitcode");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("rt-bitcode dir");
    let rlib_out = tmp.join("libruntime_native_bc.rlib");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let mut cmd = Command::new(&rustc);
    cmd.env("CARGO_PKG_VERSION", bundle_version(manifest_dir));
    cmd.args([
        "--edition=2024",
        "--crate-name",
        "runtime_native",
        "--crate-type",
        "rlib",
        "--cfg",
        "feature=\"native-bundle\"",
        "--target",
        target,
    ]);
    if panic_backtrace_enabled() {
        cmd.args(["--cfg", "rnx_panic_backtrace"]);
    }
    let mut lib_dirs: Vec<PathBuf> = Vec::new();
    for p in artifacts.values() {
        if let Some(parent) = p.parent() {
            lib_dirs.push(parent.to_path_buf());
        }
    }
    lib_dirs.sort();
    lib_dirs.dedup();
    for dir in &lib_dirs {
        cmd.arg("-L").arg(format!("dependency={}", dir.display()));
    }
    for name in [
        "regex",
        "libc",
        "memmap2",
        "mio",
        "log",
        "rustls",
        "webpki_roots",
    ] {
        if let Some(p) = artifacts.get(name) {
            cmd.arg("--extern");
            cmd.arg(format!("{name}={}", p.display()));
        }
    }
    cmd.arg(manifest_dir.join("src").join("native").join("mod.rs"));
    cmd.arg("-o").arg(&rlib_out);
    cmd.args([
        "-C",
        "opt-level=3",
        "-C",
        "debuginfo=0",
        "-C",
        "panic=abort",
        "-C",
        "codegen-units=1",
        "-C",
        "embed-bitcode=yes",
    ]);
    for flag in cpu_flags {
        cmd.args(flag.split_whitespace());
    }
    run(&mut cmd, "rustc rlib for runtime bitcode member");
    let list = Command::new("ar")
        .arg("t")
        .arg(&rlib_out)
        .output()
        .expect("ar t bitcode rlib");
    assert!(list.status.success(), "ar t bitcode rlib failed");
    let members: Vec<String> = String::from_utf8_lossy(&list.stdout)
        .lines()
        .filter(|m| m.ends_with(".o"))
        .map(|m| m.to_string())
        .collect();
    assert!(!members.is_empty(), "bitcode rlib has no objects");
    let mut extract = Command::new("ar");
    extract.arg("x").arg(&rlib_out);
    for m in &members {
        extract.arg(m);
    }
    extract.current_dir(&tmp);
    run(&mut extract, "ar x bitcode rlib");
    let existing = Command::new("ar")
        .arg("t")
        .arg(archive)
        .output()
        .expect("ar t archive");
    assert!(existing.status.success(), "ar t archive failed");
    let drop: Vec<String> = String::from_utf8_lossy(&existing.stdout)
        .lines()
        .filter(|m| m.starts_with("runtime_native.") && m.contains("-cgu."))
        .map(|m| m.to_string())
        .collect();
    if !drop.is_empty() {
        let mut del = Command::new("ar");
        del.arg("d").arg(archive);
        for m in &drop {
            del.arg(m);
        }
        run(&mut del, "ar d native runtime members");
    }
    let mut add = Command::new("ar");
    add.arg("r").arg(archive).current_dir(&tmp);
    for m in &members {
        add.arg(m);
    }
    run(&mut add, "ar r bitcode members");
    let _ = std::fs::remove_dir_all(&tmp);
}

fn merge_objects(archive: &Path, rlibs: &BTreeMap<&str, PathBuf>) {
    let tmp = archive.parent().unwrap().join("rt-merge");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("rt-merge dir");
    let mut merged = false;
    // Deterministic order: BTreeMap iteration is sorted by dep name.
    for rlib in rlibs.values() {
        let list = Command::new("ar")
            .arg("t")
            .arg(rlib)
            .output()
            .expect("ar t");
        assert!(list.status.success(), "ar t failed");
        let members: Vec<String> = String::from_utf8_lossy(&list.stdout)
            .lines()
            .filter(|m| !m.ends_with(".rmeta"))
            .map(|m| m.to_string())
            .collect();
        if members.is_empty() {
            continue;
        }
        let mut extract = Command::new("ar");
        extract.arg("x").arg(rlib);
        for m in &members {
            extract.arg(m);
        }
        extract.current_dir(&tmp);
        run(&mut extract, "ar x");
        merged = true;
    }
    if merged {
        let mut add = Command::new("ar");
        add.arg("r").arg(archive).current_dir(&tmp);
        let mut objects: Vec<_> = std::fs::read_dir(&tmp)
            .expect("read rt-merge")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e == "o").unwrap_or(false))
            .collect();
        objects.sort();
        for o in &objects {
            add.arg(o.file_name().unwrap());
        }
        run(&mut add, "ar r");
        let mut ranlib = Command::new("ranlib");
        ranlib.arg(archive);
        run(&mut ranlib, "ranlib");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(reactor_stub)");
    println!("cargo::rustc-check-cfg=cfg(rnx_panic_backtrace)");
    if panic_backtrace_enabled() {
        println!("cargo:rustc-cfg=rnx_panic_backtrace");
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let archive = out.join("libruntime_native.a");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest"));
    // The bundle lib root is src/native/mod.rs, which pulls the files under
    // src/ via #[path] (reactor.rs pulls tls.rs). Rest of src/ feeds only the
    // outer lib compile, which cargo fingerprints itself, so it stays out.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/native");
    println!("cargo:rerun-if-changed=src/scheduler.rs");
    println!("cargo:rerun-if-changed=src/guard.rs");
    println!("cargo:rerun-if-changed=src/tls.rs");
    println!("cargo:rerun-if-changed=src/json_tape.rs");
    println!("cargo:rerun-if-changed=src/json_scanner.rs");
    println!("cargo:rerun-if-changed=src/reactor.rs");
    println!("cargo:rerun-if-changed=src/reactor_wasm.rs");
    println!("cargo:rerun-if-changed=bundle/Cargo.toml");
    println!("cargo:rerun-if-changed=bundle/build.rs");
    if manifest.join("bundle").join("Cargo.lock").exists() {
        println!("cargo:rerun-if-changed=bundle/Cargo.lock");
    }
    if manifest.join("../../.cargo/config.toml").exists() {
        println!("cargo:rerun-if-changed=../../.cargo/config.toml");
    }
    println!("cargo:rerun-if-env-changed=RNX_RUNTIME_TARGET_CPU");
    println!("cargo:rerun-if-env-changed=RNX_RUNTIME_BITCODE");
    println!("cargo:rerun-if-env-changed=CARGO_NET_OFFLINE");
    let src = manifest.join("src").join("native").join("mod.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    let mut memo_key: Option<String> = None;
    let mut memo_digest: Option<String> = None;
    if target.starts_with("wasm32") {
        build_wasm_archive(&src, &archive, &target);
    } else {
        let target_dir =
            workspace_target_dir(&out).expect("workspace target dir above OUT_DIR");
        match build_native_archive(&manifest, &archive, &target, &target_dir) {
            NativeDigest::Memo(digest) => memo_digest = Some(digest),
            NativeDigest::Fresh(key) => memo_key = Some(key),
        }
    }
    assert!(archive.exists(), "runtime archive build failed");
    let digest = match memo_digest {
        Some(digest) => digest,
        None => {
            let bytes = std::fs::read(&archive).expect("read runtime archive for hashing");
            let digest = sha256_hex(bytes);
            if let Some(key) = &memo_key {
                write_memo_stamp(&archive, key, &digest);
            }
            digest
        }
    };
    println!("cargo:rustc-env=RNX_RUNTIME_ARCHIVE_SHA256={digest}");
    println!("cargo:rustc-env=RNX_RUNTIME_ARCHIVE_ABI=1");
}
