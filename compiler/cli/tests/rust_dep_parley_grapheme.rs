#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::process::Command;

#[test]
fn generated_grapheme_boundaries_match_the_hand_written_wrapper() {
    let base = scratch::dir("rust-dep-parley-grapheme");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"parley-grapheme\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\"term:write\", \"unsafe:ffi\", \"unsafe:raw_memory\"],\n    dependencies: { parley: { rust: \"0.12\" } }\n}\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rnx"),
        r#"import { graphemeNext, graphemePrev } from "parley"

fn Main(): Int {
    let accent = "e\u{301}x"
    println!("accent:", graphemeNext(accent, 0), graphemePrev(accent, 2))
    let emoji = "a\u{1F600}b"
    println!("emoji:", graphemeNext(emoji, 0), graphemeNext(emoji, 1), graphemePrev(emoji, 2))
    let plain = "abc"
    println!("plain:", graphemeNext(plain, 0), graphemeNext(plain, 1), graphemePrev(plain, 2))
    return 0
}
"#,
    )
    .unwrap();

    let rnx = env!("CARGO_BIN_EXE_rnx");
    let lock = Command::new(rnx).arg("lock").current_dir(&app).output().unwrap();
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));

    let wrappers = app.join(".rnx-cache/rust-bridge/wrappers/parley.rnx");
    let source = std::fs::read_to_string(&wrappers).unwrap();
    assert!(source.contains("export fn graphemeNext(text: String, at: Int): Int"), "{}", &source[..source.len().min(1200)]);
    assert!(source.contains("export fn graphemePrev(text: String, at: Int): Int"), "{}", &source[..source.len().min(1200)]);

    let bridge_dir = std::fs::read_dir(app.join(".rnx-cache/rust-bridge"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.join("Cargo.toml").is_file())
        .unwrap();
    let manifest = std::fs::read_to_string(bridge_dir.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("unicode-segmentation = \"1\""), "{manifest}");

    let build = Command::new(rnx).arg("build").current_dir(&app).output().unwrap();
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let mut bridge_sources: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(app.join(".rnx-cache/rust-bridge")).unwrap().flatten() {
        let path = entry.path().join("src/lib.rs");
        if path.is_file() {
            if let Ok(source) = std::fs::read_to_string(path) {
                bridge_sources.push(source);
            }
        }
    }
    assert!(
        bridge_sources.iter().any(|source| source.contains("grapheme_indices(true)")),
        "{:?}",
        bridge_sources.iter().map(|source| &source[..source.len().min(600)]).collect::<Vec<_>>()
    );
    let exe = app.join(".rnx-cache/build/release/parley-grapheme");
    let output = Command::new(&exe).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "status: {:?}\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    for expected in ["accent: 2 0", "emoji: 1 2 1", "plain: 1 2 1"] {
        assert!(stdout.contains(expected), "{stdout}");
    }
}
