//! Recording from the microphone or an audio interface. Nothing you record is played back while
//! recording (no monitoring). The input runs in its own audio callback, which passes what it hears
//! through a lock-free ring; the UI collects it. When recording stops, the take is lined up with
//! the song using both streams' clocks, so it sits where you played it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

use crate::audio::device_name;

/// Seconds of input the ring holds before the collector must have taken it.
const RING_SECONDS: usize = 8;
/// How often the collector empties the ring.
const COLLECT_EVERY: Duration = Duration::from_millis(10);
/// The longest take kept: just under the 10 minutes a sample may be.
pub const MAX_TAKE_SECONDS: usize = 595;

pub struct Recorder {
    /// Dropped first when finishing, so nothing more comes in.
    stream: Option<Stream>,
    /// What has been captured so far, filled by the collector thread.
    captured: Arc<Mutex<Captured>>,
    stop: Arc<AtomicBool>,
    collector: Option<JoinHandle<Collector>>,
    pub sample_rate: u32,
    /// When the first frame was captured, on the audio clock (nanoseconds; 0: not yet, or unknown).
    first_capture: Arc<AtomicU64>,
    /// Set if the ring ever filled (the collector fell behind and some input was lost).
    overflowed: Arc<AtomicBool>,
    pub device: String,
}

/// The take so far.
#[derive(Default)]
pub struct Captured {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    /// The loudest input since the UI last looked.
    pub level: f32,
}

/// Moves what the input callback hears out of its ring into the take. It runs on a thread of its
/// own, not the UI's, so the take keeps coming in while the window is hidden or minimised (macOS
/// slows or stops drawing then) or the UI is busy.
struct Collector {
    ring: rtrb::Consumer<f32>,
    channels: usize,
    captured: Arc<Mutex<Captured>>,
    /// The take stops growing here (the longest a sample may be), even if nobody stops it.
    max_frames: usize,
}

impl Collector {
    fn drain(&mut self) {
        let frames = self.ring.slots() / self.channels;

        let Ok(chunk) = self.ring.read_chunk(frames * self.channels) else {
            return;
        };

        let (first, second) = chunk.as_slices();
        let mut captured = self.captured.lock().unwrap_or_else(|e| e.into_inner());
        let Captured { left, right, level } = &mut *captured;
        let mut frame = [0.0f32; 2];
        let mut filled = 0;

        for (i, &sample) in first.iter().chain(second).enumerate() {
            // Mono inputs go to both sides; with more channels, the first two.
            let channel = i % self.channels;

            if channel < 2 {
                frame[channel] = sample;
                filled += 1;
            }

            if channel == self.channels - 1 {
                if left.len() < self.max_frames {
                    let (l, r) = (frame[0], if filled > 1 { frame[1] } else { frame[0] });
                    left.push(l);
                    right.push(r);
                    *level = level.max(l.abs()).max(r.abs());
                }

                filled = 0;
            }
        }

        drop(captured);
        chunk.commit_all();
    }

    /// Drains the ring every few milliseconds until told to stop, then once more.
    fn spawn(mut self, stop: Arc<AtomicBool>) -> JoinHandle<Collector> {
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                self.drain();
                std::thread::sleep(COLLECT_EVERY);
            }

            self.drain();
            self
        })
    }
}

/// A finished take, lined up with the song: frame 0 is the moment playback started.
pub struct Take {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub sample_rate: u32,
    pub overflowed: bool,
}

