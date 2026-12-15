//! Offline changes of speed, pitch and length, for audio clips (not real time: these run once, on a
//! background thread, when a clip's settings change).
//!
//! - [`resample`] plays the audio faster or slower: pitch and length change together (a record
//!   sped up), like FL Studio's "Resample" mode.
//! - [`time_stretch`] changes the length and keeps the pitch, by WSOLA: overlapping windowed pieces
//!   of the input, each nudged to where it lines up best with what came before, so the waveform
//!   stays continuous.
//! - [`pitch_shift`] changes the pitch and keeps the length: a stretch, then a resample back.

use std::f64::consts::PI;

/// Window length and output step of the stretch, in frames (at 44.1 or 48 kHz, about 43 ms and 21 ms).
const WINDOW: usize = 2048;
const HOP: usize = WINDOW / 2;
/// How far a piece may move to line up with the last one.
const TOLERANCE: usize = 512;
/// The line-up is judged on every this many samples (plenty for it, and much quicker).
const DECIMATE: usize = 4;

/// The audio at `ratio` times the speed (2.0: an octave up, half as long), by cubic interpolation.
pub fn resample(input: &[f32], ratio: f64) -> Vec<f32> {
    if input.is_empty() || ratio <= 0.0 {
        return Vec::new();
    }

    let length = ((input.len() as f64) / ratio).floor().max(1.0) as usize;
    let at = |i: isize| input[i.clamp(0, input.len() as isize - 1) as usize];

    (0..length)
        .map(|n| {
            let position = n as f64 * ratio;
            let i = position.floor() as isize;
            let t = (position - i as f64) as f32;
            let (y0, y1, y2, y3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
            // Catmull-Rom.
            let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
            let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c = -0.5 * y0 + 0.5 * y2;
            ((a * t + b) * t + c) * t + y1
        })
        .collect()
}

/// The audio `factor` times as long (2.0: twice as long), at the same pitch. Both sides move
/// together, so the stereo image holds.
pub fn time_stretch(left: &[f32], right: &[f32], factor: f64) -> (Vec<f32>, Vec<f32>) {
    let frames = left.len().min(right.len());

    if frames == 0 || factor <= 0.0 {
        return (Vec::new(), Vec::new());
    }

    if (factor - 1.0).abs() < 1e-6 {
        return (left[..frames].to_vec(), right[..frames].to_vec());
    }

    // Too short to stretch in pieces: resample instead (it's under a window long).
    if frames < WINDOW * 2 {
        return (resample(&left[..frames], 1.0 / factor), resample(&right[..frames], 1.0 / factor));
    }

    let window: Vec<f32> = (0..WINDOW).map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / WINDOW as f64).cos()) as f32).collect();
    // The mono mix, thinned out, for judging where pieces line up.
    let guide: Vec<f32> = (0..frames / DECIMATE).map(|i| left[i * DECIMATE] + right[i * DECIMATE]).collect();
    let length = (frames as f64 * factor).round() as usize;
    let (mut out_left, mut out_right) = (vec![0.0f32; length + WINDOW], vec![0.0f32; length + WINDOW]);
    let analysis_hop = HOP as f64 / factor;
    let last_start = frames - WINDOW;
    let mut previous = 0usize;

    for k in 0.. {
        let out_at = k * HOP;

        if out_at >= length {
            break;
        }

        let nominal = ((k as f64 * analysis_hop).round() as usize).min(last_start);
        let start = if k == 0 {
            0
        } else {
            // What would naturally follow the last piece, and the nearby start most like it.
            let natural = (previous + HOP).min(last_start);
            let low = nominal.saturating_sub(TOLERANCE);
            let high = (nominal + TOLERANCE).min(last_start);
            best_match(&guide, natural, low, high)
        };

        for i in 0..WINDOW {
            out_left[out_at + i] += left[start + i] * window[i];
            out_right[out_at + i] += right[start + i] * window[i];
        }

        previous = start;
    }

    out_left.truncate(length);
    out_right.truncate(length);
    (out_left, out_right)
}

/// The start in `low..=high` whose next stretch is most like the one at `natural`, by correlation
/// over the thinned-out guide.
fn best_match(guide: &[f32], natural: usize, low: usize, high: usize) -> usize {
    let span = HOP / DECIMATE;
    let reference = &guide[(natural / DECIMATE).min(guide.len().saturating_sub(span))..][..span.min(guide.len())];
    let mut best = (f32::NEG_INFINITY, natural.clamp(low, high));
    let mut candidate = low;

    while candidate <= high {
        let from = (candidate / DECIMATE).min(guide.len().saturating_sub(span));
        let score: f32 = reference.iter().zip(&guide[from..from + reference.len()]).map(|(a, b)| a * b).sum();

        if score > best.0 {
            best = (score, candidate);
        }

        candidate += DECIMATE;
    }

    best.1
}

/// The audio `semitones` higher (or lower), the same length.
pub fn pitch_shift(left: &[f32], right: &[f32], semitones: f64) -> (Vec<f32>, Vec<f32>) {
    let ratio = 2f64.powf(semitones / 12.0);
    let (l, r) = time_stretch(left, right, ratio);
    (resample(&l, ratio), resample(&r, ratio))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    /// The strongest frequency in a signal, searched in 1 Hz steps around `near`.
    fn pitch(signal: &[f32], near: f64) -> f64 {
        let middle = &signal[signal.len() / 4..signal.len() * 3 / 4];
        (0..200)
            .map(|k| near * 0.7 + k as f64 * near * 0.006)
            .max_by(|a, b| amplitude_at(middle, *a, SR).total_cmp(&amplitude_at(middle, *b, SR)))
            .unwrap()
    }

    #[test]
    fn resampling_changes_pitch_and_length_together() {
        let tone = sine(440.0, 0.5, SR, 48_000);
        let up = resample(&tone, 2.0);
        assert_eq!(up.len(), 24_000);
        assert!((pitch(&up, 880.0) - 880.0).abs() < 8.0);
    }

    #[test]
    fn stretching_keeps_the_pitch() {
        let tone = sine(440.0, 0.5, SR, 48_000);
        let (long, _) = time_stretch(&tone, &tone, 1.5);
        assert_eq!(long.len(), 72_000);
        assert!((pitch(&long, 440.0) - 440.0).abs() < 6.0, "{}", pitch(&long, 440.0));
        // And the level holds (the windows add up evenly).
        assert!((rms(&long[10_000..60_000]) - rms(&tone)).abs() < 0.05);
    }

    #[test]
    fn pitch_shifting_keeps_the_length() {
        let tone = sine(440.0, 0.5, SR, 48_000);
        let (up, _) = pitch_shift(&tone, &tone, 12.0);
        assert!((up.len() as i64 - 48_000).abs() < 4, "{}", up.len());
        assert!((pitch(&up, 880.0) - 880.0).abs() < 10.0, "{}", pitch(&up, 880.0));
        let (down, _) = pitch_shift(&tone, &tone, -12.0);
        assert!((pitch(&down, 220.0) - 220.0).abs() < 5.0, "{}", pitch(&down, 220.0));
    }
}
