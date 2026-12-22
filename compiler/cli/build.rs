use std::path::PathBuf;
use std::process::Command;

fn windows_host_exports() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let list = std::fs::read_to_string("../runtime/host_exports.txt")
        .expect("cannot read compiler/runtime/host_exports.txt");
    let symbols: Vec<&str> = list.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
    assert!(!symbols.is_empty(), "empty host export list");
    let exports = symbols
        .iter()
        .map(|name| format!("    {name}"))
        .collect::<Vec<_>>()
        .join("\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let def = out.join("rnx-host.def");
    std::fs::write(&def, format!("EXPORTS\n{exports}\n"))
        .expect("cannot write host export definition");
    let arg = def.to_string_lossy().replace('\\', "/");
    println!("cargo:rerun-if-changed=../runtime/host_exports.txt");
    println!("cargo:rustc-link-arg-bin=rnx=-Wl,{arg}");
}

fn linux_host_exports() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("-linux-") {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let list = out.join("rnx-host.dynamic-list");
    std::fs::write(&list, "{\n    rnx_*;\n    __rnx_*;\n};\n")
        .expect("cannot write host dynamic list");
    let arg = list.to_string_lossy().replace('\\', "/");
    println!("cargo:rustc-link-arg-bin=rnx=-Wl,--dynamic-list={arg}");
}

fn commit_time_secs() -> Option<u64> {
    let from_git = Command::new("git")
        .args(["log", "-1", "--format=%ct", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    from_git.or_else(|| {
        std::fs::metadata("../../.git/HEAD")
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
    })
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn format_unix_utc(secs: u64) -> String {
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn flag_enabled(value: Option<&str>) -> bool {
    match value {
        None => false,
        Some(value) => {
            let value = value.trim().to_ascii_lowercase();
            !value.is_empty() && !matches!(value.as_str(), "0" | "false" | "no" | "off")
        }
    }
}

fn value_present(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.trim().is_empty())
}

fn should_embed_build_info(
    embed: Option<&str>,
    release_build: Option<&str>,
    source_date_epoch: Option<&str>,
    installation_managed: Option<&str>,
    installation_no_timestamp: Option<&str>,
) -> bool {
    flag_enabled(embed)
        || flag_enabled(release_build)
        || value_present(source_date_epoch)
        || value_present(installation_managed)
        || value_present(installation_no_timestamp)
}

fn toolchain_fingerprint() -> String {
    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let compiler_dir = manifest_dir.parent().expect("compiler dir").to_path_buf();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![compiler_dir.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" && name != "target" && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if name.ends_with(".rs") || name == "Cargo.toml" {
                files.push(path);
            }
        }
    }
    if let Ok(lock) = std::fs::canonicalize(manifest_dir.join("../../Cargo.lock")) {
        files.push(lock);
    }
    files.sort();
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    for f in &files {
        if let Ok(rel) = f.strip_prefix(&compiler_dir) {
            mix(rel.to_string_lossy().as_bytes());
        }
        if let Ok(bytes) = std::fs::read(f) {
            mix(&bytes);
        }
    }
    format!("{hash:016x}")
}

fn embed_selfhost_sources(manifest_dir: &PathBuf) -> Vec<PathBuf> {
    let selfhost = manifest_dir.parent().expect("compiler dir").join("selfhost");
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![selfhost.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "target" && name != ".rnx-cache" && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if name == "Project.config" || name.ends_with(".rnx") {
                files.push(path);
            }
        }
    }
    files.sort();
    let root = selfhost.to_string_lossy().replace('\\', "/");
    let mut body = String::from("pub static SELFHOST_SOURCES: &[(&str, &str)] = &[\n");
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let rel = f
            .to_string_lossy()
            .replace('\\', "/")
            .strip_prefix(&format!("{root}/"))
            .unwrap_or_default()
            .to_string();
        body.push_str(&format!("    ({rel:?}, include_str!({:?})),\n", f.display().to_string()));
    }
    body.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("selfhost_sources.rs"), body).expect("write selfhost sources");
    files
}

