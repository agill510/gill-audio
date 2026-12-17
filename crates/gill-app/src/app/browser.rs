//! The sample browser, the sidebar on the left. The top holds the History (the files heard last,
//! and the last edits, which you can go back to) and your sample folders; the bottom lists the
//! takes recorded in this project. Click a file to hear it once (the playback bar at the bottom of
//! the window can play it again, loop it or let it run past 60 seconds); drag it onto the channel
//! rack (a new channel) or the playlist (an audio clip).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::{Command, SampleData};

use super::{AUDIO_EXTENSIONS, Destination, GillApp, Loaded, View};
use crate::theme::{self, *};
use crate::widgets::{chip, elide};

const ROW_HEIGHT: f32 = 24.0;
const INDENT: f32 = 14.0;
/// Previews stop after this long, unless the playback bar's limit is switched off.
const PREVIEW_LIMIT_SECONDS: f64 = 60.0;

/// The History's place in the tree (not a real folder).
const HISTORY: &str = "\u{0}history";
const PLAYBACKS: &str = "\u{0}history/playbacks";
const EDITS: &str = "\u{0}history/edits";

#[derive(Clone, PartialEq)]
enum Kind {
    Folder,
    Audio,
    /// In iCloud and not downloaded yet: downloaded when it's first heard or used.
    InCloud,
    /// A line saying what else is in the folder that can't be played.
    Note,
    /// One of the History's edits: going back to it restores the project as it was.
    Edit(usize),
}

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    name: String,
    kind: Kind,
}

impl Entry {
    fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }

    fn is_file(&self) -> bool {
        matches!(self.kind, Kind::Audio | Kind::InCloud)
    }
}

/// The file being heard, for the playback bar.
pub(super) struct Preview {
    pub path: PathBuf,
    pub sample: Arc<SampleData>,
    started: Instant,
    looped: bool,
    /// Stops at 60 seconds (unless switched off).
    limited: bool,
    /// The bar shows (until closed).
    shown: bool,
    /// Held where it is (the bar's pause).
    paused: bool,
}

#[derive(Default)]
pub(super) struct BrowserState {
    /// Folders opened in the tree.
    expanded: HashSet<PathBuf>,
    /// What's in each folder read so far.
    listings: HashMap<PathBuf, Vec<Entry>>,
    selected: Option<PathBuf>,
    /// A file being dragged out of the browser (or the playback bar).
    pub drag: Option<PathBuf>,
    filter: String,
    pub preview: Option<Preview>,
    /// Waiting for "delete these takes?" to be answered.
    confirm_delete: Option<Vec<PathBuf>>,
}

/// What the user did in the browser, applied once drawing is done.
enum Action {
    Toggle(PathBuf),
    Preview(PathBuf),
    StartDrag(PathBuf),
    AddToRack(PathBuf),
    AddFolder,
    RemoveFolder(PathBuf),
    Refresh,
    GoBackTo(usize),
    DeleteUnusedTakes,
}

fn is_audio(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.to_lowercase().as_str()))
}

/// The real file an iCloud placeholder (".Kick.wav.icloud") stands for.
fn icloud_original(name: &str) -> Option<&str> {
    name.strip_prefix('.')?.strip_suffix(".icloud")
}

