//! The record button: plays the song from its position and records the input onto a free playlist
//! track. Nothing is monitored while recording. The take is saved as a WAV file (in the project's
//! Recordings folder, or Music/Gill Audio/Recordings before the project is saved) and placed as an
//! audio clip where recording started.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, CornerRadius, Sense, Stroke, StrokeKind, vec2};
use gill_engine::Command;
use gill_engine::engine::PlayMode;
use gill_engine::song::TICKS_PER_STEP;

use super::{Destination, GillApp, Loaded};
use crate::record::{Recorder, write_take};
use crate::theme::*;

pub(super) struct Recording {
    recorder: Recorder,
    pub track: usize,
    /// Where recording started, in steps.
    pub start: u64,
    /// The take so far as loudness, a hundred readings a second, for drawing it as it comes in.
    pub peaks: Vec<f32>,
}

/// Loudness readings per second of a take being drawn.
pub(super) const PEAKS_PER_SECOND: f64 = 100.0;

impl GillApp {
    /// The round button beside Play.
    pub(super) fn record_button(&mut self, ui: &mut egui::Ui) {
        let (button, response) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
        let painter = ui.painter();
        let recording = self.recording.is_some();
        let hovered = response.hovered();
        painter.rect_filled(
            button,
            CornerRadius::same(RADIUS),
            if recording {
                accent_deep()
            } else if hovered {
                raised()
            } else {
                panel()
            },
        );
        painter.rect_stroke(
            button,
            CornerRadius::same(RADIUS),
            Stroke::new(1.0, if recording || hovered { warning() } else { line_bright() }),
            StrokeKind::Inside,
        );

        // While recording the dot pulses with the input level.
        let level = self.recording.as_ref().map_or(0.0, |r| r.recorder.with_captured(|c| c.level));
        let radius = 6.0 + 2.5 * level.sqrt().min(1.0);
        painter.circle_filled(button.center(), if recording { radius } else { 6.0 }, if recording { warning() } else { text_dim() });

        let hint = if recording {
            "Stop recording (Space)".to_owned()
        } else {
            "Record from your microphone onto the playlist (no monitoring)".to_owned()
        };

        if response.on_hover_text(hint).clicked() {
            if recording {
                self.stop_recording();
            } else {
                self.start_recording();
            }
        }

        if let Some(r) = &self.recording {
            let text = format!("REC {:.0}:{:02}", r.recorder.seconds() / 60.0, r.recorder.seconds() as u64 % 60);
            let (rect, _) = ui.allocate_exact_size(vec2(64.0, 34.0), Sense::hover());
            ui.painter().text(rect.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, text, mono_bold(11.0), warning());
        }
    }

    /// The first track with nothing on it from `step` on (a new one if every track is in use).
    fn free_track(&mut self, step: u64) -> usize {
        let tick = step * TICKS_PER_STEP;
        let busy = |track: usize| self.project.clips.iter().any(|c| c.track == track && c.end() > tick);

        match (0..self.project.tracks.len()).find(|&t| !busy(t)) {
            Some(track) => track,
            None => {
                self.project.add_track();
                self.project.tracks.len() - 1
            }
        }
    }

    pub(super) fn start_recording(&mut self) {
        if self.playing {
            self.toggle_play();
        }

        let recorder = match Recorder::start(self.settings.input_device.as_deref()) {
            Ok(recorder) => recorder,
            Err(e) => {
                self.say(format!(
                    "Can't record: {e}. (On a Mac, allow Gill Audio to use the microphone in System Settings > Privacy & Security.)"
                ));
                return;
            }
        };

        let start = self.position;
        let track = self.free_track(start);
        self.say(format!("Recording from {} onto {}…", recorder.device, self.project.tracks[track].name));
        self.recording = Some(Recording { recorder, track, start, peaks: Vec::new() });
        self.set_mode(PlayMode::Song);
        self.output.play_heard_at.store(0, std::sync::atomic::Ordering::Relaxed);
        self.playing = true;
        self.send(Command::Play);
        self.show_window(super::View::Playlist);
    }

    /// Every frame while recording: collect what the input heard.
    pub(super) fn keep_recording(&mut self) {
        let Some(r) = &mut self.recording else {
            return;
        };

        // The new audio's loudness, for the playlist to draw.
        let per_peak = (r.recorder.sample_rate as f64 / PEAKS_PER_SECOND) as usize;
        let peaks = &mut r.peaks;

        r.recorder.with_captured(|c| {
            c.level *= 0.85;

            while (peaks.len() + 1) * per_peak <= c.left.len() {
                let from = peaks.len() * per_peak;
                let to = from + per_peak;
                let peak = c.left[from..to].iter().chain(&c.right[from..to]).fold(0.0f32, |m, v| m.max(v.abs()));
                peaks.push(peak.min(1.0));
            }
        });

        // Takes are loaded like any sample, which allows up to 10 minutes.
        if r.recorder.seconds() >= crate::record::MAX_TAKE_SECONDS as f64 {
            self.stop_recording();
            self.say("Recording stopped at 10 minutes, the longest take Gill Audio keeps.".into());
        }
    }

