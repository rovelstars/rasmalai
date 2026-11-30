#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::PathBuf;
use std::process::Command;

const BACKENDS: &[&str] = &["interpreter", "cranelift", "llvm"];

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn run_backend(tag: &str, src: &str, backend: &str) -> std::process::Output {
    let dir = crate::scratch::dir(&format!("typed-buffers-{tag}-{backend}"));
    let main = dir.join("main.rnx");
    std::fs::write(&main, src).unwrap();
    Command::new(env!("CARGO_BIN_EXE_rnx"))
        .arg("run")
        .arg("--backend")
        .arg(backend)
        .arg(&main)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor())
        .output()
        .expect("run rnx")
}

fn check_all(tag: &str, src: &str, want: &str) {
    for backend in BACKENDS {
        let out = run_backend(tag, src, backend);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{tag} {backend} failed: {stderr}");
        assert_eq!(stdout, want, "{tag} {backend} stdout");
    }
}

const PACKED_LAYOUT: &str = r#"
import { ByteBuffer, UInt8View, UInt16View, UInt32View, UInt64View, Float32View, Float64View } from "@std/bytes";

fn Main(): Int {
    let byteBuffer = ByteBuffer.allocate(4);
    let bytes = UInt8View.wrap(byteBuffer);
    if bytes.length() != 4 || bytes.byteLength() != 4 { return 1 }
    bytes.set(0, 255)
    bytes.set(3, 7)
    if bytes.get(0) != 255 || bytes.get(3) != 7 { return 2 }
    if byteBuffer.readUInt8(1) != 0 || byteBuffer.readUInt8(3) != 7 { return 3 }

    let u16Buffer = ByteBuffer.allocate(6);
    let u16 = UInt16View.wrap(u16Buffer);
    if u16.length() != 3 || u16.byteLength() != 6 { return 4 }
    u16.set(2, 70000)
    if u16.get(2) != 4464 || u16Buffer.readUInt16LE(4) != 4464 { return 5 }

    let u32Buffer = ByteBuffer.allocate(12);
    let u32 = UInt32View.wrap(u32Buffer);
    if u32.length() != 3 || u32.byteLength() != 12 { return 6 }
    u32.set(1, 0x12345678)
    if u32.get(1) != 0x12345678 || u32Buffer.readUInt32LE(4) != 0x12345678 { return 7 }

    let u64Buffer = ByteBuffer.allocate(16);
    let u64 = UInt64View.wrap(u64Buffer);
    if u64.length() != 2 || u64.byteLength() != 16 { return 8 }
    u64.set(1, 123456789)
    if u64.get(1) != 123456789 || u64Buffer.readInt64LE(8) != 123456789 { return 9 }

    let f32Buffer = ByteBuffer.allocate(8);
    let f32 = Float32View.wrap(f32Buffer);
    if f32.length() != 2 || f32.byteLength() != 8 { return 10 }
    f32.set(1, 1.5)
    if f32.get(1) != 1.5 || f32Buffer.readFloat32LE(4) != 1.5 { return 11 }

    let f64Buffer = ByteBuffer.allocate(16);
    let f64 = Float64View.wrap(f64Buffer);
    if f64.length() != 2 || f64.byteLength() != 16 { return 12 }
    f64.set(1, 0.1)
    if f64.get(1) != 0.1 || f64Buffer.readFloat64LE(8) != 0.1 { return 13 }

    println!("packed-layout-ok")
    return 0
}
"#;

const OUT_OF_RANGE: &str = r#"
import { ByteBuffer, UInt16View } from "@std/bytes";

fn Main(): Int {
    let view = UInt16View.wrap(ByteBuffer.allocate(4));
    println!(view.get(2))
    return 0
}
"#;

const NEGATIVE_INDEX: &str = r#"
import { ByteBuffer, UInt8View } from "@std/bytes";

fn Main(): Int {
    let view = UInt8View.wrap(ByteBuffer.allocate(4));
    println!(view.get(0 - 1))
    return 0
}
"#;

#[test]
fn packed_views_use_one_storage_lane_per_element() {
    check_all("layout", PACKED_LAYOUT, "packed-layout-ok\n");
}

#[test]
fn out_of_range_index_stops_every_backend() {
    for backend in BACKENDS {
        let out = run_backend("bounds", OUT_OF_RANGE, backend);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "bounds {backend} must fail");
        assert!(stderr.contains("byte buffer out of bounds"), "bounds {backend}: {stderr}");
    }
}

#[test]
fn negative_index_stops_every_backend() {
    for backend in BACKENDS {
        let out = run_backend("negative", NEGATIVE_INDEX, backend);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "negative {backend} must fail");
        assert!(stderr.contains("byte buffer out of bounds"), "negative {backend}: {stderr}");
    }
}
