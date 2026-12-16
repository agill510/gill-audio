//! Exporting: the project played into an engine of its own, faster than real time, then written as
//! WAV or MP3. Runs on a background thread; the UI watches its [`Progress`].

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gill_engine::Command;
use gill_engine::engine::{self, PlayMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Wav16,
    Wav24,
    Wav32Float,
    /// At this many kbps.
    Mp3(u32),
}

impl Format {
    pub const ALL: [Format; 6] = [Format::Wav16, Format::Wav24, Format::Wav32Float, Format::Mp3(320), Format::Mp3(256), Format::Mp3(192)];

    pub fn label(self) -> String {
        match self {
            Format::Wav16 => "WAV, 16-bit".into(),
            Format::Wav24 => "WAV, 24-bit".into(),
            Format::Wav32Float => "WAV, 32-bit float".into(),
            Format::Mp3(kbps) => format!("MP3, {kbps} kbps"),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Mp3(_) => "mp3",
            _ => "wav",
        }
    }
}

pub struct Job {
    /// Everything the engine needs to play the project (see `project::project_commands`).
    pub commands: Vec<Command>,
    pub mode: PlayMode,
    /// Where playback starts, in steps (song mode).
    pub start_step: u64,
    /// Just this stretch of the song (in steps), when a selection is exported.
    pub range: Option<(u64, u64)>,
    /// Exactly this many frames, silence and all (stems all match the mix's length).
    pub exact_frames: Option<u64>,
    pub tempo: f64,
    pub sample_rate: u32,
    /// How long the song (or pattern) is, before its tails ring out.
    pub length_frames: u64,
    pub format: Format,
    pub path: PathBuf,
}

/// How far an export has got, shared with the UI: through the current render, and through the
/// renders it takes (stems take several).
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub stage: AtomicU64,
    pub stages: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed).max(1);
        let within = (self.done.load(Ordering::Relaxed) as f32 / total as f32).min(1.0);
        let stages = self.stages.load(Ordering::Relaxed).max(1) as f32;
        ((self.stage.load(Ordering::Relaxed) as f32 + within) / stages).min(1.0)
    }
}

#[derive(Debug)]
pub struct Report {
    pub path: PathBuf,
    pub seconds: f64,
    /// The loudest sample, in dBFS: above 0, the export clipped.
    pub peak_db: f32,
    /// Files written (stems: one per track; `path` is then their folder).
    pub files: usize,
}

const BLOCK: usize = 512;
/// After the end, rendering goes on until this long has been silent (tails die away)...
const TAIL_SILENCE_SECONDS: f64 = 1.0;
/// ...or this long has passed.
const MAX_TAIL_SECONDS: f64 = 15.0;
/// Below this (about -100 dB) counts as silence.
const SILENT: f32 = 1e-5;

