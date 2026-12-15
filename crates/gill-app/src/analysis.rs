//! Working out a song's key: how much of each of the twelve notes it holds (its chroma), matched
//! against the major and minor key profiles of Krumhansl and Kessler. An estimate, as any is.

use realfft::RealFftPlanner;

pub const NOTE_NAMES: [&str; 12] = ["C", "C\u{266f}", "D", "E\u{266d}", "E", "F", "F\u{266f}", "G", "A\u{266d}", "A", "B\u{266d}", "B"];

/// How strongly each note belongs to a key, from C (Krumhansl and Kessler's probe-tone ratings).
const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// 0 is C, 1 C♯... 11 B.
    pub tonic: usize,
    pub minor: bool,
    /// How much better it matches than the next best key (0 to 1): low means unsure.
    pub confidence: f64,
}

impl Key {
    pub fn name(&self) -> String {
        format!("{} {}", NOTE_NAMES[self.tonic], if self.minor { "minor" } else { "major" })
    }
}

/// How much of each note is in `mono` (summed over the song, from about 60 Hz to 2 kHz).
pub fn chroma(mono: &[f32], sample_rate: f64) -> [f64; 12] {
    const SIZE: usize = 8192;
    const HOP: usize = 4096;
    let mut chroma = [0.0f64; 12];

    if mono.len() < SIZE {
        return chroma;
    }

    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(SIZE);
    let window: Vec<f32> = (0..SIZE).map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / SIZE as f64).cos()) as f32).collect();
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();

    // Which note each FFT bin falls on (or none, out of the range that carries harmony).
    let notes: Vec<Option<usize>> = (0..spectrum.len())
        .map(|bin| {
            let freq = bin as f64 * sample_rate / SIZE as f64;
            (60.0..2000.0).contains(&freq).then(|| ((12.0 * (freq / 440.0).log2()).round() as i64 + 69).rem_euclid(12) as usize)
        })
        .collect();

    let mut start = 0;

    while start + SIZE <= mono.len() {
        for ((x, s), w) in input.iter_mut().zip(&mono[start..start + SIZE]).zip(&window) {
            *x = s * w;
        }

        if fft.process(&mut input, &mut spectrum).is_ok() {
            for (bin, value) in spectrum.iter().enumerate() {
                if let Some(note) = notes[bin] {
                    chroma[note] += value.norm() as f64;
                }
            }
        }

        start += HOP;
    }

    chroma
}

fn correlation(a: &[f64; 12], b: &[f64; 12]) -> f64 {
    let (ma, mb) = (a.iter().sum::<f64>() / 12.0, b.iter().sum::<f64>() / 12.0);
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);

    for i in 0..12 {
        ab += (a[i] - ma) * (b[i] - mb);
        aa += (a[i] - ma).powi(2);
        bb += (b[i] - mb).powi(2);
    }

    if aa <= 0.0 || bb <= 0.0 { 0.0 } else { ab / (aa * bb).sqrt() }
}

/// The key `chroma` fits best, or `None` when there's too little to tell (silence).
pub fn key_of(chroma: &[f64; 12]) -> Option<Key> {
    if chroma.iter().sum::<f64>() <= 1e-9 {
        return None;
    }

    let mut scores: Vec<(f64, usize, bool)> = Vec::with_capacity(24);

    for tonic in 0..12 {
        for (profile, minor) in [(&MAJOR, false), (&MINOR, true)] {
            let rotated: [f64; 12] = std::array::from_fn(|i| profile[(i + 12 - tonic) % 12]);
            scores.push((correlation(chroma, &rotated), tonic, minor));
        }
    }

    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best, tonic, minor) = scores[0];
    let confidence = ((best - scores[1].0) * 5.0).clamp(0.0, 1.0);
    Some(Key { tonic, minor, confidence })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few seconds of chords, one after another (MIDI note numbers).
    fn chords(chords: &[&[i32]]) -> Vec<f32> {
        let rate = 48_000.0;
        let per = 48_000usize;
        let mut out = vec![0.0f32; per * chords.len()];

        for (k, notes) in chords.iter().enumerate() {
            for &n in notes.iter() {
                let freq = 440.0 * 2f64.powf((n - 69) as f64 / 12.0);

                for i in 0..per {
                    out[k * per + i] += 0.2 * (std::f64::consts::TAU * freq * i as f64 / rate).sin() as f32;
                }
            }
        }

        out
    }

    #[test]
    fn finds_major_and_minor_keys() {
        // I - IV - V - I in C major.
        let c_major = chords(&[&[60, 64, 67], &[65, 69, 72], &[67, 71, 74], &[60, 64, 67]]);
        assert_eq!(key_of(&chroma(&c_major, 48_000.0)).map(|k| k.name()), Some("C major".into()));

        // i - iv - V - i in A minor (with the raised seventh, G♯).
        let a_minor = chords(&[&[57, 60, 64], &[62, 65, 69], &[64, 68, 71], &[57, 60, 64]]);
        assert_eq!(key_of(&chroma(&a_minor, 48_000.0)).map(|k| k.name()), Some("A minor".into()));

        assert_eq!(key_of(&chroma(&vec![0.0; 48_000], 48_000.0)), None, "silence has no key");
    }
}
