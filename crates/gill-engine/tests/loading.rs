//! Loading samples from files: formats, channel layouts and sample-rate conversion.

use std::path::PathBuf;

use gill_engine::load_sample;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("gill-test-{}-{name}", std::process::id()))
}

fn write_wav(path: &PathBuf, rate: u32, channels: u16, frames: usize, value: impl Fn(usize, u16) -> f32) {
    let spec = hound::WavSpec { channels, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();

    for i in 0..frames {
        for c in 0..channels {
            writer.write_sample((value(i, c) * 32767.0) as i16).unwrap();
        }
    }

    writer.finalize().unwrap();
}

fn rms(signal: &[f32]) -> f32 {
    (signal.iter().map(|v| v * v).sum::<f32>() / signal.len() as f32).sqrt()
}

#[test]
fn mono_44k1_becomes_stereo_48k() {
    let path = temp_path("mono.wav");
    let tone = |i: usize, _| 0.5 * (std::f32::consts::TAU * 1000.0 * i as f32 / 44_100.0).sin();
    write_wav(&path, 44_100, 1, 44_100, tone);

    let sample = load_sample(&path, 48_000).unwrap();
    std::fs::remove_file(&path).ok();

    assert_eq!(sample.name, "gill-test-".to_owned() + &std::process::id().to_string() + "-mono");
    assert!((sample.frames() as i64 - 48_000).abs() <= 2, "one second stays one second: {} frames", sample.frames());
    assert_eq!(sample.left, sample.right, "mono goes to both sides");
    let level = rms(&sample.left[4800..43_200]);
    assert!((level - 0.5 / 2f32.sqrt()).abs() < 0.01, "the tone keeps its level: rms {level}");

    // Still a 1 kHz tone: 2 zero crossings per millisecond.
    let crossings = sample.left[4800..43_200].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!((crossings as i64 - 800).abs() <= 1, "{crossings} upward crossings in 0.8 s");
}

#[test]
fn stereo_at_the_engine_rate_is_untouched() {
    let path = temp_path("stereo.wav");
    write_wav(&path, 48_000, 2, 1000, |i, c| if c == 0 { 0.25 } else { -0.5 * (i % 2) as f32 });
    let sample = load_sample(&path, 48_000).unwrap();
    std::fs::remove_file(&path).ok();

    assert_eq!(sample.frames(), 1000);
    assert!(sample.left.iter().all(|v| (v - 0.25).abs() < 1e-4));
    assert!((sample.right[1] + 0.5).abs() < 1e-4 && sample.right[0].abs() < 1e-4);
}

#[test]
fn not_audio_is_an_error() {
    let path = temp_path("notes.txt");
    std::fs::write(&path, "not audio").unwrap();
    let result = load_sample(&path, 48_000);
    std::fs::remove_file(&path).ok();
    assert!(result.is_err());
    assert!(load_sample(&temp_path("missing.wav"), 48_000).is_err());
}
