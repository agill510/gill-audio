//! The arrangement: patterns (steps per channel) and clips on playlist tracks.
//!
//! The UI builds a [`Song`] and sends the whole thing to the engine after each edit (it's small);
//! the engine swaps it in and hands the old one back to be freed on the UI side.

use std::sync::Arc;

use crate::engine::{MAX_STEPS, STEPS_PER_BAR};
use crate::sample::SampleData;

/// Playlist times are in ticks: 24 to a step (a sixteenth note), 96 to a beat. Fine enough to place
/// clips off the grid (snap "None").
pub const TICKS_PER_STEP: u64 = 24;

/// Playlist tracks to start with; more can be added.
pub const DEFAULT_TRACKS: usize = 20;
pub const MAX_TRACKS: usize = 125;

/// One pattern: which steps each channel plays.
#[derive(Clone, Debug)]
pub struct Pattern {
    /// In steps (16 a bar), up to [`MAX_STEPS`].
    pub length: usize,
    /// Per channel, in channel-rack order.
    pub steps: Vec<[bool; MAX_STEPS]>,
}

impl Pattern {
    pub fn new(length: usize) -> Self {
        Self { length: length.clamp(1, MAX_STEPS), steps: Vec::new() }
    }

    pub fn is_on(&self, channel: usize, step: usize) -> bool {
        self.steps.get(channel).is_some_and(|s| step < MAX_STEPS && s[step])
    }
}

#[derive(Clone, Debug)]
pub enum ClipSource {
    /// Index into [`Song::patterns`].
    Pattern(usize),
    Audio(Arc<SampleData>),
    /// A stem with two versions, of which its track plays one (see [`Song::dry_tracks`]): Wet
    /// (every mixer effect on) or Dry (all off). A version not loaded yet plays as silence.
    /// Unlike other audio clips it keeps playing, silently, while its track is muted, so unmuting
    /// or switching brings it in at once, in time.
    Stem {
        wet: Option<Arc<SampleData>>,
        dry: Option<Arc<SampleData>>,
    },
}

/// Something placed on the playlist. Times are in ticks ([`TICKS_PER_STEP`] to a sixteenth note).
#[derive(Clone, Debug)]
pub struct Clip {
    pub track: usize,
    pub start: u64,
    pub length: u64,
    /// Ticks skipped at the clip's start (its left edge trimmed).
    pub offset: u64,
    pub source: ClipSource,
}

impl Clip {
    pub fn end(&self) -> u64 {
        self.start + self.length
    }

    /// Whether any of the clip falls within step `step`.
    pub fn overlaps_step(&self, step: u64) -> bool {
        self.start < (step + 1) * TICKS_PER_STEP && self.end() > step * TICKS_PER_STEP
    }
}

#[derive(Clone, Debug, Default)]
pub struct Song {
    pub patterns: Vec<Pattern>,
    pub clips: Vec<Clip>,
    pub muted_tracks: Vec<bool>,
    /// The mixer track each playlist track's audio clips play through (missing: the master).
    pub track_routes: Vec<usize>,
    /// Which version each track's stems play: Dry (true) or Wet (missing: Wet).
    pub dry_tracks: Vec<bool>,
}

impl Song {
    pub fn is_track_muted(&self, track: usize) -> bool {
        self.muted_tracks.get(track).copied().unwrap_or(false)
    }

    pub fn is_track_dry(&self, track: usize) -> bool {
        self.dry_tracks.get(track).copied().unwrap_or(false)
    }

    pub fn track_route(&self, track: usize) -> usize {
        self.track_routes.get(track).copied().unwrap_or(crate::mixer::MASTER)
    }

    /// Where song playback loops, in steps: the end of the last clip, rounded up to a whole bar (at
    /// least one bar).
    pub fn end(&self) -> u64 {
        let last = self.clips.iter().map(Clip::end).max().unwrap_or(0).div_ceil(TICKS_PER_STEP);
        last.div_ceil(STEPS_PER_BAR as u64).max(1) * STEPS_PER_BAR as u64
    }

    pub fn pattern_length(&self, index: usize) -> usize {
        self.patterns.get(index).map_or(STEPS_PER_BAR, |p| p.length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn song_end_rounds_up_to_a_bar() {
        let mut song = Song::default();
        assert_eq!(song.end(), 16);
        let t = TICKS_PER_STEP;
        song.clips.push(Clip { track: 0, start: 20 * t, length: 7 * t, offset: 0, source: ClipSource::Pattern(0) });
        assert_eq!(song.end(), 32);
        assert!(song.clips[0].overlaps_step(26) && !song.clips[0].overlaps_step(27));
        song.clips[0].start = 20 * t + 5; // off the grid: now reaches into step 27
        assert!(song.clips[0].overlaps_step(27) && !song.clips[0].overlaps_step(19));
    }
}
