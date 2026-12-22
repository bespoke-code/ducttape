//! Draws the in-app Open and Save panels, modelled on those of macOS.
//!
//! macOS shows the system panels (see `native`). Elsewhere this panel takes
//! their place, so Linux needs no GTK or portal libraries: a sidebar of
//! places, a path menu with back and forward, a sortable Name, Date Modified,
//! Size and Kind list, and Cancel and the default button in the bottom-right
//! corner. [`FilePanel`] decides what the panel shows and does.
//!
//! Keys: Return chooses, Escape cancels, Up and Down move the highlight,
//! Control-L, `/` or `~` opens Go to Folder, and Control-H shows hidden files.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use egui::text::{LayoutJob, TextWrapping};
use egui::{Align2, Color32, Context, FontId, Key, Modifiers, RichText, Sense, Stroke};
use stitch_application::{path_name, FolderEntry, SortColumn};
use stitch_domain::SaveFormat;
use stitch_ui_core::{FileChoice, FilePanel, FilePanelMode, Highlight};

pub(crate) fn title(mode: FilePanelMode) -> &'static str {
    match mode {
        FilePanelMode::AddImages => "Add Images",
        FilePanelMode::OpenFolder => "Open Folder",
        FilePanelMode::SaveImage => "Export Image",
        FilePanelMode::SaveFolder => "Export All Images",
    }
}

fn default_button(mode: FilePanelMode) -> &'static str {
    match mode {
        FilePanelMode::AddImages => "Add",
        FilePanelMode::OpenFolder => "Open",
        FilePanelMode::SaveImage | FilePanelMode::SaveFolder => "Export",
    }
}

pub(crate) struct FileDialog {
    panel: FilePanel,
    /// The New Folder field, when it is open.
    new_folder: Option<String>,
    /// The Go to Folder field, when it is open.
    location: Option<String>,
    /// Selects the whole Go to Folder text once, so typing replaces it.
    select_location: bool,
}

const PANEL_SIZE: egui::Vec2 = egui::vec2(760.0, 470.0);
const SIDEBAR_WIDTH: f32 = 160.0;
const ROW_HEIGHT: f32 = 22.0;
const PATH_WIDTH: f32 = 220.0;
const SAVE_AS_WIDTH: f32 = 320.0;

impl FileDialog {
    pub(crate) fn new(panel: FilePanel) -> Self {
        Self {
            panel,
            new_folder: None,
            location: None,
            select_location: false,
        }
    }

    pub(crate) fn open(&mut self, mode: FilePanelMode, folder: Option<PathBuf>, file_name: String) {
        self.new_folder = None;
        self.location = None;
        self.panel.open(mode, folder, file_name);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.panel.is_open()
    }

    pub(crate) fn show(&mut self, ctx: &Context) -> Option<FileChoice> {
        if !self.panel.is_open() {
            return None;
        }
        self.panel.poll();
        self.panel_keys(ctx);

        let mut choice = None;
        let mut cancel = false;
        // A click outside the panel does not cancel it, as with a sheet.
        let escape = ctx.input(|input| input.key_pressed(Key::Escape));
        let response = egui::Modal::new(egui::Id::unique("file-panel")).show(ctx, |ui| {
            ui.set_width(PANEL_SIZE.x);
            ui.set_height(PANEL_SIZE.y);
            self.draw(ui, &mut choice, &mut cancel);
        });
        if (escape && response.should_close()) || cancel || choice.is_some() {
            self.panel.close();
        }
        choice
    }