/// A folder's subfolders, then its audio files (those still in iCloud too), each by name; hidden
/// files left out. Anything else gets one line saying what it is.
fn read_folder(path: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(path) else {
        return vec![Entry {
            path: path.to_path_buf(),
            name: "Can't read this folder (check Privacy & Security)".into(),
            kind: Kind::Note,
        }];
    };

    let mut entries = Vec::new();
    let mut others = 0usize;
    let mut other_kinds: Vec<String> = Vec::new();

    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        let item_path = item.path();

        if let Some(original) = icloud_original(&name) {
            let real = path.join(original);

            if is_audio(&real) {
                entries.push(Entry { path: real, name: original.to_owned(), kind: Kind::InCloud });
            }
        } else if name.starts_with('.') {
            continue;
        } else if item_path.is_dir() {
            entries.push(Entry { path: item_path, name, kind: Kind::Folder });
        } else if is_audio(&item_path) {
            entries.push(Entry { path: item_path, name, kind: Kind::Audio });
        } else {
            others += 1;
            let kind =
                item_path.extension().map_or_else(|| "no extension".to_owned(), |e| format!(".{}", e.to_string_lossy().to_lowercase()));

            if !other_kinds.contains(&kind) && other_kinds.len() < 4 {
                other_kinds.push(kind);
            }
        }
    }

    entries.sort_by(|a, b| b.is_folder().cmp(&a.is_folder()).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));

    if others > 0 {
        let what = if others == 1 { "1 other file".to_owned() } else { format!("{others} other files") };
        entries.push(Entry {
            path: path.join("\u{0}note"),
            name: format!("{what} ({}) that aren't audio Gill Audio plays", other_kinds.join(", ")),
            kind: Kind::Note,
        });
    }

    entries
}

/// For a file still in iCloud: asks for it to be downloaded, and waits for it (up to a minute).
/// Call it off the UI thread. Does nothing for a file that's here.
pub fn download_if_in_icloud(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }

    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(());
    };

    if !folder.join(format!(".{}.icloud", name.to_string_lossy())).exists() {
        return Ok(());
    }

    let _ = std::process::Command::new("brctl").arg("download").arg(path).status();
    let deadline = Instant::now() + Duration::from_secs(60);

    while Instant::now() < deadline {
        if path.exists() {
            return Ok(());
        }

        std::thread::sleep(Duration::from_millis(200));
    }

    Err("it's still downloading from iCloud".into())
}

