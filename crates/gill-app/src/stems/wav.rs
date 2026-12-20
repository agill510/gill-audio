//! Reading the WAV files FL Studio exports stems as, without help: the chunks are walked to find
//! `fmt ` and `data` (FL Studio puts a `JUNK` chunk first, so a fixed 44-byte header is wrong),
//! and the samples stay floating point, never clamped (stems often peak above 0 dBFS).
//!
//! [`read_header`] reads the format and length only (scanning thousands of files reads no audio);
//! [`decode`] reads the audio.

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// The longest stem read, so a damaged length can't ask for all the memory there is.
pub const MAX_SECONDS: u64 = 40 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// Signed integers (8-bit WAV is unsigned and isn't accepted).
    Pcm(u16),
    Float(u16),
}

/// What a WAV file holds, from its header.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub encoding: Encoding,
    pub channels: u16,
    pub sample_rate: u32,
    /// Frames (one sample per channel) in the data.
    pub frames: u64,
    /// Where the samples start in the file.
    pub data_offset: u64,
    /// The data chunk claimed more than the file holds: only what's there is read.
    pub truncated: bool,
}

impl Header {
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / self.sample_rate.max(1) as f64
    }

    fn bytes_per_sample(&self) -> usize {
        match self.encoding {
            Encoding::Pcm(bits) | Encoding::Float(bits) => bits as usize / 8,
        }
    }
}

#[derive(Debug)]
pub enum WavError {
    Io(std::io::Error),
    /// Not a WAV file, or one whose header is damaged.
    Damaged(String),
    /// A WAV this can't play (the reason says what it is).
    Unsupported(String),
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WavError::Io(e) => write!(f, "can't read it: {e}"),
            WavError::Damaged(why) => write!(f, "damaged WAV: {why}"),
            WavError::Unsupported(why) => write!(f, "unsupported WAV: {why}"),
        }
    }
}

impl From<std::io::Error> for WavError {
    fn from(e: std::io::Error) -> Self {
        WavError::Io(e)
    }
}

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// Reads the format and length of a WAV file, and nothing of its audio.
pub fn read_header(path: &Path) -> Result<Header, WavError> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    header_from(&mut file, size)
}

fn header_from(reader: &mut (impl Read + Seek), size: u64) -> Result<Header, WavError> {
    let mut riff = [0u8; 12];
    reader.read_exact(&mut riff).map_err(|_| WavError::Damaged("too short to be a WAV file".into()))?;

    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        let what = if &riff[0..4] == b"RF64" {
            WavError::Unsupported("RF64 (over 4 GB)".into())
        } else {
            WavError::Damaged("not a WAV file".into())
        };
        return Err(what);
    }

    let mut format: Option<(Encoding, u16, u32, u16)> = None;
    let mut position = 12u64;

    // Chunk by chunk: an id, a length, the body, and a pad byte when the length is odd.
    loop {
        let mut head = [0u8; 8];

        if position + 8 > size || reader.read_exact(&mut head).is_err() {
            return Err(WavError::Damaged(if format.is_none() { "no format chunk" } else { "no audio data chunk" }.into()));
        }

        let id = [head[0], head[1], head[2], head[3]];
        let length = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;
        let body = position + 8;

        match &id {
            b"fmt " => {
                if length < 16 {
                    return Err(WavError::Damaged("format chunk too short".into()));
                }

                let mut fmt = vec![0u8; length.min(64) as usize];
                reader.read_exact(&mut fmt).map_err(|_| WavError::Damaged("format chunk cut short".into()))?;
                format = Some(parse_format(&fmt)?);
            }
            b"data" => {
                let Some((encoding, channels, sample_rate, block_align)) = format else {
                    return Err(WavError::Damaged("audio data before the format chunk".into()));
                };

                let available = size.saturating_sub(body);
                let truncated = length > available;
                let frames = length.min(available) / block_align as u64;

                if frames > MAX_SECONDS * sample_rate as u64 {
                    return Err(WavError::Unsupported(format!("longer than {} minutes", MAX_SECONDS / 60)));
                }

                return Ok(Header { encoding, channels, sample_rate, frames, data_offset: body, truncated });
            }
            _ => {}
        }

        position = body + length + (length & 1);
        reader.seek(SeekFrom::Start(position))?;
    }
}

