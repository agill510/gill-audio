//! What the user has made: channels, patterns, and clips on the playlist's tracks. The UI edits
//! this, and [`Project::song`] turns it into what the engine plays.

use std::sync::Arc;

use gill_engine::engine::{MAX_STEPS, STEPS_PER_BAR};
use gill_engine::song::{DEFAULT_TRACKS, MAX_TRACKS};
use gill_engine::{Clip, ClipSource, Pattern, SampleData, Song};

pub const DEFAULT_GAIN: f32 = 0.8;

pub struct ChannelUi {
    pub name: String,
    pub sample: Arc<SampleData>,
    pub gain: f32,
    pub pan: f32,
    pub muted: bool,
    /// What the activity light shows, falling back slowly after each hit.
    pub level: f32,
}

pub struct PatternUi {
    pub name: String,
    /// In steps: 16, 32 or 64.
    pub length: usize,
    /// One row per channel, in rack order.
    pub steps: Vec<[bool; MAX_STEPS]>,
}

impl PatternUi {
    /// Whether any channel plays on this step (for drawing the pattern in a clip).
    pub fn any_on(&self, step: usize) -> bool {
        step < MAX_STEPS && self.steps.iter().any(|row| row[step])
    }
}

#[derive(Clone)]
pub enum ClipKind {
    Pattern(usize),
    Audio(Arc<SampleData>),
}

/// A clip on the playlist; times in steps (sixteenth notes).
#[derive(Clone)]
pub struct ClipUi {
    pub track: usize,
    pub start: u64,
    pub length: u64,
    pub offset: u64,
    pub kind: ClipKind,
}

impl ClipUi {
    pub fn end(&self) -> u64 {
        self.start + self.length
    }
}

pub struct TrackUi {
    pub name: String,
    pub muted: bool,
}

pub struct Project {
    pub channels: Vec<ChannelUi>,
    pub patterns: Vec<PatternUi>,
    pub clips: Vec<ClipUi>,
    pub tracks: Vec<TrackUi>,
    /// The pattern the channel rack shows and edits.
    pub current_pattern: usize,
}

impl Default for Project {
    fn default() -> Self {
        Self::new()
    }
}

impl Project {
    pub fn new() -> Self {
        let mut project = Self { channels: Vec::new(), patterns: Vec::new(), clips: Vec::new(), tracks: Vec::new(), current_pattern: 0 };
        project.add_pattern();

        for _ in 0..DEFAULT_TRACKS {
            project.add_track();
        }

        project
    }

    pub fn add_track(&mut self) -> bool {
        if self.tracks.len() >= MAX_TRACKS {
            return false;
        }

        self.tracks.push(TrackUi { name: format!("Track {}", self.tracks.len() + 1), muted: false });
        true
    }

    /// Adds an empty one-bar pattern and returns its index.
    pub fn add_pattern(&mut self) -> usize {
        let number = self.patterns.len() + 1;
        self.patterns.push(PatternUi {
            name: format!("Pattern {number}"),
            length: STEPS_PER_BAR,
            steps: vec![[false; MAX_STEPS]; self.channels.len()],
        });
        self.patterns.len() - 1
    }

    pub fn pattern(&self) -> &PatternUi {
        &self.patterns[self.current_pattern.min(self.patterns.len() - 1)]
    }

    pub fn pattern_mut(&mut self) -> &mut PatternUi {
        let index = self.current_pattern.min(self.patterns.len() - 1);
        &mut self.patterns[index]
    }

    pub fn add_channel(&mut self, channel: ChannelUi) {
        self.channels.push(channel);

        for pattern in &mut self.patterns {
            pattern.steps.push([false; MAX_STEPS]);
        }
    }

    pub fn remove_channel(&mut self, index: usize) {
        if index < self.channels.len() {
            self.channels.remove(index);

            for pattern in &mut self.patterns {
                if index < pattern.steps.len() {
                    pattern.steps.remove(index);
                }
            }
        }
    }

