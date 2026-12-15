//! The connection to the computer's audio output. The engine runs inside the output callback.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use gill_engine::{Engine, EngineHandle, Shared};

/// Sample rate used when there is no output to follow (the engine still runs for the UI).
const FALLBACK_RATE: u32 = 48_000;

pub struct Output {
    pub handle: EngineHandle,
    /// Kept alive for as long as sound should play; `None` when no output could be opened.
    _stream: Option<Stream>,
    /// Without an output, the engine runs on a silent clock thread until this is set.
    silent_clock_stop: Option<Arc<AtomicBool>>,
    pub description: String,
    pub problem: Option<String>,
    /// Set by the audio system when the device goes away or fails.
    pub failed: Arc<AtomicBool>,
    /// When the last start of playback reached the speakers, on the audio clock (nanoseconds; 0:
    /// not known). Recordings line up with it.
    pub play_heard_at: Arc<AtomicU64>,
}

/// The output devices' names.
pub fn output_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.output_devices().map(|d| d.filter_map(|d| device_name(&d)).collect()).unwrap_or_default()
}

/// The input devices' names.
pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices().map(|d| d.filter_map(|d| device_name(&d)).collect()).unwrap_or_default()
}

pub fn device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

impl Output {
    /// Opens `device` (by name; the system's default when `None` or not found) with blocks of
    /// `buffer` frames (the device's choice when `None`).
    pub fn open(device: Option<&str>, buffer: Option<u32>) -> Self {
        let failed = Arc::new(AtomicBool::new(false));
        let play_heard_at = Arc::new(AtomicU64::new(0));

        match open_device(device, buffer, failed.clone(), play_heard_at.clone()) {
            Ok((handle, stream, description)) => {
                Output { handle, _stream: Some(stream), silent_clock_stop: None, description, problem: None, failed, play_heard_at }
            }
            Err(problem) => {
                // Keep everything working (the playhead, the meters), just without sound.
                let (handle, engine) = gill_engine::engine::new(FALLBACK_RATE);
                let stop = Arc::new(AtomicBool::new(false));
                run_silent_clock(engine, stop.clone());
                let description = "No audio output".into();
                Output { handle, _stream: None, silent_clock_stop: Some(stop), description, problem: Some(problem), failed, play_heard_at }
            }
        }
    }

    pub fn has_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if let Some(stop) = &self.silent_clock_stop {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

/// Runs the engine in real time with nowhere to send the sound.
fn run_silent_clock(mut engine: Engine, stop: Arc<AtomicBool>) {
    const BLOCK: usize = 512;
    let block_time = Duration::from_secs_f64(BLOCK as f64 / FALLBACK_RATE as f64);

    std::thread::spawn(move || {
        let mut buffer = vec![0.0f32; BLOCK * 2];
        let mut next = Instant::now();

        while !stop.load(Ordering::Relaxed) {
            engine.process(&mut buffer, 2);
            next += block_time;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
}

fn open_device(
    wanted: Option<&str>,
    buffer: Option<u32>,
    failed: Arc<AtomicBool>,
    heard: Arc<AtomicU64>,
) -> Result<(EngineHandle, Stream, String), String> {
    let host = cpal::default_host();
    let named = wanted.and_then(|w| host.output_devices().ok()?.find(|d| device_name(d).as_deref() == Some(w)));
    let device = named.or_else(|| host.default_output_device()).ok_or("no audio output device found")?;
    let name = device_name(&device).unwrap_or_else(|| "Audio output".into());
    let supported = device.default_output_config().map_err(|e| format!("can't read the output's settings: {e}"))?;
    let format = supported.sample_format();
    let mut config: StreamConfig = supported.into();

    if let Some(frames) = buffer {
        config.buffer_size = BufferSize::Fixed(frames);
    }

    let (handle, engine) = gill_engine::engine::new(config.sample_rate);
    let shared = handle.shared.clone();
    let description = format!("{name} · {} kHz", config.sample_rate as f32 / 1000.0);
    let context = Context { engine, failed, shared, heard };

    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, &config, context),
        SampleFormat::I16 => build::<i16>(&device, &config, context),
        SampleFormat::I32 => build::<i32>(&device, &config, context),
        SampleFormat::U16 => build::<u16>(&device, &config, context),
        other => return Err(format!("the output uses a sample format this can't play ({other})")),
    }?;

    stream.play().map_err(|e| format!("can't start the output: {e}"))?;
    Ok((handle, stream, description))
}

/// Scratch space for outputs that don't take floats, allocated once (frames × channels).
const SCRATCH: usize = 8192 * 2;

/// What the output callback works with.
struct Context {
    engine: Engine,
    failed: Arc<AtomicBool>,
    shared: Arc<Shared>,
    heard: Arc<AtomicU64>,
}

fn build<T>(device: &cpal::Device, config: &StreamConfig, context: Context) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32> + 'static,
{
    let Context { mut engine, failed, shared, heard } = context;
    let channels = config.channels as usize;
    let mut scratch = vec![0.0f32; SCRATCH - SCRATCH % channels.max(1)];

    let callback = move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
        let was_playing = shared.is_playing();

        // Floats go straight through; other formats are rendered in pieces and converted.
        if let Some(floats) = as_f32(data) {
            engine.process(floats, channels);
        } else {
            for piece in data.chunks_mut(scratch.len()) {
                let buffer = &mut scratch[..piece.len()];
                engine.process(buffer, channels);

                for (out, sample) in piece.iter_mut().zip(buffer.iter()) {
                    *out = T::from_sample(sample.clamp(-1.0, 1.0));
                }
            }
        }

        // Playback started in this block (at its first frame): note when that reaches the speakers.
        if !was_playing && shared.is_playing() {
            heard.store(info.timestamp().playback.as_nanos() as u64, Ordering::Relaxed);
        }
    };

    let on_error = move |e: cpal::Error| {
        eprintln!("audio output: {e}");
        failed.store(true, Ordering::Relaxed);
    };

    device.build_output_stream(*config, callback, on_error, None).map_err(|e| format!("can't open the output: {e}"))
}

/// The buffer as floats, when that's what it holds.
fn as_f32<T: 'static>(data: &mut [T]) -> Option<&mut [f32]> {
    if std::any::TypeId::of::<T>() == std::any::TypeId::of::<f32>() {
        // SAFETY: T is f32 (checked just above), so the slice has the same layout and length.
        Some(unsafe { std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<f32>(), data.len()) })
    } else {
        None
    }
}