/// Plays the job's project and returns the audio, left and right.
pub fn render(job: &mut Job, progress: &Progress) -> Result<(Vec<f32>, Vec<f32>), String> {
    let (mut handle, mut engine) = engine::new(job.sample_rate);
    let rate = job.sample_rate as f64;
    let mut buffer = vec![0.0f32; BLOCK * 2];
    let commands = std::mem::take(&mut job.commands).into_iter().chain([
        Command::SetTempo(job.tempo),
        Command::SetLooping(false),
        Command::SetMode(job.mode),
        Command::SetRange(job.range),
        Command::SetPosition(job.start_step),
        Command::Play,
    ]);

    // The queue holds a few thousand commands: when it's full, let the engine take them in.
    for command in commands {
        let mut command = command;

        while let Err(back) = handle.try_send(command) {
            engine.process(&mut [], 2);
            handle.collect_garbage();
            command = back;
        }
    }

    let tail_max = (MAX_TAIL_SECONDS * rate) as u64;
    progress.total.store(job.length_frames + (2.0 * rate) as u64, Ordering::Relaxed);
    let (mut left, mut right) = (Vec::with_capacity(job.length_frames as usize), Vec::with_capacity(job.length_frames as usize));
    let mut started = false;
    let mut tail = 0u64;
    let mut silent = 0u64;
    // With delay compensation the whole mix comes out this late: those first frames are dropped.
    let mut skip = None;

    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }

        engine.process(&mut buffer, 2);
        handle.collect_garbage();
        let skip = *skip.get_or_insert_with(|| handle.shared.compensation() as u64);
        let playing = handle.shared.is_playing();
        started |= playing;

        for frame in buffer.as_chunks::<2>().0 {
            left.push(frame[0]);
            right.push(frame[1]);
        }

        if started && !playing && job.exact_frames.is_none() {
            // Ringing out: stop after a stretch of silence.
            tail += BLOCK as u64;
            let quiet = buffer.iter().all(|v| v.abs() < SILENT);
            silent = if quiet { silent + BLOCK as u64 } else { 0 };

            if silent as f64 >= TAIL_SILENCE_SECONDS * rate || tail >= tail_max {
                break;
            }
        }

        // A guard: a song can't run on forever.
        if left.len() as u64 > job.length_frames * 2 + tail_max + rate as u64 * 10 + skip {
            break;
        }

        progress.done.store(left.len() as u64, Ordering::Relaxed);

        if job.exact_frames.is_some_and(|n| left.len() as u64 >= n + skip) {
            break;
        }
    }

    let skip = (skip.unwrap_or(0) as usize).min(left.len());
    left.drain(..skip);
    right.drain(..skip);

    if let Some(n) = job.exact_frames {
        left.resize(n as usize, 0.0);
        right.resize(n as usize, 0.0);
        return Ok((left, right));
    }

    // Keep a short stretch of the silence at the end, not all of it.
    let keep = (0.25 * rate) as usize;
    let last_sound = left.iter().zip(&right).rposition(|(l, r)| l.abs().max(r.abs()) >= SILENT).unwrap_or(0);
    let end = (last_sound + keep).min(left.len()).max((job.length_frames as usize).min(left.len()));
    left.truncate(end);
    right.truncate(end);
    Ok((left, right))
}

/// Renders and writes the file.
pub fn export(mut job: Job, progress: Arc<Progress>) -> Result<Report, String> {
    progress.stages.store(1, Ordering::Relaxed);
    let (left, right) = render(&mut job, &progress)?;
    let peak = write(&job, &left, &right)?;
    progress.done.store(progress.total.load(Ordering::Relaxed), Ordering::Relaxed);
    Ok(Report { path: job.path, seconds: left.len() as f64 / job.sample_rate as f64, peak_db: peak, files: 1 })
}

/// Writes the job's file; returns its peak in dBFS.
fn write(job: &Job, left: &[f32], right: &[f32]) -> Result<f32, String> {
    let peak = left.iter().chain(right).fold(0.0f32, |m, v| m.max(v.abs()));

    match job.format {
        Format::Mp3(kbps) => write_mp3(&job.path, left, right, job.sample_rate, kbps)?,
        format => write_wav(&job.path, left, right, job.sample_rate, format)?,
    }

    Ok(20.0 * peak.max(1e-9).log10())
}

/// Stems: the mix is played first to find how long the whole thing lasts (with its tails), then
/// each stem is played to exactly that length and written, so they all line up from 0:00.
pub fn export_stems(mut mix: Job, stems: Vec<Job>, folder: PathBuf, progress: Arc<Progress>) -> Result<Report, String> {
    progress.stages.store(stems.len() as u64 + 1, Ordering::Relaxed);
    let (left, _) = render(&mut mix, &progress)?;
    let length = left.len() as u64;
    drop(left);
    let mut peak = f32::NEG_INFINITY;
    let count = stems.len();

    for (k, mut stem) in stems.into_iter().enumerate() {
        progress.stage.store(k as u64 + 1, Ordering::Relaxed);
        stem.exact_frames = Some(length);
        let (left, right) = render(&mut stem, &progress)?;
        peak = peak.max(write(&stem, &left, &right)?);
    }

    progress.stage.store(count as u64 + 1, Ordering::Relaxed);
    Ok(Report { path: folder, seconds: length as f64 / mix.sample_rate as f64, peak_db: peak, files: count })
}

