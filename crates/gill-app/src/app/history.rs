//! The edit History: each change to the project is kept (as the project file it would save to), up
//! to a limit, so you can go back to any of them (the browser's History > Edits, or Cmd+Z and
//! Cmd+Shift+Z). Going back puts the project as it was, using the samples already loaded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use gill_engine::SampleData;
use gill_engine::gill_dsp::convolver::PreparedIr;
use serde_json::Value;

use super::GillApp;

/// Edited clips' audio kept for going back in the History.
const CLIP_CACHE: usize = 32;
use crate::project_file::{self, ProjectFile};

struct Step {
    label: String,
    json: String,
}

pub(super) struct History {
    steps: Vec<Step>,
    /// The step the project is at now.
    current: usize,
}

impl History {
    pub fn new(label: &str, json: String) -> Self {
        Self { steps: vec![Step { label: label.to_owned(), json }], current: 0 }
    }

    pub fn labels(&self) -> Vec<String> {
        self.steps.iter().map(|s| s.label.clone()).collect()
    }

    pub fn current(&self) -> usize {
        self.current
    }

    fn now(&self) -> &str {
        &self.steps[self.current].json
    }

    /// A new change: anything undone before it is dropped, and the oldest go past the limit.
    fn record(&mut self, label: String, json: String, limit: usize) {
        self.steps.truncate(self.current + 1);
        self.steps.push(Step { label, json });
        let excess = self.steps.len().saturating_sub(limit.max(2));
        self.steps.drain(..excess);
        self.current = self.steps.len() - 1;
    }
}

/// What changed between two saved forms of the project, in a few words.
pub fn describe(before: &str, after: &str) -> String {
    let (Ok(a), Ok(b)) = (serde_json::from_str::<Value>(before), serde_json::from_str::<Value>(after)) else {
        return "Edit".into();
    };

    let name_of = |v: &Value| v.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    let list = |v: &Value, key: &str| v.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let changed = |key: &str| a.get(key) != b.get(key);

    if changed("tempo") {
        let t = |v: &Value| v.get("tempo").and_then(Value::as_f64).unwrap_or(0.0);
        return format!("Tempo {:.0} \u{2192} {:.0}", t(&a), t(&b));
    }

    if changed("channels") {
        let (before, after) = (list(&a, "channels"), list(&b, "channels"));

        return match after.len().cmp(&before.len()) {
            std::cmp::Ordering::Greater => format!("Added {}", after.last().map(name_of).unwrap_or_default()),
            std::cmp::Ordering::Less => "Removed a channel".into(),
            std::cmp::Ordering::Equal => {
                let which = before.iter().zip(&after).find(|(x, y)| x != y).map(|(_, y)| name_of(y)).unwrap_or_default();
                format!("Channel: {which}")
            }
        };
    }

    if changed("patterns") {
        let (before, after) = (list(&a, "patterns"), list(&b, "patterns"));

        if after.len() > before.len() {
            return "New pattern".into();
        }

        let which = before.iter().zip(&after).find(|(x, y)| x != y).map(|(_, y)| name_of(y)).unwrap_or_default();
        return format!("Edited {which}");
    }

    if changed("clips") {
        let (before, after) = (list(&a, "clips"), list(&b, "clips"));

        return match after.len().cmp(&before.len()) {
            std::cmp::Ordering::Greater => "Added a clip".into(),
            std::cmp::Ordering::Less => "Deleted a clip".into(),
            std::cmp::Ordering::Equal => "Moved a clip".into(),
        };
    }

    if changed("tracks") {
        return "Playlist tracks".into();
    }

    if changed("mixer") {
        let which = list(&a, "mixer").iter().zip(&list(&b, "mixer")).find(|(x, y)| x != y).map(|(_, y)| name_of(y)).unwrap_or_default();
        return format!("Mixer: {which}");
    }

    if changed("sends") {
        return "Mixer routing".into();
    }

    if changed("takes") {
        return "Recorded a take".into();
    }

    "Edit".into()
}

impl GillApp {
    /// The project as its file (the History's form of it).
    fn project_json(&self) -> String {
        serde_json::to_string(&ProjectFile::from_project(&self.project, self.tempo, Path::new("/"))).unwrap_or_default()
    }

    /// Starts the History afresh (a project opened or new).
    pub(super) fn start_history(&mut self, label: &str) {
        self.history = History::new(label, self.project_json());
    }