    pub(super) fn stop_recording(&mut self) {
        let Some(Recording { recorder, track, start, .. }) = self.recording.take() else {
            return;
        };

        self.playing = false;
        self.send(Command::Stop);
        let heard_at = self.output.play_heard_at.load(std::sync::atomic::Ordering::Relaxed);
        // With delay compensation the song is heard that much later, and sung along to as heard.
        let compensation = self.output.handle.shared.compensation() as u64 * 1_000_000_000 / self.sample_rate().max(1.0) as u64;
        let take = recorder.finish(if heard_at == 0 { 0 } else { heard_at + compensation });

        if take.left.len() < take.sample_rate as usize / 10 {
            self.say("Nothing recorded.".into());
            return;
        }

        if take.overflowed {
            self.say("Some of the recording was lost: the computer fell behind.".into());
        }

        let path = next_take_path(&self.recordings_folder(), &self.project.takes);
        self.project.takes.push(path.clone());
        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = self.ctx.clone();
        let destination = Destination::Clip { track, start: start * TICKS_PER_STEP };
        self.loading += 1;

        // Saving and loading back (at the engine's rate) off the UI thread.
        std::thread::spawn(move || {
            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let loaded = write_take(&path, &take)
                .map_err(|e| e.to_string())
                .and_then(|_| gill_engine::load_sample(&path, rate).map_err(|e| e.to_string()));
            let message = match loaded {
                Ok(sample) => Loaded::Sample { destination, sample },
                Err(error) => Loaded::Failed { file, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    /// Where takes are saved: beside the project, or in Music before it's saved anywhere.
    fn recordings_folder(&self) -> PathBuf {
        match self.files.path.as_ref().and_then(|p| p.parent()) {
            Some(folder) => folder.join("Recordings"),
            None => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Music/Gill Audio/Recordings"),
        }
    }
}

/// Whether `path` is a take this app recorded ("Take 3.wav" in a "Recordings" folder). Only those
/// can be deleted as unused: a project file lists its takes by path, and one shared by someone
/// else could otherwise list any file on the Mac.
pub(super) fn is_recorded_take(path: &Path) -> bool {
    let in_recordings = path.parent().and_then(Path::file_name).is_some_and(|f| f == "Recordings");
    let named_like_a_take = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("Take "))
        .and_then(|n| n.strip_suffix(".wav"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    in_recordings && named_like_a_take
}

/// "Take 1.wav", "Take 2.wav"… the first that isn't taken: on disk, or by a take still being
/// written (a quick second take mustn't get the same name and overwrite it).
fn next_take_path(folder: &Path, takes: &[PathBuf]) -> PathBuf {
    (1..).map(|n| folder.join(format!("Take {n}.wav"))).find(|p| !p.exists() && !takes.contains(p)).expect("some take number is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every take the app records is still one "Delete unused" can delete: beside a saved project
    /// and in Music before it's saved, including after many takes.
    #[test]
    fn every_take_the_app_records_can_be_deleted() {
        for folder in ["/Users/me/Music/My Beat/Recordings", "/Users/me/Music/Gill Audio/Recordings"] {
            let mut takes = Vec::new();

            for _ in 0..120 {
                let take = next_take_path(Path::new(folder), &takes);
                assert!(is_recorded_take(&take), "{}", take.display());
                takes.push(take);
            }
        }
    }

    /// A project lists its takes by path, so a shared .gill file could name any file. "Delete
    /// unused" must only ever reach takes Gill Audio recorded itself.
    #[test]
    fn only_recorded_takes_can_be_deleted() {
        assert!(is_recorded_take(Path::new("/Users/me/Music/Beat/Recordings/Take 3.wav")));
        assert!(is_recorded_take(Path::new("/Users/me/Music/Gill Audio/Recordings/Take 12.wav")));

        for path in [
            "/Users/me/Documents/taxes.pdf",
            "/Users/me/Music/Beat/Recordings/vocals.wav",
            "/Users/me/Music/Beat/Take 3.wav",
            "/Users/me/Music/Beat/Recordings/Take .wav",
            "/Users/me/Music/Beat/Recordings/Take 3.wav.bak",
            "/Users/me/Music/Beat/Recordings/Take ../../x.wav",
            "/Users/me/Music/Beat/Recordings/Take 3.WAV.txt",
        ] {
            assert!(!is_recorded_take(Path::new(path)), "{path}");
        }
    }
}