impl GillApp {
    pub(super) fn browser_panel(&mut self, ui: &mut egui::Ui) {
        let mut actions = Vec::new();

        // The bottom half: this project's recordings.
        egui::Panel::bottom("recordings")
            .resizable(true)
            .default_size(200.0)
            .size_range(90.0..=ui.available_height() * 0.8)
            .frame(egui::Frame::new().inner_margin(egui::Margin { top: 10, ..Default::default() }))
            .show(ui, |ui| self.recordings_list(ui, &mut actions));

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(theme::caption("Browser")).font(mono_bold(11.0)).color(text_dim()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("+ Folder").on_hover_text("Add a folder of samples").clicked() {
                    actions.push(Action::AddFolder);
                }

                if ui.small_button("\u{21bb}").on_hover_text("Read the folders again").clicked() {
                    actions.push(Action::Refresh);
                }
            });
        });
        ui.add_space(6.0);
        ui.add(egui::TextEdit::singleline(&mut self.browser.filter).hint_text("Search open folders").desired_width(f32::INFINITY));
        ui.add_space(6.0);

        let rows = self.browser_rows();
        let filter = self.browser.filter.to_lowercase();
        let rows: Vec<_> =
            rows.into_iter().filter(|(_, e)| !e.is_file() || filter.is_empty() || e.name.to_lowercase().contains(&filter)).collect();

        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().id_salt("browser-tree").auto_shrink([false, false]).show_rows(
            ui,
            ROW_HEIGHT,
            rows.len(),
            |ui, range| {
                for (depth, entry) in &rows[range] {
                    self.browser_row(ui, *depth, entry, &mut actions);
                }
            },
        );

        if self.settings.sample_folders.is_empty() {
            ui.label(
                egui::RichText::new("+ Folder adds the folder where you keep your sample packs.").font(sans(12.5)).color(text_faint()),
            );
        }

        for action in actions {
            self.apply_browser(action, ui.ctx());
        }
    }

    /// The tree as rows (depth and entry), reading the folders that are open and not read yet.
    fn browser_rows(&mut self) -> Vec<(usize, Entry)> {
        let mut rows = vec![(0, Entry { path: HISTORY.into(), name: "History".into(), kind: Kind::Folder })];

        if self.browser.expanded.contains(Path::new(HISTORY)) {
            rows.push((1, Entry { path: PLAYBACKS.into(), name: "Recent playbacks".into(), kind: Kind::Folder }));

            if self.browser.expanded.contains(Path::new(PLAYBACKS)) {
                for path in &self.settings.recent_playbacks {
                    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                    rows.push((2, Entry { path: path.clone(), name, kind: Kind::Audio }));
                }
            }

            rows.push((1, Entry { path: EDITS.into(), name: "Edits (click to go back)".into(), kind: Kind::Folder }));

            if self.browser.expanded.contains(Path::new(EDITS)) {
                for (index, label) in self.history.labels().into_iter().enumerate().rev() {
                    rows.push((2, Entry { path: PathBuf::from(format!("{EDITS}/{index}")), name: label, kind: Kind::Edit(index) }));
                }
            }
        }

        for root in self.settings.sample_folders.clone() {
            let name = root.file_name().map_or_else(|| root.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            rows.push((0, Entry { path: root.clone(), name, kind: Kind::Folder }));
            self.add_rows(&root, 1, &mut rows);
        }

        rows
    }

    fn add_rows(&mut self, folder: &Path, depth: usize, rows: &mut Vec<(usize, Entry)>) {
        if !self.browser.expanded.contains(folder) || depth > 24 {
            return;
        }

        let entries = self.browser.listings.entry(folder.to_path_buf()).or_insert_with(|| read_folder(folder)).clone();

        for entry in entries {
            let folder = entry.is_folder();
            let path = entry.path.clone();
            rows.push((depth, entry));

            if folder {
                self.add_rows(&path, depth + 1, rows);
            }
        }
    }

    fn browser_row(&self, ui: &mut egui::Ui, depth: usize, entry: &Entry, actions: &mut Vec<Action>) {
        let sense = if entry.is_file() {
            Sense::click_and_drag()
        } else if entry.kind == Kind::Note {
            Sense::hover()
        } else {
            Sense::click()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
        let painter = ui.painter();
        let selected = self.browser.selected.as_ref() == Some(&entry.path);
        let root = depth == 0;

        if selected {
            painter.rect_filled(rect, CornerRadius::same(4), accent_deep());
        } else if response.hovered() && entry.kind != Kind::Note {
            painter.rect_filled(rect, CornerRadius::same(4), raised());
        }

        let x = rect.left() + 4.0 + depth as f32 * INDENT;
        let y = rect.center().y;
        let width = |per: f32| ((rect.right() - x - 18.0) / per).max(4.0) as usize;

        match &entry.kind {
            Kind::Folder => {
                let open = self.browser.expanded.contains(&entry.path);
                let arrow = if open {
                    vec![pos2(x, y - 3.0), pos2(x + 8.0, y - 3.0), pos2(x + 4.0, y + 3.0)]
                } else {
                    vec![pos2(x + 1.0, y - 4.5), pos2(x + 7.0, y), pos2(x + 1.0, y + 4.5)]
                };
                painter.add(egui::Shape::convex_polygon(arrow, if root { accent() } else { text_dim() }, Stroke::NONE));
                let font = if root { sans_semibold(13.0) } else { sans_medium(13.0) };
                painter.text(pos2(x + 14.0, y), Align2::LEFT_CENTER, elide(&entry.name, width(7.0)), font, text());

                if response.clicked() {
                    actions.push(Action::Toggle(entry.path.clone()));
                }

                if root && self.settings.sample_folders.contains(&entry.path) {
                    let path = entry.path.clone();
                    response.on_hover_text(entry.path.to_string_lossy()).context_menu(|ui| {
                        if ui.button("Remove from the browser").clicked() {
                            actions.push(Action::RemoveFolder(path.clone()));
                        }
                    });
                }
            }
            Kind::Audio | Kind::InCloud => {
                let cloud = entry.kind == Kind::InCloud;
                painter.rect_filled(
                    Rect::from_center_size(pos2(x + 4.0, y), vec2(4.0, 10.0)),
                    CornerRadius::same(1),
                    wave().gamma_multiply(0.6),
                );
                let name = if cloud { format!("{}  \u{2601}", entry.name) } else { entry.name.clone() };
                painter.text(
                    pos2(x + 14.0, y),
                    Align2::LEFT_CENTER,
                    elide(&name, width(6.8)),
                    sans(13.0),
                    if selected { text() } else { text_dim() },
                );

                if response.clicked() {
                    actions.push(Action::Preview(entry.path.clone()));
                }

                if response.drag_started() {
                    actions.push(Action::StartDrag(entry.path.clone()));
                }

                let path = entry.path.clone();
                let hint = if cloud {
                    "In iCloud: it downloads when you click it"
                } else {
                    "Click to hear it · drag it onto the rack or the playlist"
                };
                response.on_hover_text(hint).context_menu(|ui| {
                    if ui.button("Add to the channel rack").clicked() {
                        actions.push(Action::AddToRack(path.clone()));
                    }
                });
            }
            Kind::Note => {
                painter.text(pos2(x + 14.0, y), Align2::LEFT_CENTER, elide(&entry.name, width(6.2)), sans(12.0), text_faint());
                response.on_hover_text(&entry.name);
            }
            Kind::Edit(index) => {
                let current = *index == self.history.current();
                painter.text(pos2(x, y), Align2::LEFT_CENTER, if current { "\u{25b8}" } else { "" }, mono(11.0), accent_bright());
                let color = if current {
                    text()
                } else if *index > self.history.current() {
                    text_faint()
                } else {
                    text_dim()
                };
                painter.text(pos2(x + 14.0, y), Align2::LEFT_CENTER, elide(&entry.name, width(6.8)), sans(13.0), color);

                if response.clicked() {
                    actions.push(Action::GoBackTo(*index));
                }

                response.on_hover_text(if current {
                    "Where the project is now"
                } else {
                    "Click to put the project back to this point (Cmd+Z / Cmd+Shift+Z step through)"
                });
            }
        }
    }

    /// The project's recorded takes that aren't on the playlist and can be deleted.
    fn unused_takes(&self) -> Vec<PathBuf> {
        self.project
            .takes
            .iter()
            .filter(|t| super::recording::is_recorded_take(t) && !self.project.uses(t) && t.exists())
            .cloned()
            .collect()
    }

    /// The bottom of the sidebar: the takes recorded in this project.
    fn recordings_list(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let unused: Vec<PathBuf> = self.unused_takes();

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(theme::caption(&format!("Recordings ({})", self.project.takes.len())))
                    .font(mono_bold(11.0))
                    .color(text_dim()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!unused.is_empty(), egui::Button::new("Delete unused…").small())
                    .on_hover_text("Delete the takes that aren't on the playlist from your Mac, for good")
                    .clicked()
                {
                    actions.push(Action::DeleteUnusedTakes);
                }
            });
        });
        ui.add_space(4.0);

        if self.project.takes.is_empty() {
            ui.label(egui::RichText::new("Takes you record show here.").font(sans(12.5)).color(text_faint()));
            return;
        }

        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().id_salt("recordings").auto_shrink([false, false]).show(ui, |ui| {
            for take in self.project.takes.iter().rev() {
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click_and_drag());
                let painter = ui.painter();
                let here = take.exists();
                let used = self.project.uses(take);

                if self.browser.selected.as_ref() == Some(take) {
                    painter.rect_filled(rect, CornerRadius::same(4), accent_deep());
                } else if response.hovered() {
                    painter.rect_filled(rect, CornerRadius::same(4), raised());
                }

                // The dot: on the playlist (lit) or not.
                painter.circle_filled(pos2(rect.left() + 10.0, rect.center().y), 3.5, if used { accent() } else { line_bright() });
                let name = take.file_stem().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let name = if here { name } else { format!("{name} (deleted)") };
                painter.text(
                    pos2(rect.left() + 22.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    sans(13.0),
                    if here { text_dim() } else { text_faint() },
                );

                if here && response.clicked() {
                    actions.push(Action::Preview(take.clone()));
                }

                if here && response.drag_started() {
                    actions.push(Action::StartDrag(take.clone()));
                }

                response.on_hover_text(if used {
                    "On the playlist · click to hear it · drag to use it again"
                } else {
                    "Not on the playlist · click to hear it · drag it onto the playlist"
                });
            }
        });
    }

    fn apply_browser(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Toggle(path) => {
                if !self.browser.expanded.remove(&path) {
                    self.browser.expanded.insert(path);
                }
            }
            Action::Preview(path) => {
                self.browser.selected = Some(path.clone());

                match &self.browser.preview {
                    Some(preview) if preview.path == path => self.play_preview(None),
                    _ => self.load_preview(path, ctx),
                }
            }
            Action::StartDrag(path) => {
                self.browser.selected = Some(path.clone());
                self.browser.drag = Some(path);
            }
            Action::AddToRack(path) => self.load_files(vec![path], Destination::Channel(None), ctx),
            Action::AddFolder => {
                if let Some(folder) = rfd::FileDialog::new().set_title("Add a folder of samples").pick_folder()
                    && !self.settings.sample_folders.contains(&folder)
                {
                    self.browser.expanded.insert(folder.clone());
                    self.settings.sample_folders.push(folder);
                    self.save_settings();
                }
            }
            Action::RemoveFolder(path) => {
                self.settings.sample_folders.retain(|f| *f != path);
                self.save_settings();
            }
            Action::Refresh => self.browser.listings.clear(),
            Action::GoBackTo(index) => self.go_to_history(index),
            Action::DeleteUnusedTakes => {
                let unused: Vec<PathBuf> = self.unused_takes();
                self.browser.confirm_delete = Some(unused);
            }
        }
    }

    /// Decodes a file to hear it, on a background thread.
    fn load_preview(&mut self, path: PathBuf, ctx: &egui::Context) {
        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let loaded = match download_if_in_icloud(&path).and_then(|_| gill_engine::load_sample(&path, rate).map_err(|e| e.to_string())) {
                Ok(sample) => Loaded::Preview { path, sample: Arc::new(sample) },
                Err(error) => Loaded::Failed { file, error },
            };
            let _ = tx.send(loaded);
            ctx.request_repaint();
        });
    }

    /// A file to hear has loaded: play it once, and remember it in the History.
    pub(super) fn receive_preview(&mut self, path: PathBuf, sample: Arc<SampleData>) {
        let (looped, limited) = self.browser.preview.as_ref().map_or((false, true), |p| (p.looped, p.limited));
        self.browser.preview =
            Some(Preview { path: path.clone(), sample, started: Instant::now(), looped, limited, shown: true, paused: false });
        self.play_preview(None);

        let recent = &mut self.settings.recent_playbacks;
        recent.retain(|p| *p != path);
        recent.insert(0, path);
        recent.truncate(self.settings.history_playbacks.max(1));
    }

    /// Plays the preview from the top (with a new loop setting, when given).
    fn play_preview(&mut self, looped: Option<bool>) {
        let rate = self.output.handle.shared.sample_rate as f64;

        let Some(preview) = self.browser.preview.as_mut() else {
            return;
        };

        if let Some(looped) = looped {
            preview.looped = looped;
        }

        preview.started = Instant::now();
        preview.shown = true;
        preview.paused = false;
        let limit = preview.limited.then_some((PREVIEW_LIMIT_SECONDS * rate) as usize);
        let command = Command::PreviewSample { sample: preview.sample.clone(), looped: preview.looped, limit };
        self.send(command);
    }

    /// The playback bar, floating at the bottom of the window while a file is being heard: play it
    /// again, loop it, let it run past 60 seconds, drag it out, or close it.
    pub(super) fn playback_bar(&mut self, ctx: &egui::Context) {
        let rate = self.output.handle.shared.sample_rate as f64;

        let Some(preview) = self.browser.preview.as_ref().filter(|p| p.shown) else {
            return;
        };

        let seconds = preview.sample.frames() as f64 / rate;
        // Where it is, as the engine reports it (none: it has finished or was stopped).
        let position = self.output.handle.shared.preview_position();
        let playing = position.is_some() && !preview.paused;
        let progress =
            position.map_or(if preview.paused { 0.0 } else { 1.0 }, |p| p as f64 / preview.sample.frames().max(1) as f64).min(1.0);
        let paused = preview.paused && position.is_some();
        let name = preview.path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let (looped, limited) = (preview.looped, preview.limited);
        let mut action = None;

        egui::Area::new(egui::Id::unique("playback-bar"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -40.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(raised())
                    .stroke(Stroke::new(1.0, line_bright()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .shadow(egui::epaint::Shadow { offset: [0, 6], blur: 18, spread: 0, color: background().gamma_multiply(0.8) })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("\u{21ba}").on_hover_text("From the start").clicked() {
                                action = Some("play");
                            }

                            let (icon, hint) =
                                if playing { ("\u{23f8}", "Pause") } else { ("\u{25b6}", if paused { "Go on" } else { "Play" }) };

                            if ui.button(icon).on_hover_text(hint).clicked() {
                                action = Some(if playing {
                                    "pause"
                                } else if paused {
                                    "resume"
                                } else {
                                    "play"
                                });
                            }

                            if ui.button("\u{25a0}").on_hover_text("Stop").clicked() {
                                action = Some("stop");
                            }

                            // The name and a progress line: drag from here onto the rack or the playlist.
                            let (rect, response) = ui.allocate_exact_size(vec2(260.0, 30.0), Sense::click_and_drag());
                            let painter = ui.painter();
                            painter.text(rect.left_top() + vec2(2.0, 2.0), Align2::LEFT_TOP, elide(&name, 36), sans_medium(13.0), text());
                            let line = Rect::from_min_size(pos2(rect.left(), rect.bottom() - 6.0), vec2(rect.width(), 3.0));
                            painter.rect_filled(line, CornerRadius::same(1), line_bright());
                            painter.rect_filled(
                                Rect::from_min_size(line.min, vec2(line.width() * progress as f32, 3.0)),
                                CornerRadius::same(1),
                                accent(),
                            );
                            painter.text(
                                rect.right_top() + vec2(0.0, 2.0),
                                Align2::RIGHT_TOP,
                                format!("{seconds:.1} s"),
                                mono(10.5),
                                text_faint(),
                            );

                            if response.drag_started() {
                                action = Some("drag");
                            }

                            response.on_hover_text("Drag it onto the channel rack or the playlist");

                            if chip(ui, "LOOP", looped).on_hover_text("Play it round and round").clicked() {
                                action = Some("loop");
                            }

                            if chip(ui, "60 S LIMIT", limited)
                                .on_hover_text("Stop long files after a minute (switch off to hear all of it)")
                                .clicked()
                            {
                                action = Some("limit");
                            }

                            if ui.button("\u{2715}").on_hover_text("Close").clicked() {
                                action = Some("close");
                            }
                        });
                    });
            });

        if playing {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        match action {
            Some("play") => self.play_preview(None),
            Some("stop") => {
                self.send(Command::StopPreview);

                if let Some(p) = self.browser.preview.as_mut() {
                    p.paused = false;
                }
            }
            Some("pause") | Some("resume") => {
                let pause = action == Some("pause");
                self.send(Command::PausePreview(pause));

                if let Some(p) = self.browser.preview.as_mut() {
                    p.paused = pause;
                }
            }
            Some("loop") => self.play_preview(Some(!looped)),
            Some("limit") => {
                if let Some(p) = self.browser.preview.as_mut() {
                    p.limited = !p.limited;
                }

                self.play_preview(None);
            }
            Some("drag") => self.browser.drag = self.browser.preview.as_ref().map(|p| p.path.clone()),
            Some("close") => {
                self.send(Command::StopPreview);

                if let Some(p) = self.browser.preview.as_mut() {
                    p.shown = false;
                }
            }
            _ => {}
        }
    }

    /// "Delete these takes?", while it waits for an answer. Deleting removes the files from the Mac.
    pub(super) fn delete_takes_dialog(&mut self, ctx: &egui::Context) {
        let Some(takes) = self.browser.confirm_delete.clone() else {
            return;
        };

        let mut answer = None;

        egui::Modal::new(egui::Id::unique("delete-takes")).show(ctx, |ui| {
            ui.set_width(380.0);
            let what = if takes.len() == 1 { "1 take".to_owned() } else { format!("{} takes", takes.len()) };
            ui.label(egui::RichText::new(format!("Delete {what} for good?")).font(sans_semibold(16.0)).color(text()));
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("These recordings aren't on the playlist. They'll be deleted from your Mac, not moved to the Bin: this can't be undone.")
                    .font(sans(13.0))
                    .color(text_dim()),
            );
            ui.add_space(8.0);

            for take in takes.iter().take(8) {
                ui.label(egui::RichText::new(take.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())).font(mono(11.0)).color(text_faint()));
            }

            if takes.len() > 8 {
                ui.label(egui::RichText::new(format!("…and {} more", takes.len() - 8)).font(mono(11.0)).color(text_faint()));
            }

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button(egui::RichText::new("Delete").color(warning())).clicked() {
                    answer = Some(true);
                }

                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });

        match answer {
            Some(true) => {
                self.browser.confirm_delete = None;
                let mut deleted = 0;
                let mut failed = Vec::new();

                for take in &takes {
                    match std::fs::remove_file(take) {
                        Ok(()) => deleted += 1,
                        Err(e) => failed.push(format!("{}: {e}", take.display())),
                    }
                }

                self.project.takes.retain(|t| !takes.contains(t) || t.exists());

                if failed.is_empty() {
                    self.say(format!("Deleted {deleted} unused take{}.", if deleted == 1 { "" } else { "s" }));
                } else {
                    self.say(format!("Deleted {deleted}; couldn't delete {}", failed.join(", ")));
                }
            }
            Some(false) => self.browser.confirm_delete = None,
            None => {}
        }
    }

    /// While a file is dragged out of the browser: a label follows the pointer, and on release it
    /// lands on the window under it (the rack: a channel; the playlist: an audio clip).
    pub(super) fn browser_drag(&mut self, ctx: &egui::Context) {
        let Some(path) = self.browser.drag.clone() else {
            return;
        };

        let pointer = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));

        if let Some(p) = pointer {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("browser-drag")));
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let galley = painter.layout_no_wrap(elide(&name, 40), sans_medium(13.0), text());
            let rect = Rect::from_min_size(p + vec2(14.0, -12.0), galley.size() + vec2(20.0, 10.0));
            painter.rect_filled(rect, CornerRadius::same(5), accent_deep());
            painter.rect_stroke(rect, CornerRadius::same(5), Stroke::new(1.0, accent()), StrokeKind::Inside);
            painter.galley(rect.min + vec2(10.0, 5.0), galley, text());
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }

        if ctx.input(|i| i.pointer.primary_down()) {
            return;
        }

        self.browser.drag = None;

        let Some(p) = pointer else {
            return;
        };

        let layer = ctx.layer_id_at(p);

        if layer == Some(self.windows.layer(View::Playlist)) {
            if let Some((track, tick)) = self.playlist.cell_at(p) {
                let start = self.playlist.snap_down(tick);
                self.load_files(vec![path], Destination::Clip { track, start }, ctx);
            }
        } else if layer == Some(self.windows.layer(View::Rack)) {
            self.load_files(vec![path], Destination::Channel(None), ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icloud_placeholders_stand_for_their_file() {
        assert_eq!(icloud_original(".Kick 01.wav.icloud"), Some("Kick 01.wav"));
        assert_eq!(icloud_original("Kick.wav"), None);
    }

    #[test]
    fn folders_list_audio_and_say_what_else_is_there() {
        let dir = std::env::temp_dir().join(format!("gill-browser-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Snares")).unwrap();
        for name in ["Kick.WAV", "Hat.aif", "readme.txt", "loop.rx2", ".hidden.wav", ".Clap.wav.icloud"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }

        let entries = read_folder(&dir);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(&names[..4], &["Snares", "Clap.wav", "Hat.aif", "Kick.WAV"]);
        assert!(entries[1].kind == Kind::InCloud && entries[1].path == dir.join("Clap.wav"));
        assert!(entries[4].kind == Kind::Note && entries[4].name.starts_with("2 other files"));
        std::fs::remove_dir_all(dir).ok();
    }
}
