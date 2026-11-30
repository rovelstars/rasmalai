//! Audio decode and playback built on rodio and cpal.
//!
//! A decoder thread reads the file with rodio and fills a bounded ring of
//! interleaved f32 samples. A cpal callback drains the ring into the default
//! output device when one exists. Without a device, or under `RNX_AUDIO=null`
//! and `RNX_AUDIO=fast`, a sink thread drains into a pacing or immediate null
//! sink. Both states are owned by one mutex and one condition variable.

use std::collections::VecDeque;
use std::env;
use std::fs::File;
use std::io::BufReader;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::decoder::DecoderBuilder;
use rodio::Source;

const STATE_STOPPED: i64 = 0;
const STATE_PLAYING: i64 = 1;
const STATE_PAUSED: i64 = 2;
const STATE_ENDED: i64 = 3;

struct Core {
    samples: VecDeque<f32>,
    capacity: usize,
    state: i64,
    position_frames: u64,
    seek_target_ms: i64,
    seek_gen: u64,
    decoder_done: bool,
}

struct Shared {
    core: Mutex<Core>,
    cv: Condvar,
    stop: AtomicBool,
    volume: AtomicI32,
    rate: u32,
    channels: u16,
    duration_ms: i64,
    path: String,
}

pub struct Audio {
    shared: Arc<Shared>,
    decoder: Option<JoinHandle<()>>,
    sink: Option<JoinHandle<()>>,
    stream: Option<cpal::Stream>,
}

fn lock(core: &Mutex<Core>) -> std::sync::MutexGuard<'_, Core> {
    match core.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn wait<'a>(cv: &Condvar, guard: std::sync::MutexGuard<'a, Core>) -> std::sync::MutexGuard<'a, Core> {
    match cv.wait(guard) {
        Ok(next) => next,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn wait_timeout<'a>(cv: &Condvar, guard: std::sync::MutexGuard<'a, Core>, timeout: Duration) -> std::sync::MutexGuard<'a, Core> {
    match cv.wait_timeout(guard, timeout) {
        Ok((next, _)) => next,
        Err(poisoned) => poisoned.into_inner().0,
    }
}

fn position_ms(core: &Core, rate: u32) -> i64 {
    let rate = u128::from(rate.max(1));
    ((u128::from(core.position_frames) * 1000) / rate).min(i64::MAX as u128) as i64
}

fn open_decoder(path: &str, target_ms: i64) -> Option<rodio::Decoder<BufReader<File>>> {
    let file = File::open(path).ok()?;
    let mut decoder = DecoderBuilder::new().with_data(BufReader::new(file)).build().ok()?;
    if target_ms > 0 {
        decoder.try_seek(Duration::from_millis(target_ms.max(0) as u64)).ok()?;
    }
    Some(decoder)
}

fn push_sample(shared: &Shared, sample: f32, gen: u64) -> bool {
    let mut core = lock(&shared.core);
    while core.samples.len() >= core.capacity {
        if shared.stop.load(Ordering::Relaxed) || core.seek_gen != gen {
            return false;
        }
        core = wait(&shared.cv, core);
    }
    if shared.stop.load(Ordering::Relaxed) || core.seek_gen != gen {
        return false;
    }
    core.samples.push_back(sample);
    true
}

fn take_samples(shared: &Shared, out: &mut [f32]) -> usize {
    let mut count = 0;
    {
        let mut core = lock(&shared.core);
        if core.state != STATE_PLAYING {
            return 0;
        }
        while count < out.len() {
            match core.samples.pop_front() {
                Some(sample) => {
                    out[count] = sample;
                    count += 1;
                }
                None => break,
            }
        }
        if count == 0 && core.decoder_done {
            core.state = STATE_ENDED;
        }
    }
    shared.cv.notify_all();
    let volume = shared.volume.load(Ordering::Relaxed) as f32 / 100.0;
    if (volume - 1.0).abs() > f32::EPSILON {
        for sample in &mut out[..count] {
            *sample *= volume;
        }
    }
    let frames = count / shared.channels.max(1) as usize;
    if frames > 0 {
        let mut core = lock(&shared.core);
        core.position_frames = core.position_frames.saturating_add(frames as u64);
        if shared.duration_ms > 0
            && position_ms(&core, shared.rate) >= shared.duration_ms
            && core.state == STATE_PLAYING
        {
            core.state = STATE_ENDED;
        }
    }
    count
}

