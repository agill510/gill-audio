//! Audio samples: decoded once, converted to the engine's sample rate, then shared read-only with
//! the audio thread.

use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};

use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// A stereo sample at the engine's sample rate (mono files are copied to both sides).
pub struct SampleData {
    pub name: String,
    pub path: Option<PathBuf>,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl SampleData {
    pub fn from_channels(name: impl Into<String>, left: Vec<f32>, right: Vec<f32>) -> Self {
        assert_eq!(left.len(), right.len(), "both sides of a sample have the same length");
        Self { name: name.into(), path: None, left, right }
    }

    pub fn frames(&self) -> usize {
        self.left.len()
    }
}

impl fmt::Debug for SampleData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SampleData").field("name", &self.name).field("frames", &self.frames()).finish()
    }
}

#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Unsupported(String),
    Empty,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "can't read the file: {e}"),
            LoadError::Unsupported(e) => write!(f, "not an audio file this can read: {e}"),
            LoadError::Empty => write!(f, "the file has no audio in it"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Longest sample accepted, so a whole album dropped by mistake can't fill the memory.
const MAX_SECONDS: usize = 10 * 60;

/// Decodes WAV, AIFF, FLAC, MP3, OGG and the rest of what Symphonia reads, and converts it to
/// `sample_rate`. Slow (decoding and resampling): call it off the audio and UI threads.
pub fn load_sample(path: &Path, sample_rate: u32) -> Result<SampleData, LoadError> {
    let file = File::open(path).map_err(LoadError::Io)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();

    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }

    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| LoadError::Unsupported(e.to_string()))?;

    let track = format.default_track(TrackType::Audio).ok_or(LoadError::Empty)?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| LoadError::Unsupported("no audio codec parameters".into()))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| LoadError::Unsupported(e.to_string()))?;

    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut planes: Vec<Vec<f32>> = Vec::new();
    let mut source_rate = 0u32;

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(DecodeError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(LoadError::Unsupported(e.to_string())),
        };

        if packet.track_id != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged packet: skip it, as players do.
            Err(DecodeError::DecodeError(_)) | Err(DecodeError::IoError(_)) => continue,
            Err(e) => return Err(LoadError::Unsupported(e.to_string())),
        };

        source_rate = decoded.spec().rate();
        planes.clear();
        decoded.copy_to_vecs_planar(&mut planes);

        match planes.as_slice() {
            [] => {}
            [mono] => {
                left.extend_from_slice(mono);
                right.extend_from_slice(mono);
            }
            [l, r, ..] => {
                left.extend_from_slice(l);
                right.extend_from_slice(r);
            }
        }

        if source_rate > 0 && left.len() > MAX_SECONDS * source_rate as usize {
            return Err(LoadError::Unsupported(format!("longer than {} minutes", MAX_SECONDS / 60)));
        }
    }

    if left.is_empty() || source_rate == 0 {
        return Err(LoadError::Empty);
    }

    let (left, right) = if source_rate == sample_rate {
        (left, right)
    } else {
        resample(left, right, source_rate, sample_rate)?
    };

    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Sample".into());
    Ok(SampleData { name, path: Some(path.to_path_buf()), left, right })
}

/// Band-limited conversion between sample rates (FFT based), trimmed to the exact new length.
pub fn resample(left: Vec<f32>, right: Vec<f32>, from: u32, to: u32) -> Result<(Vec<f32>, Vec<f32>), LoadError> {
    let frames = left.len();
    let mut resampler = Fft::<f32>::new(from as usize, to as usize, 1024, 2, FixedSync::Both)
        .map_err(|e| LoadError::Unsupported(format!("can't convert {from} Hz to {to} Hz: {e}")))?;
    let needed = resampler.process_all_needed_output_len(frames);
    let input = [left, right];
    let mut output = [vec![0.0f32; needed], vec![0.0f32; needed]];
    let input_adapter = SequentialSliceOfVecs::new(&input, 2, frames)
        .map_err(|e| LoadError::Unsupported(e.to_string()))?;
    let mut output_adapter = SequentialSliceOfVecs::new_mut(&mut output, 2, needed)
        .map_err(|e| LoadError::Unsupported(e.to_string()))?;
    let (_, produced) = resampler
        .process_all_into_buffer(&input_adapter, &mut output_adapter, frames, None)
        .map_err(|e| LoadError::Unsupported(e.to_string()))?;

    let [mut left, mut right] = output;
    left.truncate(produced);
    right.truncate(produced);
    Ok((left, right))
}