fn main() {
    windows_host_exports();
    {
        let manifest_dir =
            PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
        embed_selfhost_sources(&manifest_dir);
    }
    println!(
        "cargo:rustc-env=RNX_TOOLCHAIN_FINGERPRINT={}",
        toolchain_fingerprint()
    );
    {
        let manifest_dir =
            PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
        if let Ok(read) = std::fs::read_dir(manifest_dir.parent().expect("compiler dir")) {
            for entry in read.flatten() {
                if entry.path().is_dir() {
                    println!(
                        "cargo:rerun-if-changed={}/src",
                        entry.path().display()
                    );
                }
            }
        }
        println!(
            "cargo:rerun-if-changed={}",
            manifest_dir.join("../../Cargo.lock").display()
        );
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RNX_INSTALLATION_MANAGED");
    println!("cargo:rerun-if-env-changed=RNX_INSTALLATION_NO_TIMESTAMP");
    println!("cargo:rerun-if-env-changed=RNX_CHECKOUT_STDLIB");
    println!("cargo:rerun-if-env-changed=RNX_RELEASE_BUILD");
    println!("cargo:rerun-if-env-changed=CI");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:rerun-if-env-changed=RNX_EMBED_BUILD_INFO");
    let embed_flag = std::env::var("RNX_EMBED_BUILD_INFO").ok();
    let release_build = std::env::var("RNX_RELEASE_BUILD").ok();
    let source_date_epoch = std::env::var("SOURCE_DATE_EPOCH").ok();
    let installation_managed = std::env::var("RNX_INSTALLATION_MANAGED").unwrap_or_default();
    let installation_no_timestamp =
        std::env::var("RNX_INSTALLATION_NO_TIMESTAMP").unwrap_or_default();
    let embed_build_info = should_embed_build_info(
        embed_flag.as_deref(),
        release_build.as_deref(),
        source_date_epoch.as_deref(),
        Some(installation_managed.as_str()),
        Some(installation_no_timestamp.as_str()),
    );
    // Watching .git unconditionally rebuilds cli and every integration test on
    // each commit. Only follow HEAD when build info is actually embedded.
    if embed_build_info {
        println!("cargo:rerun-if-changed=../../.git/HEAD");
        println!("cargo:rerun-if-changed=../../.git/refs/heads");
    }
    let commit = if embed_build_info {
        Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string())
    } else {
        "unknown".to_string()
    };
    println!("cargo:rustc-env=RNX_COMMIT={commit}");
    let stamped = embed_build_info && installation_no_timestamp.is_empty();
    let secs = if stamped {
        source_date_epoch
            .as_deref()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .or_else(commit_time_secs)
    } else {
        None
    };
    let built = secs.map(format_unix_utc).unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=RNX_BUILD_TIMESTAMP={built}");
    let reason = installation_managed;
    println!("cargo:rustc-env=RNX_INSTALLATION_MANAGED_REASON={reason}");
    let checkout = match std::env::var("RNX_CHECKOUT_STDLIB") {
        Ok(value) => value,
        Err(_)
            if std::env::var_os("CI").is_some()
                || std::env::var_os("RNX_RELEASE_BUILD").is_some() =>
        {
            "0".to_string()
        }
        Err(_) => "1".to_string(),
    };
    println!("cargo:rustc-env=RNX_CHECKOUT_STDLIB={checkout}");
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=RNX_TARGET_TRIPLE={target}");
    linux_host_exports();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_flag_truthy_values_enable() {
        for value in ["1", "true", "TRUE", "yes", "on", " 1 "] {
            assert!(flag_enabled(Some(value)), "{value:?}");
            assert!(
                should_embed_build_info(Some(value), None, None, None, None),
                "{value:?}"
            );
        }
    }

    #[test]
    fn embed_flag_falsy_values_disable() {
        for value in ["", " ", "0", "false", "FALSE", "no", "off"] {
            assert!(!flag_enabled(Some(value)), "{value:?}");
            assert!(
                !should_embed_build_info(Some(value), None, None, None, None),
                "{value:?}"
            );
        }
        assert!(!flag_enabled(None));
    }

    #[test]
    fn embed_is_off_by_default() {
        assert!(!should_embed_build_info(None, None, None, None, None));
        assert!(!should_embed_build_info(
            Some(""),
            Some(""),
            Some(""),
            Some(""),
            Some("")
        ));
    }

    #[test]
    fn release_and_source_date_epoch_opt_in() {
        assert!(should_embed_build_info(None, Some("1"), None, None, None));
        assert!(!should_embed_build_info(None, Some("0"), None, None, None));
        assert!(should_embed_build_info(
            None,
            None,
            Some("1700000000"),
            None,
            None
        ));
        assert!(!should_embed_build_info(None, None, Some("  "), None, None));
    }

    #[test]
    fn installation_variables_opt_in() {
        assert!(should_embed_build_info(
            None,
            None,
            None,
            Some("managed by apt"),
            None
        ));
        assert!(should_embed_build_info(None, None, None, None, Some("1")));
    }

    #[test]
    fn format_unix_utc_known_values() {
        assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_utc(1_700_000_000), "2023-11-14T22:13:20Z");
    }
}
