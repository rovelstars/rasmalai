#![cfg(all(unix, target_os = "linux"))]

#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::path::{Path, PathBuf};
use std::process::Command;

fn vendor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join("compiler/stdlib/src"))
        .expect("repo stdlib")
}

fn native_libs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join(".rnx-cache/wrappers"))
        .expect("repo wrappers")
}

fn rnx(dir: &Path, args: &[&str], libs: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rnx"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("RNX_VENDOR_DIR", vendor())
        .env("PKG_CONFIG_PATH", libs)
        .env("LD_LIBRARY_PATH", libs)
        .env("LIBRARY_PATH", libs)
        .output()
        .unwrap()
}

const MAIN: &str = r#"import { ByteBuffer } from "@std/bytes"
import { AudioPlayer, AudioState, CameraStream, FilePicker, VideoPlayer } from "@std/app/media"
import { Clock } from "@std/time"
import { Env } from "@std/env"
import { imageSize } from "@std/ui"

fn wait(ms: Int) {
    let start = Clock.mono().toMillis()
    while Clock.mono().toMillis() - start < ms {}
}

fn check(ok: Bool, label: String, failed: Int): Int {
    if ok { return failed }
    println!("FAIL " + label)
    return failed + 1
}

fn Main(): Int {
    let failed = 0
    let audio = AudioPlayer.open("tone.wav")
    failed = check(audio != null, "audio opens", failed)
    if audio != null {
        failed = check(audio.duration() >= 480 && audio.duration() <= 520, "audio duration", failed)
        failed = check(audio.channels() >= 1 && audio.rate() > 0, "audio format", failed)
        failed = check(audio.state() == AudioState.paused, "audio starts paused", failed)
        failed = check(audio.play(), "audio plays", failed)
        let i = 0
        while i < 500 && audio.state() != AudioState.ended {
            wait(10)
            i += 1
        }
        failed = check(audio.state() == AudioState.ended, "audio ends", failed)
        failed = check(audio.position() >= 480 && audio.position() <= 520, "audio position", failed)
        failed = check(audio.seek(100) == 100, "audio seek", failed)
        failed = check(audio.volume(50), "audio volume", failed)
        failed = check(audio.pause(), "audio pause", failed)
        failed = check(audio.stop(), "audio stop", failed)
        audio.close()
    }
    failed = check(AudioPlayer.open("missing.wav") == null, "missing audio", failed)
    failed = check(VideoPlayer.open("missing.mp4") == null, "missing video", failed)

    let camera = CameraStream.openDefault(64, 48)
    failed = check(camera != null, "camera opens", failed)
    if camera != null {
        let frame: ByteBuffer? = null
        let i = 0
        while i < 300 && frame == null {
            frame = camera.next()
            wait(5)
            i += 1
        }
        failed = check(frame != null, "camera frame", failed)
        if frame != null {
            let size = imageSize(frame)
            failed = check(size.width == camera.width() && size.height == camera.height(), "camera frame size", failed)
        }
        failed = check(camera.frames() >= 0, "camera frame count", failed)
        camera.close()
    }

    let picked = FilePicker.pickFile("Pick", "png,wav,mp4")
    failed = check(picked != null, "picker file", failed)
    let many = FilePicker.pickFiles("Pick", "png,wav,mp4")
    failed = check(many.length() >= 1, "picker multi", failed)
    failed = check(FilePicker.allow("png", "/tmp/one.png"), "picker allow", failed)
    failed = check(!FilePicker.allow("png", "/tmp/one.mp4"), "picker reject", failed)

    let videoPath = Env.get("RNX_TEST_VIDEO")
    if videoPath != "" {
        let video = VideoPlayer.open(videoPath)
        failed = check(video != null, "video opens", failed)
        if video != null {
            failed = check(video.width() > 0 && video.height() > 0, "video size", failed)
            let frame: ByteBuffer? = null
            let i = 0
            while i < 500 && frame == null {
                frame = video.next()
                wait(5)
                i += 1
            }
            failed = check(frame != null, "video frame", failed)
            if frame != null {
                let size = imageSize(frame)
                failed = check(size.width == video.width() && size.height == video.height(), "video frame size", failed)
            }
            failed = check(video.seek(0), "video seek", failed)
            failed = check(video.pending() >= 0, "video pending", failed)
            video.close()
        }
    }
    if failed == 0 { println!("media rust ok") }
    return failed
}
"#;


