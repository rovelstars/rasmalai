use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("src");
    println!("cargo:rerun-if-changed={}", src.display());

    let mut entries: Vec<String> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&src).expect("read stdlib src") {
        let path = entry.expect("stdlib src entry").path();
        if path.is_dir() && path.join("lib.rnx").is_file() {
            dirs.push(path);
        }
    }
    dirs.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().into_owned());
    for dir in &dirs {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        entries.push(name.clone());
        if name == "net" && dir.join("http.rnx").is_file() {
            entries.push("net/http".to_string());
        }
    }

    let mut body = String::from("&[");
    for (i, name) in entries.iter().enumerate() {
        if i > 0 {
            body.push_str(", ");
        }
        body.push_str(&format!("{name:?}"));
    }
    body.push(']');

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("modules.rs");
    std::fs::write(&out, body).expect("write generated modules list");
}