    /// Keys of the whole panel. Escape first closes an open field, so it
    /// does not cancel the panel.
    fn panel_keys(&mut self, ctx: &Context) {
        let field_open = self.location.is_some() || self.new_folder.is_some();
        let typing = ctx.memory(|memory| memory.focused().is_some());
        let mut toggle_hidden = false;
        ctx.input_mut(|input| {
            if field_open && input.consume_key(Modifiers::NONE, Key::Escape) {
                self.location = None;
                self.new_folder = None;
            }
            toggle_hidden = input.consume_key(Modifiers::COMMAND, Key::H)
                || input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Period);
            if input.consume_key(Modifiers::COMMAND, Key::L)
                || input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::G)
            {
                self.location = Some(format!("{}/", self.panel.folder().display()));
                self.select_location = true;
            } else if !typing && self.location.is_none() {
                let start = input.events.iter().find_map(|event| match event {
                    egui::Event::Text(text) if text == "/" || text == "~" => Some(text.clone()),
                    _ => None,
                });
                if start.is_some() {
                    self.location = start;
                }
            }
        });
        if toggle_hidden {
            self.panel.toggle_hidden_files();
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui, choice: &mut Option<FileChoice>, cancel: &mut bool) {
        let saves_image = self.panel.mode() == FilePanelMode::SaveImage;
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(title(self.panel.mode())).strong());
        });
        if saves_image {
            self.save_as_row(ui);
        }
        ui.add_space(4.0);
        self.navigation_bar(ui);
        ui.add_space(4.0);

        let footer_height = if saves_image { 78.0 } else { 40.0 };
        let body_height = (ui.available_height() - footer_height).max(120.0);
        ui.horizontal(|ui| {
            ui.set_height(body_height);
            self.sidebar(ui, body_height);
            ui.separator();
            ui.vertical(|ui| {
                ui.set_height(body_height);
                self.file_list(ui, choice);
            });
        });

        ui.separator();
        if saves_image {
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - 200.0).max(0.0) / 2.0);
                ui.label("Format:");
                let mut format = self.panel.format();
                egui::ComboBox::from_id_salt("panel-format")
                    .width(120.0)
                    .selected_text(format.label())
                    .show_ui(ui, |ui| {
                        for choice in SaveFormat::ALL {
                            ui.selectable_value(&mut format, choice, choice.label());
                        }
                    });
                self.panel.set_format(format);
            });
            ui.add_space(2.0);
        }
        self.footer(ui, choice, cancel);
    }

    /// The Save As field, centered above the browser as in the macOS panel.
    fn save_as_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let label_width = 60.0;
            ui.add_space(((ui.available_width() - label_width - SAVE_AS_WIDTH) / 2.0).max(0.0));
            ui.label("Save As:");
            let mut name = self.panel.file_name().to_owned();
            let field = ui.add(egui::TextEdit::singleline(&mut name).desired_width(SAVE_AS_WIDTH));
            if field.changed() {
                self.panel.set_file_name(name);
            }
        });
    }

    fn navigation_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let arrow = |ui: &mut egui::Ui, enabled, symbol: &str, name: &str| {
                let button = egui::Button::new(symbol).min_size([26.0, 22.0].into());
                ui.add_enabled(enabled, button)
                    .on_hover_text(name)
                    .clicked()
            };
            if arrow(ui, self.panel.can_go_back(), "‹", "Back") {
                self.panel.go_back();
            }
            if arrow(ui, self.panel.can_go_forward(), "›", "Forward") {
                self.panel.go_forward();
            }

            if self.location.is_some() {
                self.location_field(ui);
            } else {
                let mut go_to = None;
                let current = self.panel.folder();
                egui::ComboBox::from_id_salt("panel-path")
                    .width(PATH_WIDTH)
                    .truncate()
                    .selected_text(path_name(current))
                    .show_ui(ui, |ui| {
                        for ancestor in current.ancestors() {
                            if ui
                                .selectable_label(ancestor == current, path_name(ancestor))
                                .clicked()
                            {
                                go_to = Some(ancestor.to_path_buf());
                            }
                        }
                    });
                if let Some(folder) = go_to {
                    self.panel.open_folder(folder);
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut search = self.panel.search().to_owned();
                let field = ui.add(
                    egui::TextEdit::singleline(&mut search)
                        .hint_text("Search")
                        .desired_width(170.0),
                );
                if field.changed() {
                    self.panel.set_search(search);
                }
            });
        });
    }

    /// The Go to Folder field. Return opens the typed path.
    fn location_field(&mut self, ui: &mut egui::Ui) {
        let Some(text) = self.location.as_mut() else {
            return;
        };
        let id = ui.make_persistent_id("panel-location");
        let field = ui.add(
            egui::TextEdit::singleline(text)
                .id(id)
                .hint_text("Go to Folder")
                .desired_width(PATH_WIDTH + 120.0),
        );
        if std::mem::take(&mut self.select_location) {
            if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                let all = egui::text::CCursorRange::select_all_str(text);
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), id);
            }
        }
        let submitted = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if !submitted {
            field.request_focus();
            return;
        }
        ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        self.panel.go_to(text);
        self.location = None;
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, height: f32) {
        let mut go_to = None;
        ui.vertical(|ui| {
            ui.set_width(SIDEBAR_WIDTH);
            ui.set_height(height);
            egui::ScrollArea::vertical()
                .id_salt("panel-sidebar")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let places = self.panel.places();
                    for (title, folders) in [
                        ("Favorites", &places.favorites),
                        ("Locations", &places.locations),
                    ] {
                        if folders.is_empty() {
                            continue;
                        }
                        ui.add_space(4.0);
                        ui.label(RichText::new(title).small().weak().strong());
                        for folder in folders {
                            let active = folder == self.panel.folder();
                            if sidebar_row(ui, &place_name(folder), active).clicked() {
                                go_to = Some(folder.clone());
                            }
                        }
                    }
                });
        });
        if let Some(folder) = go_to {
            self.panel.open_folder(folder);
        }
    }

    fn file_list(&mut self, ui: &mut egui::Ui, choice: &mut Option<FileChoice>) {
        if let Some(error) = self.panel.error() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let widths = column_widths(ui.available_width());
        self.header(ui, widths);
        self.arrow_keys(ui);

        let mut clicked = None;
        let mut activated = None;
        let scroll_to = self.panel.take_scroll_to();
        let rows = self.panel.rows();
        egui::ScrollArea::vertical()
            .id_salt("panel-list")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
                for row in range {
                    let entry = rows[row];
                    let response = entry_row(
                        ui,
                        entry,
                        self.panel.utc_offset(),
                        self.panel.is_highlighted(entry),
                        row % 2 == 1,
                        widths,
                    );
                    if scroll_to == Some(row) {
                        response.scroll_to_me(None);
                    }
                    if response.double_clicked() {
                        activated = Some(row);
                    } else if response.clicked() {
                        clicked = Some(row);
                    }
                }
                if rows.is_empty() && !self.panel.is_loading() && self.panel.error().is_none() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.weak(if self.panel.search().trim().is_empty() {
                            "This folder is empty."
                        } else {
                            "No matching items."
                        });
                    });
                }
            });

        if let Some(row) = activated {
            *choice = self.panel.activate(row);
        } else if let Some(row) = clicked {
            let modifiers = ui.input(|input| input.modifiers);
            let how = if modifiers.command {
                Highlight::Toggle
            } else if modifiers.shift {
                Highlight::Extend
            } else {
                Highlight::Only
            };
            self.panel.highlight(row, how);
        }
    }

    /// Up and Down move the highlight while no text field has the keyboard
    /// focus.
    fn arrow_keys(&mut self, ui: &mut egui::Ui) {
        if ui.memory(|memory| memory.focused().is_some()) {
            return;
        }
        let (down, up) = ui.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
            )
        });
        if down {
            self.panel.move_highlight(1);
        } else if up {
            self.panel.move_highlight(-1);
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, widths: [f32; 4]) {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
        let mut x = rect.left();
        for (column, label, width) in [
            (SortColumn::Name, "Name", widths[0]),
            (SortColumn::Modified, "Date Modified", widths[1]),
            (SortColumn::Size, "Size", widths[2]),
            (SortColumn::Kind, "Kind", widths[3]),
        ] {
            let cell =
                egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width, ROW_HEIGHT));
            let response = ui.interact(
                cell,
                ui.scope_id().with(("panel-sort", label)),
                Sense::click(),
            );
            if response.clicked() {
                self.panel.sort_by(column);
            }
            let (sorted, ascending) = self.panel.sort();
            let color = ui.visuals().weak_text_color();
            let title = ui.painter().text(
                egui::pos2(cell.left() + 8.0, cell.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(11.5),
                color,
            );
            if sorted == column {
                // A painted chevron, so it does not depend on the font.
                let center = egui::pos2(title.right() + 9.0, cell.center().y);
                let tip = if ascending { -2.0 } else { 2.0 };
                ui.painter().line(
                    vec![
                        center + egui::vec2(-3.5, -tip),
                        center + egui::vec2(0.0, tip),
                        center + egui::vec2(3.5, -tip),
                    ],
                    Stroke::new(1.3, color),
                );
            }
            if x > rect.left() {
                ui.painter().vline(
                    x,
                    cell.y_range().shrink(4.0),
                    Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                );
            }
            x += width;
        }
        ui.painter().hline(
            rect.x_range(),
            rect.bottom(),
            Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        );
    }

    fn footer(&mut self, ui: &mut egui::Ui, choice: &mut Option<FileChoice>, cancel: &mut bool) {
        ui.horizontal(|ui| {
            if self.panel.mode().saves() {
                self.new_folder_controls(ui);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let button = default_button(self.panel.mode());
                let primary = egui::Button::new(RichText::new(button).color(Color32::WHITE))
                    .fill(crate::style::ACCENT)
                    .min_size([82.0, 24.0].into());
                let clicked = ui.add_enabled(self.panel.can_confirm(), primary).clicked();
                let enter = self.new_folder.is_none()
                    && self.location.is_none()
                    && ui.input(|input| input.key_pressed(Key::Enter));
                if clicked || enter {
                    *choice = self.panel.confirm();
                }
                if ui
                    .add(egui::Button::new("Cancel").min_size([82.0, 24.0].into()))
                    .clicked()
                {
                    *cancel = true;
                }
            });
        });
    }

    fn new_folder_controls(&mut self, ui: &mut egui::Ui) {
        let Some(name) = self.new_folder.as_mut() else {
            if ui.button("New Folder").clicked() {
                self.new_folder = Some("untitled folder".to_owned());
            }
            return;
        };
        let field = ui.add(egui::TextEdit::singleline(name).desired_width(160.0));
        let submitted = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if submitted {
            // Return creates the folder and does not also export.
            ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        }
        if ui.button("Create").clicked() || submitted {
            self.panel.create_folder(name);
            self.new_folder = None;
        } else if ui.button("Cancel").clicked() {
            self.new_folder = None;
        } else {
            field.request_focus();
        }
    }
}