fn decoder_loop(shared: Arc<Shared>) {
    loop {
        let (gen, target) = {
            let core = lock(&shared.core);
            (core.seek_gen, core.seek_target_ms)
        };
        let Some(mut decoder) = open_decoder(&shared.path, target) else {
            let mut core = lock(&shared.core);
            if core.seek_gen == gen {
                core.decoder_done = true;
            }
            shared.cv.notify_all();
            break;
        };
        loop {
            let (stop, current_gen) = {
                let core = lock(&shared.core);
                (shared.stop.load(Ordering::Relaxed), core.seek_gen)
            };
            if stop || current_gen != gen {
                break;
            }
            let Some(sample) = decoder.next() else {
                let mut core = lock(&shared.core);
                if core.seek_gen == gen {
                    core.decoder_done = true;
                }
                drop(core);
                shared.cv.notify_all();
                break;
            };
            if !push_sample(&shared, sample, gen) {
                break;
            }
        }
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        let mut core = lock(&shared.core);
        while core.seek_gen == gen && !shared.stop.load(Ordering::Relaxed) {
            core = wait(&shared.cv, core);
        }
    }
}

fn open_device(shared: Arc<Shared>) -> Option<cpal::Stream> {
    let device = cpal::default_host().default_output_device()?;
    let config = device.default_output_config().ok()?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return None;
    }
    let mut stream_config = config.config();
    stream_config.channels = shared.channels;
    stream_config.sample_rate = shared.rate;
    let callback_shared = Arc::clone(&shared);
    let stream = device
        .build_output_stream(
            stream_config,
            move |data: &mut [f32], _| {
                let count = take_samples(&callback_shared, data);
                for sample in &mut data[count..] {
                    *sample = 0.0;
                }
            },
            |_error| {},
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(stream)
}

fn null_sink_loop(shared: Arc<Shared>, realtime: bool) {
    let mut scratch = vec![0.0f32; 1024];
    let rate = shared.rate.max(1) as f64;
    let channels = shared.channels.max(1) as usize;
    let mut deadline = Instant::now();
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        let count = take_samples(&shared, &mut scratch);
        let frames = count / channels;
        if frames > 0 && realtime {
            let step = Duration::from_secs_f64(frames as f64 / rate);
            let target = deadline + step;
            let now = Instant::now();
            if target > now {
                thread::sleep(target - now);
            }
            deadline = target.max(now);
        } else if count == 0 {
            let core = lock(&shared.core);
            if shared.stop.load(Ordering::Relaxed) || core.state == STATE_ENDED {
                return;
            }
            drop(core);
            let guard = wait_timeout(&shared.cv, lock(&shared.core), Duration::from_millis(20));
            drop(guard);
            deadline = Instant::now();
        } else {
            thread::yield_now();
        }
    }
}