/// Format tag, channels, rate, block size and bits, from the `fmt ` chunk's body.
fn parse_format(fmt: &[u8]) -> Result<(Encoding, u16, u32, u16), WavError> {
    let u16_at = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
    let mut tag = u16_at(0);
    let channels = u16_at(2);
    let sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
    let block_align = u16_at(12);
    let bits = u16_at(14);

    // WAVE_FORMAT_EXTENSIBLE: the real format is the first two bytes of the sub-format GUID.
    if tag == WAVE_FORMAT_EXTENSIBLE {
        if fmt.len() < 40 {
            return Err(WavError::Damaged("extensible format chunk too short".into()));
        }

        tag = u16_at(24);
    }

    let encoding = match (tag, bits) {
        (WAVE_FORMAT_PCM, 16 | 24 | 32) => Encoding::Pcm(bits),
        (WAVE_FORMAT_PCM, _) => return Err(WavError::Unsupported(format!("{bits}-bit PCM"))),
        (WAVE_FORMAT_IEEE_FLOAT, 32 | 64) => Encoding::Float(bits),
        (WAVE_FORMAT_IEEE_FLOAT, _) => return Err(WavError::Unsupported(format!("{bits}-bit float"))),
        (other, _) => return Err(WavError::Unsupported(format!("format tag {other} (compressed audio)"))),
    };

    if !(1..=2).contains(&channels) {
        return Err(WavError::Unsupported(format!("{channels} channels (only mono and stereo)")));
    }

    if !(1_000..=768_000).contains(&sample_rate) {
        return Err(WavError::Damaged(format!("sample rate of {sample_rate} Hz")));
    }

    if block_align as usize != channels as usize * bits as usize / 8 {
        return Err(WavError::Damaged("block size doesn't match the format".into()));
    }

    Ok((encoding, channels, sample_rate, block_align))
}

/// Left and right.
pub type Stereo = (Vec<f32>, Vec<f32>);

/// The audio, left and right (mono goes to both), at the file's own rate. `keep_going` is asked
/// every so often; false stops early with `None` (a cancelled import).
pub fn decode(path: &Path, header: &Header, keep_going: &dyn Fn() -> bool) -> Result<Option<Stereo>, WavError> {
    let mut reader = BufReader::with_capacity(1 << 20, File::open(path)?);
    reader.seek(SeekFrom::Start(header.data_offset))?;
    let frames = header.frames as usize;
    let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    let width = header.bytes_per_sample();
    let channels = header.channels as usize;
    const BLOCK: usize = 32_768;
    let mut bytes = vec![0u8; BLOCK * width * channels];
    let mut done = 0;

    while done < frames {
        if !keep_going() {
            return Ok(None);
        }

        let n = (frames - done).min(BLOCK);
        let block = &mut bytes[..n * width * channels];
        reader.read_exact(block).map_err(|e| WavError::Damaged(format!("audio cut short ({e})")))?;

        for frame in block.chunks_exact(width * channels) {
            let l = sample(&frame[..width], header.encoding);
            let r = if channels == 2 { sample(&frame[width..], header.encoding) } else { l };
            left.push(l);
            right.push(r);
        }

        done += n;
    }

    Ok(Some((left, right)))
}

fn sample(b: &[u8], encoding: Encoding) -> f32 {
    match encoding {
        Encoding::Float(32) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        Encoding::Float(_) => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32,
        Encoding::Pcm(16) => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
        Encoding::Pcm(24) => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
        Encoding::Pcm(_) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
    }
}

