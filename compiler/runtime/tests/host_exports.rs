use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn collect(root: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        if path.file_name().and_then(|e| e.to_str()) == Some("freestanding_stub.rs") {
            continue;
        }
        if path.file_name().and_then(|e| e.to_str()) == Some("freestanding_stub.rs") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut no_mangle = false;
        for line in text.lines() {
            if line.contains("#[no_mangle]") || line.contains("#[unsafe(no_mangle)]") {
                no_mangle = true;
                continue;
            }
            if no_mangle && line.contains("extern \"C\" fn ") {
                if let Some(name) = line.split("fn ").nth(1).and_then(|rest| rest.split('(').next()) {
                    let name = name.trim();
                    if name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                        && name.chars().all(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    {
                        out.insert(name.to_string());
                    }
                }
                no_mangle = false;
                continue;
            }
            if no_mangle && line.trim_start().starts_with("#[") {
                continue;
            }
            no_mangle = false;
        }
    }
}

#[test]
fn host_exports_match_runtime_source() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut declared = BTreeSet::new();
    collect(&root.join("src"), &mut declared);

    let listed: BTreeSet<String> = std::fs::read_to_string(root.join("host_exports.txt"))
        .expect("cannot read host_exports.txt")
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    let missing: Vec<_> = declared.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&declared).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "host_exports.txt is out of date; missing={missing:?} stale={stale:?}"
    );
}