fn place_name(folder: &Path) -> String {
    if folder.parent().is_none() {
        "Computer".to_owned()
    } else {
        path_name(folder)
    }
}

fn elided(
    painter: &egui::Painter,
    text: String,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text, font, color);
    job.wrap = TextWrapping::truncate_at_width(width);
    painter.layout_job(job)
}

fn column_widths(total: f32) -> [f32; 4] {
    let date = 150.0;
    let size = 80.0;
    let kind = 100.0;
    [(total - date - size - kind).max(140.0), date, size, kind]
}

fn sidebar_row(ui: &mut egui::Ui, name: &str, active: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let visuals = ui.visuals();
    if active {
        ui.painter()
            .rect_filled(rect, 5.0, visuals.widgets.active.weak_bg_fill);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, 5.0, visuals.widgets.hovered.weak_bg_fill);
    }
    draw_file_icon(
        ui.painter(),
        egui::pos2(rect.left() + 13.0, rect.center().y),
        true,
    );
    let galley = elided(
        ui.painter(),
        name.to_owned(),
        FontId::proportional(13.0),
        visuals.text_color(),
        rect.width() - 34.0,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 28.0, rect.center().y - galley.size().y / 2.0),
        galley,
        visuals.text_color(),
    );
    response
}

fn entry_row(
    ui: &mut egui::Ui,
    entry: &FolderEntry,
    utc_offset: i64,
    selected: bool,
    striped: bool,
    widths: [f32; 4],
) -> egui::Response {
    let sense = if entry.choosable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), sense);
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 5.0, visuals.selection.bg_fill);
    } else if striped {
        painter.rect_filled(rect, 0.0, visuals.faint_bg_color);
    }
    let color = if selected {
        Color32::WHITE
    } else if entry.choosable {
        visuals.text_color()
    } else {
        visuals.weak_text_color().gamma_multiply(0.7)
    };
    let secondary = if selected {
        Color32::WHITE
    } else {
        visuals.weak_text_color()
    };
    draw_file_icon(
        &painter,
        egui::pos2(rect.left() + 14.0, rect.center().y),
        entry.item.is_folder,
    );

    let font = FontId::proportional(13.0);
    let mut x = rect.left();
    let cells = [
        (entry.name.clone(), color, widths[0], 28.0),
        (
            entry
                .item
                .modified
                .map(|time| format_date(time, utc_offset))
                .unwrap_or_else(|| "--".to_owned()),
            secondary,
            widths[1],
            8.0,
        ),
        (
            if entry.item.is_folder {
                "--".to_owned()
            } else {
                format_size(entry.item.size)
            },
            secondary,
            widths[2],
            8.0,
        ),
        (entry.kind.clone(), secondary, widths[3], 8.0),
    ];
    for (text, color, width, inset) in cells {
        let cell =
            egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width, ROW_HEIGHT));
        let galley = elided(&painter, text, font.clone(), color, width - inset - 6.0);
        painter.galley(
            egui::pos2(cell.left() + inset, cell.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        x += width;
    }
    response
}