/// The loudest sample, in dBFS (very quiet as -200).
pub fn peak_db(left: &[f32], right: &[f32]) -> f32 {
    let peak = left.iter().chain(right).fold(0.0f32, |m, v| if v.is_finite() { m.max(v.abs()) } else { m });
    20.0 * peak.max(1e-10).log10()
}

/// WAV files for tests, written byte by byte the way FL Studio lays them out.
#[cfg(test)]
pub mod testing {
    /// A WAV file: `JUNK`, `fmt `, `data`, `smpl` (with a loop), `LIST`, like FL Studio's.
    /// `bits` 32 with `float` is FL Studio's own format; `extensible` wraps the format in a GUID.
    pub fn wav(channels: &[Vec<f32>], rate: u32, bits: u16, float: bool, extensible: bool) -> Vec<u8> {
        let frames = channels[0].len();
        let n = channels.len() as u16;
        let mut data = Vec::new();

        for i in 0..frames {
            for c in channels {
                let v = c[i];
                match (float, bits) {
                    (true, 32) => data.extend_from_slice(&v.to_le_bytes()),
                    (true, _) => data.extend_from_slice(&(v as f64).to_le_bytes()),
                    (false, 16) => data.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes()),
                    (false, 24) => data.extend_from_slice(&((v.clamp(-1.0, 1.0) * 8_388_607.0) as i32).to_le_bytes()[..3]),
                    (false, _) => data.extend_from_slice(&((v.clamp(-1.0, 1.0) as f64 * 2_147_483_647.0) as i32).to_le_bytes()),
                }
            }
        }