impl Audio {
    pub fn open(path: &str) -> Option<Audio> {
        let decoder = open_decoder(path, 0)?;
        let channels = decoder.channels().get();
        let rate = decoder.sample_rate().get();
        let duration_ms = decoder
            .total_duration()
            .map(|value| value.as_millis().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        drop(decoder);

        let capacity = (rate as usize)
            .saturating_mul(channels as usize)
            .saturating_mul(2)
            .max(channels as usize);
        let shared = Arc::new(Shared {
            core: Mutex::new(Core {
                samples: VecDeque::with_capacity(capacity),
                capacity,
                state: STATE_PAUSED,
                position_frames: 0,
                seek_target_ms: 0,
                seek_gen: 0,
                decoder_done: false,
            }),
            cv: Condvar::new(),
            stop: AtomicBool::new(false),
            volume: AtomicI32::new(100),
            rate,
            channels,
            duration_ms,
            path: path.to_string(),
        });

        let decoder_shared = Arc::clone(&shared);
        let decoder = thread::Builder::new()
            .name("media-audio-decode".into())
            .spawn(move || decoder_loop(decoder_shared))
            .ok()?;

        let mode = env::var("RNX_AUDIO").unwrap_or_default();
        let use_device = mode != "null" && mode != "fast";
        let stream = if use_device { open_device(Arc::clone(&shared)) } else { None };
        let sink = if stream.is_none() {
            let sink_shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("media-audio-sink".into())
                .spawn(move || null_sink_loop(sink_shared, mode != "fast"))
                .ok()
        } else {
            None
        };
        if decoder.is_finished() || (stream.is_none() && sink.is_none()) {
            shared.stop.store(true, Ordering::Relaxed);
            shared.cv.notify_all();
            let _ = decoder.join();
            return None;
        }

        Some(Audio {
            shared,
            decoder: Some(decoder),
            sink,
            stream,
        })
    }

    pub fn play(&self) -> i64 {
        {
            let mut core = lock(&self.shared.core);
            if core.state == STATE_ENDED {
                core.samples.clear();
                core.position_frames = 0;
                core.seek_target_ms = 0;
                core.seek_gen = core.seek_gen.wrapping_add(1);
                core.decoder_done = false;
            }
            core.state = STATE_PLAYING;
        }
        self.shared.cv.notify_all();
        0
    }

    pub fn pause(&self) -> i64 {
        {
            let mut core = lock(&self.shared.core);
            if core.state == STATE_PLAYING {
                core.state = STATE_PAUSED;
            }
        }
        self.shared.cv.notify_all();
        0
    }

    pub fn stop(&self) -> i64 {
        {
            let mut core = lock(&self.shared.core);
            core.state = STATE_STOPPED;
            core.samples.clear();
            core.position_frames = 0;
            core.seek_target_ms = 0;
            core.seek_gen = core.seek_gen.wrapping_add(1);
            core.decoder_done = false;
        }
        self.shared.cv.notify_all();
        0
    }

    pub fn seek(&self, ms: i64) -> i64 {
        let target = ms.clamp(0, self.shared.duration_ms.max(0));
        {
            let mut core = lock(&self.shared.core);
            core.samples.clear();
            core.seek_target_ms = target;
            core.seek_gen = core.seek_gen.wrapping_add(1);
            core.decoder_done = false;
            core.position_frames = ((target as u128) * (self.shared.rate as u128) / 1000)
                .min(u64::MAX as u128) as u64;
            if core.state == STATE_ENDED {
                core.state = STATE_PAUSED;
            }
        }
        self.shared.cv.notify_all();
        target
    }

    pub fn position(&self) -> i64 {
        position_ms(&lock(&self.shared.core), self.shared.rate)
    }

    pub fn duration(&self) -> i64 {
        self.shared.duration_ms
    }

    pub fn channels(&self) -> i64 {
        i64::from(self.shared.channels)
    }

    pub fn rate(&self) -> i64 {
        i64::from(self.shared.rate)
    }

    pub fn volume(&self, percent: i32) -> i64 {
        self.shared.volume.store(percent.clamp(0, 200), Ordering::Relaxed);
        0
    }

    pub fn state(&self) -> i64 {
        lock(&self.shared.core).state
    }

    pub fn pending(&self) -> i64 {
        lock(&self.shared.core).samples.len() as i64
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.cv.notify_all();
        if let Some(handle) = self.decoder.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.sink.take() {
            let _ = handle.join();
        }
        self.stream.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_codes_are_stable() {
        assert_eq!((STATE_STOPPED, STATE_PLAYING, STATE_PAUSED, STATE_ENDED), (0, 1, 2, 3));
    }
}