/// Finder-style decimal size, such as "10.2 MB".
fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

fn format_date(time: SystemTime, utc_offset: i64) -> String {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => format_local_seconds(duration.as_secs() as i64 + utc_offset),
        Err(_) => "--".to_owned(),
    }
}

/// Formats seconds since the epoch, already shifted to local time, the way
/// Finder lists dates: "18 Nov 2026 at 12:24".
fn format_local_seconds(seconds: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{day} {} {year} at {:02}:{:02}",
        MONTHS[(month - 1) as usize],
        of_day / 3600,
        (of_day % 3600) / 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (H. Hinnant's method).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Draws a small folder or photo icon so rows look like a file browser.
fn draw_file_icon(painter: &egui::Painter, center: egui::Pos2, is_dir: bool) {
    if is_dir {
        let tab = egui::Rect::from_min_size(center + egui::vec2(-7.0, -6.0), egui::vec2(6.0, 3.0));
        let body =
            egui::Rect::from_min_size(center + egui::vec2(-7.0, -4.0), egui::vec2(14.0, 10.0));
        painter.rect_filled(tab, 1.0, Color32::from_rgb(84, 170, 240));
        painter.rect_filled(body, 2.0, Color32::from_rgb(110, 188, 248));
    } else {
        let frame = egui::Rect::from_center_size(center, egui::vec2(12.0, 15.0));
        painter.rect_filled(frame, 1.5, Color32::from_rgb(246, 246, 246));
        painter.rect_stroke(
            frame,
            1.5,
            Stroke::new(1.0_f32, Color32::from_rgb(170, 170, 170)),
            egui::StrokeKind::Inside,
        );
        let photo = frame.shrink(2.5);
        painter.add(egui::Shape::convex_polygon(
            vec![
                photo.left_bottom(),
                photo.left_bottom() + egui::vec2(3.0, -4.0),
                photo.right_bottom(),
            ],
            Color32::from_rgb(90, 160, 110),
            Stroke::NONE,
        ));
        painter.circle_filled(
            photo.right_top() + egui::vec2(-2.0, 2.0),
            1.4,
            Color32::from_rgb(240, 190, 60),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_dates_read_like_finder() {
        assert_eq!(format_size(512), "512 bytes");
        assert_eq!(format_size(10_153_071), "10 MB");
        assert_eq!(format_size(2_500_000), "2.5 MB");
        assert_eq!(
            format_date(SystemTime::UNIX_EPOCH, 5400),
            "1 Jan 1970 at 01:30"
        );
        assert_eq!(format_local_seconds(1_795_609_440), "25 Nov 2026 at 12:24");
    }
}