        let tag: u16 = if float { 3 } else { 1 };
        let block = n * bits / 8;
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&(if extensible { 0xFFFEu16 } else { tag }).to_le_bytes());
        fmt.extend_from_slice(&n.to_le_bytes());
        fmt.extend_from_slice(&rate.to_le_bytes());
        fmt.extend_from_slice(&(rate * block as u32).to_le_bytes());
        fmt.extend_from_slice(&block.to_le_bytes());
        fmt.extend_from_slice(&bits.to_le_bytes());

        if extensible {
            fmt.extend_from_slice(&22u16.to_le_bytes());
            fmt.extend_from_slice(&bits.to_le_bytes());
            fmt.extend_from_slice(&3u32.to_le_bytes());
            fmt.extend_from_slice(&tag.to_le_bytes());
            fmt.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
        }

        let mut body = b"WAVE".to_vec();
        let mut chunk = |id: &[u8; 4], content: &[u8]| {
            body.extend_from_slice(id);
            body.extend_from_slice(&(content.len() as u32).to_le_bytes());
            body.extend_from_slice(content);

            if content.len() % 2 == 1 {
                body.push(0);
            }
        };
        chunk(b"JUNK", &[0; 28]);
        chunk(b"fmt ", &fmt);
        chunk(b"data", &data);
        // A sampler chunk with one loop over the whole file, as FL Studio writes.
        let mut smpl = vec![0u8; 36];
        smpl[28..32].copy_from_slice(&1u32.to_le_bytes());
        smpl.extend_from_slice(&[0u8; 12]);
        smpl.extend_from_slice(&(frames as u32).to_le_bytes());
        smpl.extend_from_slice(&[0u8; 8]);
        chunk(b"smpl", &smpl);
        chunk(b"LIST", b"INFOISFT\x05\x00\x00\x00FL 2\x00\x00");

        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend_from_slice(&body);
        file
    }

    /// FL Studio's format: stereo 32-bit float.
    pub fn fl_wav(left: &[f32], right: &[f32], rate: u32) -> Vec<u8> {
        wav(&[left.to_vec(), right.to_vec()], rate, 32, true, false)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gill-wav-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// FL Studio's layout: JUNK before fmt, smpl and LIST after the data. Peaks above 0 dBFS stay.
    #[test]
    fn fl_studio_float_stems_load_with_their_peaks() {
        let dir = temp("fl");
        let left = vec![0.0, 3.5, -2.0, 0.25, 0.0];
        let right = vec![0.1, -3.55, 1.0, 0.0, 0.5];
        let path = write(&dir, "Track 01.wav", &fl_wav(&left, &right, 48_000));

        let header = read_header(&path).unwrap();
        assert_eq!(header.encoding, Encoding::Float(32));
        assert_eq!((header.channels, header.sample_rate, header.frames), (2, 48_000, 5));
        assert_eq!(header.data_offset, 12 + 36 + 8 + 16 + 8, "found after the JUNK and fmt chunks");

        let (l, r) = decode(&path, &header, &|| true).unwrap().unwrap();
        assert_eq!((l, r.clone()), (left, right), "exactly the samples, nothing clamped");
        assert!((peak_db(&[], &r) - 20.0 * 3.55f32.log10()).abs() < 1e-4, "about +11 dB");
    }

    #[test]
    fn pcm_mono_and_extensible_files_load_too() {
        let dir = temp("pcm");
        let tone: Vec<f32> = (0..100).map(|i| ((i as f32) * 0.1).sin() * 0.5).collect();

        for (bits, float, extensible, tolerance) in
            [(16, false, false, 1e-4), (24, false, false, 1e-6), (32, false, true, 1e-8), (32, true, true, 0.0), (64, true, false, 0.0)]
        {
            let path = write(
                &dir,
                &format!("{bits}-{float}-{extensible}.wav"),
                &wav(std::slice::from_ref(&tone), 44_100, bits, float, extensible),
            );
            let header = read_header(&path).unwrap();
            assert_eq!((header.channels, header.frames, header.sample_rate), (1, 100, 44_100));
            let (l, r) = decode(&path, &header, &|| true).unwrap().unwrap();
            assert_eq!(l, r, "mono plays on both sides");
            assert!(l.iter().zip(&tone).all(|(a, b)| (a - b).abs() <= tolerance), "{bits} bit float {float}");
        }
    }

    #[test]
    fn what_cant_be_read_says_why() {
        let dir = temp("bad");
        let garbage = write(&dir, "Track 01.wav", b"this is not a wav file at all");
        assert!(matches!(read_header(&garbage), Err(WavError::Damaged(_))));

        let mut eight_bit = wav(&[vec![0.0; 4]], 48_000, 16, false, false);
        // Rewrite the bits as 8 (and the block size to match).
        let at = eight_bit.windows(4).position(|w| w == b"fmt ").unwrap() + 8;
        eight_bit[at + 12..at + 14].copy_from_slice(&1u16.to_le_bytes());
        eight_bit[at + 14..at + 16].copy_from_slice(&8u16.to_le_bytes());
        let path = write(&dir, "eight.wav", &eight_bit);
        let error = read_header(&path).unwrap_err();
        assert!(matches!(error, WavError::Unsupported(_)) && error.to_string().contains("8-bit"), "{error}");

        // Cut off half way through the audio: what's there is read, and it says so.
        let whole = fl_wav(&[0.5; 1000], &[0.5; 1000], 48_000);
        let path = write(&dir, "cut.wav", &whole[..whole.len() / 2]);
        let header = read_header(&path).unwrap();
        assert!(header.truncated && header.frames < 1000 && header.frames > 300);
        let (l, _) = decode(&path, &header, &|| true).unwrap().unwrap();
        assert_eq!(l.len() as u64, header.frames);
    }

    #[test]
    fn decoding_stops_when_cancelled() {
        let dir = temp("cancel");
        let path = write(&dir, "Track 01.wav", &fl_wav(&[0.1; 100], &[0.1; 100], 48_000));
        let header = read_header(&path).unwrap();
        assert!(decode(&path, &header, &|| false).unwrap().is_none());
    }
}