    /// The step on the current pattern.
    pub fn set_step(&mut self, channel: usize, step: usize, on: bool) {
        if let Some(row) = self.pattern_mut().steps.get_mut(channel)
            && step < MAX_STEPS
        {
            row[step] = on;
        }
    }

    /// Where the song ends: the last clip's end, rounded up to a bar.
    pub fn end(&self) -> u64 {
        let last = self.clips.iter().map(ClipUi::end).max().unwrap_or(0);
        last.div_ceil(STEPS_PER_BAR as u64).max(1) * STEPS_PER_BAR as u64
    }

    /// What the engine plays.
    pub fn song(&self) -> Song {
        Song {
            patterns: self.patterns.iter().map(|p| Pattern { length: p.length, steps: p.steps.clone() }).collect(),
            clips: self
                .clips
                .iter()
                .map(|c| Clip {
                    track: c.track,
                    start: c.start,
                    length: c.length,
                    offset: c.offset,
                    source: match &c.kind {
                        ClipKind::Pattern(i) => ClipSource::Pattern(*i),
                        ClipKind::Audio(sample) => ClipSource::Audio(sample.clone()),
                    },
                })
                .collect(),
            muted_tracks: self.tracks.iter().map(|t| t.muted).collect(),
        }
    }

    /// A clip's natural length: its pattern's, or as many steps as the sample lasts at `tempo`.
    pub fn natural_length(&self, kind: &ClipKind, tempo: f64, sample_rate: f64) -> u64 {
        match kind {
            ClipKind::Pattern(i) => self.patterns.get(*i).map_or(STEPS_PER_BAR, |p| p.length) as u64,
            ClipKind::Audio(sample) => {
                let step_frames = sample_rate * 60.0 / tempo / 4.0;
                ((sample.frames() as f64 / step_frames).ceil() as u64).max(1)
            }
        }
    }

    pub fn clip_name(&self, kind: &ClipKind) -> String {
        match kind {
            ClipKind::Pattern(i) => self.patterns.get(*i).map_or_else(|| "Pattern".into(), |p| p.name.clone()),
            ClipKind::Audio(sample) => sample.name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(name: &str) -> ChannelUi {
        let sample = Arc::new(SampleData::from_channels(name, vec![0.0; 10], vec![0.0; 10]));
        ChannelUi { name: name.into(), sample, gain: DEFAULT_GAIN, pan: 0.0, muted: false, level: 0.0 }
    }

    #[test]
    fn patterns_keep_one_row_per_channel() {
        let mut project = Project::new();
        project.add_channel(channel("kick"));
        project.add_channel(channel("snare"));
        let second = project.add_pattern();
        assert_eq!(project.patterns[second].steps.len(), 2, "a new pattern has a row for every channel");

        project.set_step(1, 4, true);
        project.remove_channel(0);
        assert!(project.patterns[0].steps[0][4], "the snare's row moved up with it");
        assert!(project.patterns.iter().all(|p| p.steps.len() == 1));
    }

    #[test]
    fn song_carries_the_arrangement() {
        let mut project = Project::new();
        project.add_channel(channel("kick"));
        project.clips.push(ClipUi { track: 2, start: 16, length: 16, offset: 0, kind: ClipKind::Pattern(0) });
        project.tracks[2].muted = true;
        let song = project.song();
        assert_eq!(song.patterns.len(), 1);
        assert_eq!(song.clips.len(), 1);
        assert!(song.is_track_muted(2) && !song.is_track_muted(1));
        assert_eq!(project.end(), 32);
        assert_eq!(project.tracks.len(), DEFAULT_TRACKS);
    }

    #[test]
    fn audio_clips_last_as_long_as_their_sample() {
        let project = Project::new();
        // One second at 120 BPM is 8 sixteenths.
        let second = Arc::new(SampleData::from_channels("hit", vec![0.0; 48_000], vec![0.0; 48_000]));
        assert_eq!(project.natural_length(&ClipKind::Audio(second), 120.0, 48_000.0), 8);
    }
}
