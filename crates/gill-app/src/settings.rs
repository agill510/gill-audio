//! What Gill Audio remembers between launches: the sample folders, the skin, which windows are open
//! and the audio devices. Kept as JSON in the user's settings folder; anything missing or unreadable
//! falls back to its default.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Folders shown in the sample browser.
    pub sample_folders: Vec<PathBuf>,
    pub skin: String,
    pub browser_open: bool,
    /// Playlist, channel rack, mixer.
    pub windows_open: [bool; 3],
    /// The audio devices by name (`None`: the system's default).
    pub output_device: Option<String>,
    pub input_device: Option<String>,
    /// Frames per audio block (`None`: the device's default).
    pub buffer_size: Option<u32>,
    /// Where projects were last opened or saved, for the file dialogs.
    pub last_folder: Option<PathBuf>,
    /// Where stems were last imported from.
    pub last_stems_folder: Option<PathBuf>,
    /// Open an effect's window when it's added to the mixer.
    pub open_effect_windows: bool,
    /// Where Save first looks (Settings > Folders); else where a project was last saved or opened.
    pub projects_folder: Option<PathBuf>,
    /// The files heard last in the browser, newest first.
    pub recent_playbacks: Vec<PathBuf>,
    /// How many of those to keep, and how many edits the History keeps for undo.
    pub history_playbacks: usize,
    pub history_edits: usize,
    /// How tall the playlist's tracks are.
    pub track_height: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sample_folders: Vec::new(),
            skin: "Midnight".into(),
            browser_open: true,
            windows_open: [true, true, false],
            output_device: None,
            input_device: None,
            buffer_size: None,
            last_folder: None,
            last_stems_folder: None,
            open_effect_windows: true,
            projects_folder: None,
            recent_playbacks: Vec::new(),
            history_playbacks: 50,
            history_edits: 50,
            track_height: 46.0,
        }
    }
}

impl Settings {
    /// The settings file: `~/Library/Application Support/Gill Audio/settings.json` on a Mac.
    pub fn path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;

        let folder = if cfg!(target_os = "macos") {
            home.join("Library/Application Support/Gill Audio")
        } else if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
            PathBuf::from(config).join("gill-audio")
        } else {
            home.join(".config/gill-audio")
        };

        Some(folder.join("settings.json"))
    }

    pub fn load() -> Self {
        Self::path().and_then(|p| std::fs::read(p).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    /// Writes the settings; a failure is only reported (they're a convenience).
    pub fn save(&self) -> Result<(), String> {
        let path = Self::path().ok_or("no home folder")?;

        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }

        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_their_defaults() {
        let settings: Settings = serde_json::from_str(r#"{ "skin": "Amber" }"#).unwrap();
        assert_eq!(settings.skin, "Amber");
        assert!(settings.browser_open && settings.sample_folders.is_empty());
        let round_trip: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(round_trip.skin, "Amber");
    }
}
