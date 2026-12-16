//! Keys, scales and choosing the note a voice is tuned to.

/// The scales, in the order of the Scale parameter.
pub const SCALE_NAMES: [&str; 13] = [
    "Chromatic",
    "Major",
    "Minor",
    "Harmonic Minor",
    "Melodic Minor",
    "Major Pentatonic",
    "Minor Pentatonic",
    "Blues",
    "Dorian",
    "Phrygian",
    "Lydian",
    "Mixolydian",
    "Locrian",
];

pub const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

const fn mask(degrees: &[u16]) -> u16 {
    let mut m = 0;
    let mut i = 0;

    while i < degrees.len() {
        m |= 1 << degrees[i];
        i += 1;
    }

    m
}

/// Intervals above the root of each scale (bit n: n semitones above the root is in the scale).
const SCALE_INTERVALS: [u16; 13] = [
    0x0fff,
    mask(&[0, 2, 4, 5, 7, 9, 11]),
    mask(&[0, 2, 3, 5, 7, 8, 10]),
    mask(&[0, 2, 3, 5, 7, 8, 11]),
    mask(&[0, 2, 3, 5, 7, 9, 11]),
    mask(&[0, 2, 4, 7, 9]),
    mask(&[0, 3, 5, 7, 10]),
    mask(&[0, 3, 5, 6, 7, 10]),
    mask(&[0, 2, 3, 5, 7, 9, 10]),
    mask(&[0, 1, 3, 5, 7, 8, 10]),
    mask(&[0, 2, 4, 6, 7, 9, 11]),
    mask(&[0, 2, 4, 5, 7, 9, 10]),
    mask(&[0, 1, 3, 5, 6, 8, 10]),
];

pub fn pitch_class(note: i32) -> i32 {
    note.rem_euclid(12)
}

pub fn mask_contains(mask: u16, note: i32) -> bool {
    (mask >> pitch_class(note)) & 1 != 0
}

/// 12-bit pitch-class mask (bit 0 = C) of the notes `key` and `scale` allow.
pub fn pitch_class_mask(key: i32, scale: usize) -> u16 {
    let intervals = SCALE_INTERVALS[scale.min(SCALE_INTERVALS.len() - 1)];
    (0..12).filter(|d| (intervals >> d) & 1 != 0).fold(0, |m, d| m | 1 << pitch_class(key + d))
}

/// The allowed note nearest a fractional pitch (MIDI note), or -1 if none is allowed.
pub fn nearest_allowed_note(note: f32, mask: u16) -> i32 {
    if mask & 0x0fff == 0 {
        return -1;
    }

    let base = note.round() as i32;
    let mut best = -1;
    let mut best_distance = 1.0e9f32;

    for candidate in base - 6..=base + 6 {
        if !mask_contains(mask, candidate) {
            continue;
        }

        let distance = (note - candidate as f32).abs();

        if distance < best_distance {
            best_distance = distance;
            best = candidate;
        }
    }

    best
}

/// The note to tune to. The current target holds until another allowed note is nearer by more
/// than `hysteresis` semitones, so a voice hovering between two notes doesn't flicker.
pub fn choose_target_note(note: f32, mask: u16, current: i32, hysteresis: f32) -> i32 {
    let nearest = nearest_allowed_note(note, mask);

    if nearest < 0 || current < 0 || nearest == current || !mask_contains(mask, current) {
        return nearest;
    }

    if (note - current as f32).abs() <= (note - nearest as f32).abs() + hysteresis { current } else { nearest }
}

/// "C#3" for MIDI note 49 (middle C is C4).
pub fn note_name(note: i32) -> String {
    format!("{}{}", NOTE_NAMES[pitch_class(note) as usize], note.div_euclid(12) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_and_targets() {
        let c_major = pitch_class_mask(0, 1);
        assert_eq!(c_major, mask(&[0, 2, 4, 5, 7, 9, 11]));
        assert_eq!(pitch_class_mask(9, 2), c_major, "A minor has C major's notes");
        assert_eq!(nearest_allowed_note(61.4, c_major), 62, "C#4.4 goes up to D");
        assert_eq!(nearest_allowed_note(60.4, c_major), 60);
        assert_eq!(choose_target_note(61.05, c_major, 60, 0.12), 60, "hysteresis holds C past the midpoint");
        assert_eq!(choose_target_note(61.2, c_major, 60, 0.12), 62);
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(57), "A3");
    }
}