fn write_wav(path: &Path, rate: u32, channels: u16, frames: u32) {
    let data_len = frames * u32::from(channels) * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    let mut sample = 0u16;
    let mut i = 0;
    while i < frames {
        sample = sample.wrapping_add(331);
        let value = if (i / 32) % 2 == 0 { sample } else { sample.wrapping_sub(4000) };
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
        i += 1;
    }
    std::fs::write(path, bytes).unwrap();
}



#[test]
fn app_media_uses_rust_dependencies_for_all_four_areas() {
    let libs = native_libs();
    let package = vendor().join("app");
    let manifest = std::fs::read_to_string(package.join("Project.config")).unwrap();
    assert!(manifest.contains("rodio: { rust: \"0.23\""), "media must use native rodio");
    assert!(manifest.contains("rfd: { rust: \"0.18\""), "media must use native rfd");
    assert!(manifest.contains("nokhwa: { rust: \"0.10.11\""), "media must use native nokhwa");
    assert!(manifest.contains("ffmpeg: { rust: \"9.1.0\", package: \"ffmpeg-next\""), "media must use native ffmpeg");
    assert!(!manifest.contains("wrappers/media_rust"), "media_rust wrapper must be gone");
    assert!(!manifest.contains("media_cabi:"), "media_cabi must be gone from @std/app");
    let source = std::fs::read_to_string(package.join("src/media.rnx")).unwrap();
    assert!(!source.contains("from native \"media_cabi\""), "media still imports the C ABI");
    assert!(!source.contains("unsafe {"), "media no longer needs raw pointer calls");
    assert!(!source.contains("} from \"media\""), "media must not import the removed wrapper");
    assert!(source.contains("} from \"ffmpeg\""), "media must import ffmpeg");

    let base = scratch::dir("app-media-rust-backend");
    let app = base.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join("Project.config"),
        "export default {\n    project: { name: \"app-media-rust\", version: \"0.1.0\" },\n    entries: { main: \"src/main.rnx\" },\n    permissions: [\n        \"term:write\",\n        \"fs:read:/**\",\n        \"fs:write:/**\",\n        \"fs:delegated\",\n        { perm: \"env:read:RNX_TEST_VIDEO\", reason: \"optional video fixture\" },\n        { perm: \"env:read:RNX_AUDIO\", reason: \"audio backend mode\" },\n        { perm: \"env:read:RNX_CAMERA\", reason: \"camera stub mode\" },\n        { perm: \"env:read:RNX_HEADLESS\", reason: \"headless mode\" },\n        { perm: \"env:read:RNX_PICK_FILE\", reason: \"file picker stub\" },\n        \"unsafe:ffi\",\n        \"unsafe:raw_memory\",\n    ],\n}\n",
    )
    .unwrap();
    std::fs::write(app.join("src/main.rnx"), MAIN).unwrap();
    write_wav(&app.join("tone.wav"), 44100, 2, 22050);

    let lock = rnx(&app, &["lock"], &libs);
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
    let deplock = std::fs::read_to_string(app.join("Project.deplock")).unwrap();
    assert!(deplock.contains("ffmpeg-next"), "deplock must record native ffmpeg");
    assert!(deplock.contains("rodio"), "deplock must record native rodio");
    assert!(!deplock.contains("wrappers/media_rust"), "media_rust path must not be locked");
    assert!(!deplock.to_ascii_lowercase().contains("media_cabi"), "no native media_cabi may be locked");

    let build = rnx(&app, &["build"], &libs);
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bridge_root = app.join(".rnx-cache/rust-bridge");
    let mut bridge_source = String::new();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(bridge_root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("src/lib.rs")))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    for path in paths {
        bridge_source.push_str(&std::fs::read_to_string(path).unwrap());
    }
    for call in [
        "crate::ffmpeg::init()",
        "crate::ffmpeg::format::input(",
        "crate::ffmpeg::codec::context::Context::from_parameters(",
        "crate::ffmpeg::codec::packet::Packet::empty()",
    ] {
        assert!(bridge_source.contains(call), "bridge is missing {call}");
    }

    let video = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(|path| path.join(".rnx-cache/media-ci/clip.mp4"))
        .expect("repo media fixture");
    let mut command = Command::new(app.join(".rnx-cache/build/release/app-media-rust"));
    command
        .current_dir(&app)
        .env("RNX_AUDIO", "fast")
        .env("RNX_CAMERA", "stub")
        .env("RNX_HEADLESS", "1")
        .env("RNX_PICK_FILE", "/tmp/one.png\n/tmp/two.mp4")
        .env("LD_LIBRARY_PATH", libs);
    if video.is_file() {
        command.env("RNX_TEST_VIDEO", video);
    }
    let output = command.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("media rust ok"));
}