impl Recorder {
    /// Starts listening to `device` (by name; the system's default input when `None` or not found).
    pub fn start(device: Option<&str>) -> Result<Self, String> {
        let host = cpal::default_host();
        let named = device.and_then(|w| host.input_devices().ok()?.find(|d| device_name(d).as_deref() == Some(w)));
        let device = named.or_else(|| host.default_input_device()).ok_or("no microphone or audio input found")?;
        let name = device_name(&device).unwrap_or_else(|| "Audio input".into());
        let supported = device.default_input_config().map_err(|e| format!("can't read the input's settings: {e}"))?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let channels = config.channels.max(1) as usize;
        let (producer, ring) = rtrb::RingBuffer::new(config.sample_rate as usize * channels * RING_SECONDS);
        let first_capture = Arc::new(AtomicU64::new(0));
        let overflowed = Arc::new(AtomicBool::new(false));
        let shared = (producer, first_capture.clone(), overflowed.clone());

        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, shared),
            SampleFormat::I16 => build::<i16>(&device, &config, shared),
            SampleFormat::I32 => build::<i32>(&device, &config, shared),
            SampleFormat::U16 => build::<u16>(&device, &config, shared),
            other => return Err(format!("the input uses a sample format this can't record ({other})")),
        }?;

        stream.play().map_err(|e| format!("can't start the input: {e}"))?;
        let captured = Arc::new(Mutex::new(Captured::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let collector =
            Collector { ring, channels, captured: captured.clone(), max_frames: MAX_TAKE_SECONDS * config.sample_rate as usize }
                .spawn(stop.clone());

        Ok(Self {
            stream: Some(stream),
            captured,
            stop,
            collector: Some(collector),
            sample_rate: config.sample_rate,
            first_capture,
            overflowed,
            device: name,
        })
    }

    /// Looks at the take so far (briefly: the collector waits meanwhile).
    pub fn with_captured<R>(&self, f: impl FnOnce(&mut Captured) -> R) -> R {
        f(&mut self.captured.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn seconds(&self) -> f64 {
        self.with_captured(|c| c.left.len()) as f64 / self.sample_rate as f64
    }

    /// Stops listening and lines the take up with the song. `play_heard_at` is when playback
    /// started at the speakers (on the same clock; 0 if unknown, and then nothing is moved).
    pub fn finish(mut self, play_heard_at: u64) -> Take {
        drop(self.stream.take());
        self.stop.store(true, Ordering::Relaxed);

        if let Some(collector) = self.collector.take() {
            let _ = collector.join();
        }

        let captured_at = self.first_capture.load(Ordering::Relaxed);
        let Captured { left, right, .. } = std::mem::take(&mut *self.captured.lock().unwrap_or_else(|e| e.into_inner()));
        let offset = alignment(captured_at, play_heard_at, self.sample_rate);
        let (left, right) = shift(left, right, offset);
        Take { left, right, sample_rate: self.sample_rate, overflowed: self.overflowed.load(Ordering::Relaxed) }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// How many frames of the take came before the song started (negative: it started late, and needs
/// that much silence in front). Zero when either clock reading is unknown.
pub fn alignment(captured_at: u64, play_heard_at: u64, sample_rate: u32) -> i64 {
    if captured_at == 0 || play_heard_at == 0 {
        return 0;
    }

    let seconds = (play_heard_at as f64 - captured_at as f64) / 1e9;
    (seconds * sample_rate as f64).round() as i64
}

fn shift(mut left: Vec<f32>, mut right: Vec<f32>, offset: i64) -> (Vec<f32>, Vec<f32>) {
    if offset > 0 {
        let n = (offset as usize).min(left.len());
        left.drain(..n);
        right.drain(..n);
    } else if offset < 0 {
        let n = offset.unsigned_abs() as usize;
        left.splice(0..0, std::iter::repeat_n(0.0, n));
        right.splice(0..0, std::iter::repeat_n(0.0, n));
    }

    (left, right)
}

type Shared = (rtrb::Producer<f32>, Arc<AtomicU64>, Arc<AtomicBool>);

fn build<T>(device: &cpal::Device, config: &StreamConfig, shared: Shared) -> Result<Stream, String>
where
    T: SizedSample + 'static,
    f32: FromSample<T>,
{
    let (mut ring, first_capture, overflowed) = shared;

    let callback = move |data: &[T], info: &cpal::InputCallbackInfo| {
        if first_capture.load(Ordering::Relaxed) == 0 {
            // `max(1)`: a clock reading of exactly 0 means "unknown".
            first_capture.store((info.timestamp().capture.as_nanos() as u64).max(1), Ordering::Relaxed);
        }

        // Whole blocks only, so channels stay in step even when the ring is nearly full.
        match ring.write_chunk_uninit(data.len()) {
            Ok(chunk) => {
                chunk.fill_from_iter(data.iter().map(|&s| f32::from_sample(s)));
            }
            Err(_) => overflowed.store(true, Ordering::Relaxed),
        }
    };

    let on_error = |e: cpal::Error| eprintln!("audio input: {e}");
    device.build_input_stream(*config, callback, on_error, None).map_err(|e| format!("can't open the input: {e}"))
}

/// Writes a take as a 32-bit float WAV file at its own sample rate.
pub fn write_take(path: &std::path::Path, take: &Take) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }

    let spec =
        hound::WavSpec { channels: 2, sample_rate: take.sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;

    for (l, r) in take.left.iter().zip(&take.right) {
        writer.write_sample(*l).map_err(|e| e.to_string())?;
        writer.write_sample(*r).map_err(|e| e.to_string())?;
    }

    writer.finalize().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_line_up_with_when_playback_was_heard() {
        // Input started 0.25 s before the song was heard: those frames go.
        assert_eq!(alignment(1_000_000_000, 1_250_000_000, 48_000), 12_000);
        // Input started 10 ms after: 480 frames of silence in front.
        assert_eq!(alignment(1_010_000_000, 1_000_000_000, 48_000), -480);
        assert_eq!(alignment(0, 1_000_000_000, 48_000), 0, "no clock: left as it is");

        let (l, r) = shift(vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0], 1);
        assert_eq!((l, r), (vec![2.0, 3.0], vec![5.0, 6.0]));
        let (l, _) = shift(vec![1.0], vec![1.0], -2);
        assert_eq!(l, vec![0.0, 0.0, 1.0]);
    }

    /// The take comes in on its own thread: nobody has to ask for it (the window can be minimised).
    #[test]
    fn input_is_collected_without_the_ui() {
        let (mut producer, ring) = rtrb::RingBuffer::new(1024);
        let captured = Arc::new(Mutex::new(Captured::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = Collector { ring, channels: 3, captured: captured.clone(), max_frames: 1000 }.spawn(stop.clone());

        // Three channels a frame: the first two are kept.
        for v in [0.1, -0.2, 9.0, 0.3, 0.4, 9.0] {
            producer.push(v).unwrap();
        }

        let deadline = std::time::Instant::now() + Duration::from_secs(2);

        while captured.lock().unwrap().left.len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }

        stop.store(true, Ordering::Relaxed);
        thread.join().unwrap();
        let c = captured.lock().unwrap();
        assert_eq!((c.left.clone(), c.right.clone()), (vec![0.1, 0.3], vec![-0.2, 0.4]));
        assert_eq!(c.level, 0.4);
    }
}
