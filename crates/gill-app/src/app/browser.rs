//! The sample browser: a sidebar with your sample folders, their subfolders and audio files.
//! Click a file to hear it; drag it onto the channel rack (a new channel) or the playlist (an audio
//! clip). Folders are read when opened, and remembered in the settings.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::{Command, SampleData};

use super::{AUDIO_EXTENSIONS, Destination, GillApp, Loaded, View};
use crate::theme::{self, *};
use crate::widgets::elide;

const ROW_HEIGHT: f32 = 24.0;
const INDENT: f32 = 14.0;

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

#[derive(Default)]
pub(super) struct BrowserState {
    /// Folders opened in the tree.
    expanded: HashSet<PathBuf>,
    /// What's in each folder read so far.
    listings: HashMap<PathBuf, Vec<Entry>>,
    selected: Option<PathBuf>,
    /// A file being dragged out of the browser.
    drag: Option<PathBuf>,
    filter: String,
    /// The last file heard, kept so hearing it again (or adding it) doesn't reload it.
    pub preview: Option<(PathBuf, Arc<SampleData>)>,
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
}

fn is_audio(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.to_lowercase().as_str()))
}

/// A folder's subfolders, then its audio files, each by name; hidden files left out.
fn read_folder(path: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(path) else {
        return Vec::new();
    };

    let mut entries: Vec<Entry> = read
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let is_dir = path.is_dir();
            (!name.starts_with('.') && (is_dir || is_audio(&path))).then_some(Entry { path, name, is_dir })
        })
        .collect();
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    entries
}

impl GillApp {
    pub(super) fn browser_panel(&mut self, ui: &mut egui::Ui) {
        let mut actions = Vec::new();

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

        if self.settings.sample_folders.is_empty() {
            ui.add_space(20.0);
            ui.label(egui::RichText::new("Add the folder where you keep your sample packs.").font(sans(13.0)).color(text_dim()));
            ui.add_space(8.0);

            if ui.button("Choose a folder…").clicked() {
                actions.push(Action::AddFolder);
            }
        } else {
            let rows = self.browser_rows();
            let filter = self.browser.filter.to_lowercase();
            let rows: Vec<_> =
                rows.into_iter().filter(|(_, e)| e.is_dir || filter.is_empty() || e.name.to_lowercase().contains(&filter)).collect();

            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
                for (depth, entry) in &rows[range] {
                    self.browser_row(ui, *depth, entry, &mut actions);
                }
            });
        }

        for action in actions {
            self.apply_browser(action, ui.ctx());
        }
    }

    /// The tree as rows (depth and entry), reading the folders that are open and not read yet.
    fn browser_rows(&mut self) -> Vec<(usize, Entry)> {
        let mut rows = Vec::new();
        let roots: Vec<PathBuf> = self.settings.sample_folders.clone();

        for root in roots {
            let name = root.file_name().map_or_else(|| root.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            rows.push((0, Entry { path: root.clone(), name, is_dir: true }));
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
            let is_dir = entry.is_dir;
            let path = entry.path.clone();
            rows.push((depth, entry));

            if is_dir {
                self.add_rows(&path, depth + 1, rows);
            }
        }
    }

    fn browser_row(&self, ui: &mut egui::Ui, depth: usize, entry: &Entry, actions: &mut Vec<Action>) {
        let (rect, response) = ui.allocate_exact_size(
            vec2(ui.available_width(), ROW_HEIGHT),
            if entry.is_dir { Sense::click() } else { Sense::click_and_drag() },
        );
        let painter = ui.painter();
        let selected = self.browser.selected.as_ref() == Some(&entry.path);
        let root = depth == 0;

        if selected {
            painter.rect_filled(rect, CornerRadius::same(4), accent_deep());
        } else if response.hovered() {
            painter.rect_filled(rect, CornerRadius::same(4), raised());
        }

        let x = rect.left() + 4.0 + depth as f32 * INDENT;
        let y = rect.center().y;

        if entry.is_dir {
            let open = self.browser.expanded.contains(&entry.path);
            let arrow = if open {
                vec![pos2(x, y - 3.0), pos2(x + 8.0, y - 3.0), pos2(x + 4.0, y + 3.0)]
            } else {
                vec![pos2(x + 1.0, y - 4.5), pos2(x + 7.0, y), pos2(x + 1.0, y + 4.5)]
            };
            painter.add(egui::Shape::convex_polygon(arrow, if root { accent() } else { text_dim() }, Stroke::NONE));
            let font = if root { sans_semibold(13.0) } else { sans_medium(13.0) };
            let width = ((rect.right() - x - 18.0) / 7.0).max(4.0) as usize;
            painter.text(pos2(x + 14.0, y), Align2::LEFT_CENTER, elide(&entry.name, width), font, text());

            if response.clicked() {
                actions.push(Action::Toggle(entry.path.clone()));
            }

            if root {
                let path = entry.path.clone();
                response.on_hover_text(entry.path.to_string_lossy()).context_menu(|ui| {
                    if ui.button("Remove from the browser").clicked() {
                        actions.push(Action::RemoveFolder(path.clone()));
                    }
                });
            }
        } else {
            painter.rect_filled(
                Rect::from_center_size(pos2(x + 4.0, y), vec2(4.0, 10.0)),
                CornerRadius::same(1),
                wave().gamma_multiply(0.6),
            );
            let width = ((rect.right() - x - 18.0) / 6.8).max(4.0) as usize;
            painter.text(
                pos2(x + 14.0, y),
                Align2::LEFT_CENTER,
                elide(&entry.name, width),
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
            response.on_hover_text("Click to hear it · drag it onto the rack or the playlist").context_menu(|ui| {
                if ui.button("Add to the channel rack").clicked() {
                    actions.push(Action::AddToRack(path.clone()));
                }
            });
        }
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
                    Some((last, sample)) if *last == path => {
                        let sample = sample.clone();
                        self.send(Command::PreviewSample(sample));
                    }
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
        }
    }

    /// Decodes a file to hear it, on a background thread.
    fn load_preview(&mut self, path: PathBuf, ctx: &egui::Context) {
        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let loaded = match gill_engine::load_sample(&path, rate) {
                Ok(sample) => Loaded::Preview { path, sample: Arc::new(sample) },
                Err(e) => Loaded::Failed { file, error: e.to_string() },
            };
            let _ = tx.send(loaded);
            ctx.request_repaint();
        });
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