    /// Keeps the samples (and impulse responses) the project uses, so going back in the History
    /// finds them without loading them again.
    pub(super) fn remember_samples(&mut self) {
        let samples = self.project.source_samples();

        for sample in samples {
            if let Some(path) = sample.path.clone() {
                self.sample_cache.insert(path, sample);
            }
        }

        // The audio made for edited clips, so going back needn't make it again (the latest few).
        for clip in &self.project.clips {
            if let (crate::project::ClipKind::Audio(sample), Some(edit)) = (&clip.kind, &clip.edit) {
                let known = self.clip_cache.iter().any(|p| Arc::ptr_eq(&p.sample, sample));

                if !known {
                    self.clip_cache.push(project_file::ProcessedClip {
                        original: edit.original.clone(),
                        settings: edit.settings.clone(),
                        sample: sample.clone(),
                    });
                }
            }
        }

        let excess = self.clip_cache.len().saturating_sub(CLIP_CACHE);
        self.clip_cache.drain(..excess);

        for effect in self.project.mixer.iter().flat_map(|t| t.effects.iter().flatten()) {
            if let Some(custom) = &effect.custom_ir
                && let Some(path) = &custom.path
            {
                self.ir_cache.insert(path.clone(), custom.ir.clone());
            }
        }
    }

    /// At the end of each frame: when the project has changed (and nothing is being dragged or
    /// typed), the change goes in the History.
    pub(super) fn track_history(&mut self, ctx: &egui::Context) {
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.egui_wants_keyboard_input() || self.loading > 0;
        let something_happened = ctx.input(|i| !i.events.is_empty());

        if busy || !something_happened {
            return;
        }

        let json = self.project_json();

        if json != self.history.now() {
            let label = describe(self.history.now(), &json);
            self.remember_samples();
            self.history.record(label, json, self.settings.history_edits);
        }
    }

    pub(super) fn undo(&mut self) {
        if self.history.current > 0 {
            self.go_to_history(self.history.current - 1);
        }
    }

    pub(super) fn redo(&mut self) {
        if self.history.current + 1 < self.history.steps.len() {
            self.go_to_history(self.history.current + 1);
        }
    }

    /// Puts the project back as it was at a step of the History.
    pub(super) fn go_to_history(&mut self, index: usize) {
        if index >= self.history.steps.len() || index == self.history.current {
            return;
        }

        let Ok(file) = serde_json::from_str::<ProjectFile>(&self.history.steps[index].json) else {
            return;
        };

        let loaded = project_file::Loaded {
            samples: self.sample_cache.iter().map(|(p, s)| (p.clone(), s.clone())).collect::<HashMap<PathBuf, Arc<SampleData>>>(),
            impulses: self.ir_cache.iter().map(|(p, i)| (p.clone(), i.clone())).collect::<HashMap<PathBuf, Arc<PreparedIr>>>(),
            missing: Vec::new(),
            clips: self.clip_cache.clone(),
        };
        let tempo = file.tempo;
        let project = file.into_project(&loaded, Path::new("/"), self.sample_rate());
        self.restore_project(project, tempo);
        self.history.current = index;
        self.say(format!("Back to: {}", self.history.steps[index].label));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_a_limit_and_drops_what_was_undone() {
        let mut history = History::new("New", "0".into());
        history.record("one".into(), "1".into(), 3);
        history.record("two".into(), "2".into(), 3);
        history.record("three".into(), "3".into(), 3);
        assert_eq!(history.labels(), vec!["one", "two", "three"], "the oldest went past the limit");
        history.current = 0; // undone to "one"
        history.record("other".into(), "4".into(), 3);
        assert_eq!(history.labels(), vec!["one", "other"]);
        assert_eq!(history.current(), 1);
    }

    #[test]
    fn changes_are_described() {
        assert_eq!(describe(r#"{"tempo":140.0}"#, r#"{"tempo":128.0}"#), "Tempo 140 \u{2192} 128");
        assert_eq!(describe(r#"{"clips":[]}"#, r#"{"clips":[{}]}"#), "Added a clip");
        assert_eq!(
            describe(r#"{"patterns":[{"name":"Verse","steps":[]}]}"#, r#"{"patterns":[{"name":"Verse","steps":[[1]]}]}"#),
            "Edited Verse"
        );
    }
}
