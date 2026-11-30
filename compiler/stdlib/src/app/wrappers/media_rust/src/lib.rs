//! Plain Rust surface for the `@std/app` media API.
//!
//! The generated bridge calls these flat functions with scalar, string, and
//! typed buffer arguments. Each open function returns a positive id that
//! stays valid until the matching close call. Handles are kept in ordered
//! maps so the bridge never sees a raw pointer.

mod audio;
mod camera;
mod frame;
mod picker;
mod video;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard};

static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static AUDIO: Mutex<BTreeMap<i64, audio::Audio>> = Mutex::new(BTreeMap::new());
static VIDEO: Mutex<BTreeMap<i64, video::Video>> = Mutex::new(BTreeMap::new());
static CAMERA: Mutex<BTreeMap<i64, camera::Camera>> = Mutex::new(BTreeMap::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn next_id() -> i64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn copy_out(out: &mut [u8], data: &[u8]) -> i64 {
    if data.len() > out.len() {
        return -4;
    }
    out[..data.len()].copy_from_slice(data);
    data.len() as i64
}

fn with_audio<T>(handle: i64, call: impl FnOnce(&audio::Audio) -> T) -> Option<T> {
    let map = lock(&AUDIO);
    let value = map.get(&handle)?;
    Some(call(value))
}

fn with_video<T>(handle: i64, call: impl FnOnce(&mut video::Video) -> T) -> Option<T> {
    let mut map = lock(&VIDEO);
    let value = map.get_mut(&handle)?;
    Some(call(value))
}

fn with_camera<T>(handle: i64, call: impl FnOnce(&mut camera::Camera) -> T) -> Option<T> {
    let mut map = lock(&CAMERA);
    let value = map.get_mut(&handle)?;
    Some(call(value))
}

pub fn abi_version() -> i64 {
    1
}

pub fn pick_file(title: &str, filters: &str, out: &mut [u8]) -> i64 {
    match picker::pick_file(title, filters) {
        Some(path) => copy_out(out, path.as_bytes()),
        None => 0,
    }
}

pub fn pick_files(title: &str, filters: &str, out: &mut [u8]) -> i64 {
    let paths = picker::pick_files(title, filters);
    if paths.is_empty() {
        return 0;
    }
    copy_out(out, paths.join("\n").as_bytes())
}

pub fn audio_open(path: &str) -> i64 {
    let Some(value) = audio::Audio::open(path) else {
        return 0;
    };
    let handle = next_id();
    lock(&AUDIO).insert(handle, value);
    handle
}

pub fn audio_close(handle: i64) {
    let value = { lock(&AUDIO).remove(&handle) };
    drop(value);
}

pub fn audio_play(handle: i64) -> i64 {
    with_audio(handle, |value| value.play()).unwrap_or(-1)
}

pub fn audio_pause(handle: i64) -> i64 {
    with_audio(handle, |value| value.pause()).unwrap_or(-1)
}

pub fn audio_stop(handle: i64) -> i64 {
    with_audio(handle, |value| value.stop()).unwrap_or(-1)
}

pub fn audio_seek(handle: i64, ms: i64) -> i64 {
    with_audio(handle, |value| value.seek(ms)).unwrap_or(-1)
}

pub fn audio_position(handle: i64) -> i64 {
    with_audio(handle, |value| value.position()).unwrap_or(-1)
}

pub fn audio_duration(handle: i64) -> i64 {
    with_audio(handle, |value| value.duration()).unwrap_or(-1)
}

pub fn audio_channels(handle: i64) -> i64 {
    with_audio(handle, |value| value.channels()).unwrap_or(-1)
}

pub fn audio_rate(handle: i64) -> i64 {
    with_audio(handle, |value| value.rate()).unwrap_or(-1)
}

pub fn audio_volume(handle: i64, percent: i32) -> i64 {
    with_audio(handle, |value| value.volume(percent)).unwrap_or(-1)
}

pub fn audio_state(handle: i64) -> i64 {
    with_audio(handle, |value| value.state()).unwrap_or(-1)
}

pub fn audio_pending(handle: i64) -> i64 {
    with_audio(handle, |value| value.pending()).unwrap_or(-1)
}

pub fn video_open(path: &str) -> i64 {
    let Some(value) = video::Video::open(path) else {
        return 0;
    };
    let handle = next_id();
    lock(&VIDEO).insert(handle, value);
    handle
}

pub fn video_close(handle: i64) {
    let value = { lock(&VIDEO).remove(&handle) };
    drop(value);
}

pub fn video_info(handle: i64, lane: i32) -> i64 {
    with_video(handle, |value| value.info(lane)).unwrap_or(-1)
}

pub fn video_next(handle: i64, out: &mut [u8]) -> i64 {
    with_video(handle, |value| value.try_next()).unwrap_or(None).map_or(-1, |frame| copy_out(out, &frame))
}

pub fn video_seek(handle: i64, ms: i64) -> i64 {
    with_video(handle, |value| value.seek(ms)).unwrap_or(-1)
}

pub fn video_pending(handle: i64) -> i64 {
    with_video(handle, |value| value.pending()).unwrap_or(-1)
}

pub fn camera_open(device: &str, width: i32, height: i32) -> i64 {
    let Some(value) = camera::Camera::open(device, width, height) else {
        return 0;
    };
    let handle = next_id();
    lock(&CAMERA).insert(handle, value);
    handle
}

pub fn camera_devices() -> i64 {
    camera::device_count()
}

pub fn camera_close(handle: i64) {
    let value = { lock(&CAMERA).remove(&handle) };
    drop(value);
}

pub fn camera_info(handle: i64, lane: i32) -> i64 {
    with_camera(handle, |value| value.info(lane)).unwrap_or(-1)
}

pub fn camera_next(handle: i64, out: &mut [u8]) -> i64 {
    with_camera(handle, |value| value.try_next()).unwrap_or(None).map_or(-1, |frame| copy_out(out, &frame))
}

pub fn camera_pending(handle: i64) -> i64 {
    with_camera(handle, |value| value.pending()).unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_out_reports_length_and_overflow() {
        let mut out = [0u8; 4];
        assert_eq!(copy_out(&mut out, b"ab"), 2);
        assert_eq!(&out[..2], b"ab");
        assert_eq!(copy_out(&mut out, b"abcde"), -4);
    }
}