fn write_wav(path: &std::path::Path, left: &[f32], right: &[f32], sample_rate: u32, format: Format) -> Result<(), String> {
    let (bits, float) = match format {
        Format::Wav16 => (16, false),
        Format::Wav24 => (24, false),
        _ => (32, true),
    };
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: bits,
        sample_format: if float { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;

    if float {
        for (l, r) in left.iter().zip(right) {
            writer.write_sample(*l).map_err(|e| e.to_string())?;
            writer.write_sample(*r).map_err(|e| e.to_string())?;
        }
    } else {
        // Triangular dither of one step, so quiet endings fade smoothly instead of crackling.
        let full = ((1i64 << (bits - 1)) - 1) as f32;
        let mut state = 0x2545_f491u32;
        let mut noise = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32
        };

        for (l, r) in left.iter().zip(right) {
            for v in [*l, *r] {
                let dither = noise() - noise();
                let sample = (v.clamp(-1.0, 1.0) * full + dither).round().clamp(-full - 1.0, full) as i32;
                writer.write_sample(sample).map_err(|e| e.to_string())?;
            }
        }
    }

    writer.finalize().map_err(|e| e.to_string())
}

fn write_mp3(path: &std::path::Path, left: &[f32], right: &[f32], sample_rate: u32, kbps: u32) -> Result<(), String> {
    use mp3lame_encoder::{Bitrate, Builder, DualPcm, FlushNoGap, Quality};

    let bitrate = match kbps {
        320 => Bitrate::Kbps320,
        256 => Bitrate::Kbps256,
        224 => Bitrate::Kbps224,
        _ => Bitrate::Kbps192,
    };
    let mut builder = Builder::new().ok_or("the MP3 encoder didn't start")?;
    builder.set_num_channels(2).map_err(|e| format!("{e:?}"))?;
    builder.set_sample_rate(sample_rate).map_err(|e| format!("{e:?}"))?;
    builder.set_brate(bitrate).map_err(|e| format!("{e:?}"))?;
    builder.set_quality(Quality::Best).map_err(|e| format!("{e:?}"))?;
    let mut encoder = builder.build().map_err(|e| format!("{e:?}"))?;

    // The encoder expects -1..1: anything louder is clipped here rather than wrapping.
    let clamp = |v: &[f32]| v.iter().map(|s| s.clamp(-1.0, 1.0)).collect::<Vec<f32>>();
    let (left, right) = (clamp(left), clamp(right));
    let mut out = Vec::with_capacity(left.len() / 4);
    const CHUNK: usize = 1152 * 8;

    for (l, r) in left.chunks(CHUNK).zip(right.chunks(CHUNK)) {
        out.reserve(mp3lame_encoder::max_required_buffer_size(l.len()));
        let written = encoder.encode(DualPcm { left: l, right: r }, out.spare_capacity_mut()).map_err(|e| format!("{e:?}"))?;
        // SAFETY: the encoder initialised `written` bytes of the spare capacity.
        unsafe { out.set_len(out.len() + written) };
    }

    encoder.flush_to_vec::<FlushNoGap>(&mut out).map_err(|e| format!("{e:?}"))?;
    std::fs::write(path, out).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gill_engine::song::TICKS_PER_STEP;
    use gill_engine::{Clip, ClipSource, Pattern, SampleData, Song};

    /// One bar at 120 BPM (2 s), a hit on the first step, the sample ringing for 3 s.
    fn job(format: Format, path: PathBuf) -> Job {
        let rate = 48_000;
        let sample = Arc::new(SampleData::from_channels("ring", vec![0.5; 3 * rate], vec![0.25; 3 * rate]));
        let mut pattern = Pattern::new(16);
        pattern.steps = vec![[false; gill_engine::engine::MAX_STEPS]];
        pattern.steps[0][0] = true;
        let clip = Clip { track: 0, start: 0, length: 16 * TICKS_PER_STEP, offset: 0, source: ClipSource::Pattern(0) };
        let song = Song { patterns: vec![pattern], clips: vec![clip], ..Song::default() };
        Job {
            commands: vec![
                Command::SetSample { channel: 0, sample: Some(sample) },
                Command::SetChannelGain { channel: 0, gain: 1.0 },
                Command::SetSong(Arc::new(song)),
            ],
            mode: PlayMode::Song,
            start_step: 0,
            range: None,
            exact_frames: None,
            tempo: 120.0,
            sample_rate: rate as u32,
            length_frames: 2 * rate as u64,
            format,
            path,
        }
    }

    #[test]
    fn delay_compensation_doesnt_move_the_song_in_the_file() {
        let mut job = job(Format::Wav32Float, PathBuf::new());
        let mut latency = [0usize; gill_engine::MIXER_TRACKS];
        latency[1] = 3000;
        let plan = gill_engine::Compensation::plan(&latency, &gill_engine::Routing::default());
        job.commands.push(Command::SetCompensation(Box::new(plan)));
        let (left, _) = render(&mut job, &Progress::default()).unwrap();
        assert!((left[0] - 0.5).abs() < 1e-6, "the hit is still on the first frame");
        let seconds = left.len() as f64 / 48_000.0;
        assert!((3.0..3.5).contains(&seconds), "{seconds} s");
    }

    #[test]
    fn renders_the_song_once_with_its_tail() {
        let mut job = job(Format::Wav32Float, PathBuf::new());
        let (left, right) = render(&mut job, &Progress::default()).unwrap();
        let seconds = left.len() as f64 / 48_000.0;
        assert!((3.0..3.5).contains(&seconds), "the 3 s sample rang out past the 2 s bar, then stopped: {seconds} s");
        assert!((left[1000] - 0.5).abs() < 1e-6 && (right[1000] - 0.25).abs() < 1e-6);
        assert!(left[(2.5 * 48_000.0) as usize] > 0.4, "the tail is there");
        assert!(left[left.len() - 1].abs() < 1e-6, "it ends in silence, not cut off");
    }

    #[test]
    fn writes_wav_and_mp3_files() {
        let dir = std::env::temp_dir().join(format!("gill-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let wav = dir.join("song.wav");
        let report = export(job(Format::Wav24, wav.clone()), Arc::new(Progress::default())).unwrap();
        let reader = hound::WavReader::open(&wav).unwrap();
        assert_eq!((reader.spec().channels, reader.spec().bits_per_sample, reader.spec().sample_rate), (2, 24, 48_000));
        assert!((reader.duration() as f64 / 48_000.0 - report.seconds).abs() < 1e-3);
        assert!((report.peak_db - (-6.02)).abs() < 0.1, "peak {}", report.peak_db);

        let mp3 = dir.join("song.mp3");
        export(job(Format::Mp3(320), mp3.clone()), Arc::new(Progress::default())).unwrap();
        let bytes = std::fs::read(&mp3).unwrap();
        // About 3.25 s at 320 kbps is about 130 kB; and the file starts with an MPEG frame header.
        assert!((100_000..170_000).contains(&bytes.len()), "{} bytes", bytes.len());
        assert!(bytes.windows(2).any(|w| w[0] == 0xff && w[1] & 0xe0 == 0xe0));

        // And the MP3 decodes back to about the same length.
        let decoded = gill_engine::load_sample(&mp3, 48_000).unwrap();
        assert!((decoded.frames() as f64 / 48_000.0 - report.seconds).abs() < 0.1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn stems_all_last_as_long_as_the_mix() {
        let dir = std::env::temp_dir().join(format!("gill-stems-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mix = job(Format::Wav16, PathBuf::new());
        // A stem with nothing in it (as if its track were empty) still lasts as long as the mix.
        let mut silent = job(Format::Wav16, dir.join("01 Empty.wav"));
        silent.commands.truncate(1);
        let full = job(Format::Wav16, dir.join("02 Drums.wav"));
        let report = export_stems(mix, vec![silent, full], dir.clone(), Arc::new(Progress::default())).unwrap();
        assert_eq!(report.files, 2);

        let lengths: Vec<u32> =
            ["01 Empty.wav", "02 Drums.wav"].iter().map(|f| hound::WavReader::open(dir.join(f)).unwrap().duration()).collect();
        assert_eq!(lengths[0], lengths[1]);
        assert!((lengths[0] as f64 / 48_000.0 - report.seconds).abs() < 1e-6);
        std::fs::remove_dir_all(dir).ok();
    }

    /// MP3 only goes up to 48 kHz: from an output running faster (88.2, 96 kHz...) the encoder
    /// converts it down itself, and the export still works.
    #[test]
    fn mp3_export_works_from_a_96k_output() {
        let dir = std::env::temp_dir().join(format!("gill-export-96k-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mp3 = dir.join("song.mp3");
        let mut job = job(Format::Mp3(320), mp3.clone());
        job.sample_rate = 96_000;
        job.length_frames = 4 * 48_000;
        let report = export(job, Arc::new(Progress::default())).unwrap();
        let decoded = gill_engine::load_sample(&mp3, 48_000).unwrap();
        assert!((decoded.frames() as f64 / 48_000.0 - report.seconds).abs() < 0.1, "{} s", decoded.frames() as f64 / 48_000.0);
        std::fs::remove_dir_all(dir).ok();
    }
}
