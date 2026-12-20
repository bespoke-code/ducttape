//! The Export sheet of a film roll and the alert that asks before files are replaced.

use std::path::{Path, PathBuf};

use egui::{
    vec2, Align, Align2, Button, Color32, Context, CornerRadius, Frame, Id, Key, Layout, Margin,
    Modal, Modifiers, RichText, ScrollArea, Sense, Slider, Stroke, StrokeKind, TextEdit, Ui,
};
use stitch_domain::DEFAULT_JPEG_QUALITY;
use stitch_ui_core::ExportEntry;

use crate::dialog::SaveFormat;

const SHEET_WIDTH: f32 = 470.0;
const SHEET_MARGIN: i8 = 20;
/// Sheets drop from the bottom edge of the toolbar.
const SHEET_TOP: f32 = if cfg!(target_os = "macos") {
    52.0
} else {
    44.0
};
const LABEL_WIDTH: f32 = 64.0;
const FILE_LIST_HEIGHT: f32 = 150.0;
const BUTTON_SIZE: egui::Vec2 = vec2(84.0, 24.0);
const ALERT_WIDTH: f32 = 300.0;

pub(crate) const FORMATS: [SaveFormat; 3] = [SaveFormat::Jpeg, SaveFormat::Tiff, SaveFormat::Png];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Location {
    Desktop,
    Documents,
    Pictures,
    Folder(PathBuf),
}

impl Location {
    const PLACES: [Self; 3] = [Self::Desktop, Self::Documents, Self::Pictures];

    fn label(&self) -> String {
        match self {
            Self::Desktop => "Desktop".to_owned(),
            Self::Documents => "Documents".to_owned(),
            Self::Pictures => "Pictures".to_owned(),
            Self::Folder(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
        }
    }

    fn path_in(&self, home: &Path) -> PathBuf {
        match self {
            Self::Desktop => home.join("Desktop"),
            Self::Documents => home.join("Documents"),
            Self::Pictures => home.join("Pictures"),
            Self::Folder(path) => path.clone(),
        }
    }

    fn path(&self) -> Option<PathBuf> {
        match self {
            Self::Folder(path) => Some(path.clone()),
            _ => std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| self.path_in(Path::new(&home))),
        }
    }
}

fn export_folder(parent: &Path, folder_name: &str) -> PathBuf {
    parent.join(folder_name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportSheetAction {
    ChooseFolder,
    Export {
        folder: PathBuf,
        format: SaveFormat,
        quality: u8,
    },
}

pub(crate) struct ExportSheet {
    open: bool,
    format: SaveFormat,
    quality: u8,
    location: Location,
    chosen_folder: Option<PathBuf>,
}

impl ExportSheet {
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            format: SaveFormat::Jpeg,
            quality: DEFAULT_JPEG_QUALITY,
            location: Location::Pictures,
            chosen_folder: None,
        }
    }

    pub(crate) fn open(&mut self) {
        self.open = true;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn set_folder(&mut self, folder: PathBuf) {
        self.chosen_folder = Some(folder.clone());
        self.location = Location::Folder(folder);
    }

    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        roll_name: &str,
        folder_name: &str,
        plan: &dyn Fn(&str) -> Vec<ExportEntry>,
    ) -> Option<ExportSheetAction> {
        if !self.open {
            return None;
        }
        let entries = plan(self.format.extension());
        let parent = self.location.path();
        let can_export = parent.is_some() && entries.iter().any(|entry| entry.ready);

        let area = Modal::default_area(Id::unique("export-sheet"))
            .anchor(Align2::CENTER_TOP, vec2(0.0, SHEET_TOP));
        let frame = Frame::popup(&ctx.global_style())
            .corner_radius(CornerRadius {
                nw: 0,
                ne: 0,
                sw: 10,
                se: 10,
            })
            .inner_margin(Margin::same(SHEET_MARGIN));
        let response = Modal::new(Id::unique("export-sheet"))
            .area(area)
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(SHEET_WIDTH - 2.0 * f32::from(SHEET_MARGIN));
                self.draw(ui, roll_name, folder_name, &entries, can_export)
            });
        let (mut cancel, mut export, choose) = response.inner;

        let keys_free = response.is_top_modal
            && !response.any_popup_open
            && ctx.memory(|memory| memory.focused().is_none());
        if keys_free {
            cancel |= ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
            export |=
                can_export && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        }

        if choose {
            return Some(ExportSheetAction::ChooseFolder);
        }
        if cancel {
            self.open = false;
            return None;
        }
        if export {
            let parent = parent?;
            self.open = false;
            return Some(ExportSheetAction::Export {
                folder: export_folder(&parent, folder_name),
                format: self.format,
                quality: self.quality,
            });
        }
        None
    }

    fn draw(
        &mut self,
        ui: &mut Ui,
        roll_name: &str,
        folder_name: &str,
        entries: &[ExportEntry],
        can_export: bool,
    ) -> (bool, bool, bool) {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(format!("Export “{roll_name}”")).strong());
        });
        ui.add_space(12.0);

        form_row(ui, "Folder", |ui| {
            let mut name = folder_name;
            ui.add_enabled(
                false,
                TextEdit::singleline(&mut name).desired_width(f32::INFINITY),
            );
        });
        let choose = form_row(ui, "Where", |ui| self.where_pop_up_button(ui));
        form_row(ui, "Format", |ui| self.format_segmented_control(ui));
        if self.format == SaveFormat::Jpeg {
            form_row(ui, "Quality", |ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 56.0).max(80.0);
                ui.add(Slider::new(&mut self.quality, 1..=100));
            });
        }

        ui.add_space(8.0);
        file_list(ui, folder_name, entries);
        ui.add_space(12.0);

        let (cancel, export) = ui
            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                let export = ui
                    .add_enabled(can_export, prominent_button("Export"))
                    .clicked();
                let cancel = ui
                    .add(Button::new("Cancel").min_size(BUTTON_SIZE))
                    .clicked();
                (cancel, export)
            })
            .inner;
        (cancel, export, choose)
    }

    fn where_pop_up_button(&mut self, ui: &mut Ui) -> bool {
        let mut choose = false;
        egui::ComboBox::from_id_salt("export-where")
            .width(ui.available_width())
            .selected_text(self.location.label())
            .show_ui(ui, |ui| {
                let chosen = self.chosen_folder.clone().map(Location::Folder);
                for place in Location::PLACES.into_iter().chain(chosen) {
                    let label = place.label();
                    ui.selectable_value(&mut self.location, place, label);
                }
                ui.separator();
                choose = ui.selectable_label(false, "Choose a Folder…").clicked();
            });
        choose
    }

    fn format_segmented_control(&mut self, ui: &mut Ui) {
        let palette = crate::style::palette(ui.visuals());
        Frame::new()
            .fill(palette.control)
            .corner_radius(7)
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let width = (ui.available_width() - 4.0) / FORMATS.len() as f32;
                ui.horizontal(|ui| {
                    for format in FORMATS {
                        let selected = self.format == format;
                        let button = Button::new(RichText::new(format.label()).size(12.0))
                            .fill(if selected {
                                palette.segment
                            } else {
                                Color32::TRANSPARENT
                            })
                            .corner_radius(5);
                        if ui.add_sized([width, 20.0], button).clicked() {
                            self.format = format;
                        }
                    }
                });
            });
    }
}

fn form_row<R>(ui: &mut Ui, label: &str, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let height = ui.spacing().interact_size.y;
        ui.allocate_ui_with_layout(
            vec2(LABEL_WIDTH, height),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.set_min_width(LABEL_WIDTH);
                ui.label(RichText::new(label).size(12.0).weak());
            },
        );
        content(ui)
    })
    .inner
}

fn file_list(ui: &mut Ui, folder_name: &str, entries: &[ExportEntry]) {
    let weak = ui.visuals().weak_text_color();
    let fill = ui.visuals().extreme_bg_color;
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(6)
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .max_height(FILE_LIST_HEIGHT)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        folder_icon(ui, weak);
                        ui.label(RichText::new(folder_name).strong());
                    });
                    for entry in entries {
                        ui.horizontal(|ui| {
                            ui.add_space(22.0);
                            let (name, source) = if entry.ready {
                                (
                                    RichText::new(&entry.file_name),
                                    RichText::new(&entry.source),
                                )
                            } else {
                                (
                                    RichText::new(&entry.file_name).color(weak.gamma_multiply(0.7)),
                                    RichText::new("Not stitched · skipped"),
                                )
                            };
                            ui.label(name);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(source.color(weak).small());
                            });
                        });
                    }
                });
        });
}

fn folder_icon(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 12.0), Sense::hover());
    let tab = egui::Rect::from_min_size(rect.min, vec2(7.0, 3.0));
    let body = egui::Rect::from_min_max(rect.min + vec2(0.0, 2.0), rect.max);
    let painter = ui.painter();
    painter.rect_filled(tab, 1, color);
    painter.rect_stroke(body, 2, Stroke::new(1.2, color), StrokeKind::Inside);
}

fn prominent_button(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(Color32::WHITE))
        .fill(crate::style::ACCENT)
        .min_size(BUTTON_SIZE)
}

fn destructive_button(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(Color32::WHITE))
        .fill(Color32::from_rgb(255, 59, 48))
        .min_size(BUTTON_SIZE)
}

pub(crate) struct ReplaceAlert {
    folder_name: String,
    files: Vec<String>,
}

impl ReplaceAlert {
    pub(crate) fn new(folder_name: String, files: Vec<String>) -> Self {
        Self { folder_name, files }
    }

    fn title(&self) -> String {
        match self.files.as_slice() {
            [file] => format!("Replace “{file}” in “{}”?", self.folder_name),
            files => format!("Replace {} files in “{}”?", files.len(), self.folder_name),
        }
    }

    /// `Some(true)` replaces the files, `Some(false)` cancels the export.
    pub(crate) fn show(&mut self, ctx: &Context) -> Option<bool> {
        let response = Modal::new(Id::unique("replace-alert")).show(ctx, |ui| {
            ui.set_width(ALERT_WIDTH);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(self.title()).strong());
            });
            if self.files.len() > 1 {
                ui.add_space(8.0);
                let weak = ui.visuals().weak_text_color();
                ScrollArea::vertical()
                    .max_height(96.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for file in &self.files {
                            ui.label(RichText::new(file).color(weak).small());
                        }
                    });
            }
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let replace = ui.add(destructive_button("Replace")).clicked();
                let cancel = ui
                    .add(Button::new("Cancel").min_size(BUTTON_SIZE))
                    .clicked();
                (cancel, replace)
            })
            .inner
        });
        let (mut cancel, replace) = response.inner;
        if response.is_top_modal && !response.any_popup_open {
            cancel |= ctx.input_mut(|input| {
                input.consume_key(Modifiers::NONE, Key::Escape)
                    || input.consume_key(Modifiers::NONE, Key::Enter)
            });
        }
        if replace {
            Some(true)
        } else if cancel {
            Some(false)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_places_resolve_in_home() {
        let home = Path::new("/home/ada");
        assert_eq!(Location::Desktop.path_in(home), home.join("Desktop"));
        assert_eq!(Location::Documents.path_in(home), home.join("Documents"));
        assert_eq!(Location::Pictures.path_in(home), home.join("Pictures"));
    }

    #[test]
    fn chosen_folder_ignores_home() {
        let folder = PathBuf::from("/Volumes/Scans");
        let location = Location::Folder(folder.clone());
        assert_eq!(location.path_in(Path::new("/home/ada")), folder);
        assert_eq!(location.path(), Some(folder));
        assert_eq!(location.label(), "Scans");
    }

    #[test]
    fn export_folder_is_roll_folder_in_parent() {
        assert_eq!(
            export_folder(Path::new("/home/ada/Pictures"), "Roll 12"),
            PathBuf::from("/home/ada/Pictures/Roll 12")
        );
    }

    #[test]
    fn formats_are_jpeg_tiff_png() {
        assert_eq!(
            FORMATS,
            [SaveFormat::Jpeg, SaveFormat::Tiff, SaveFormat::Png]
        );
        let labels: Vec<_> = FORMATS.iter().map(|format| format.label()).collect();
        assert_eq!(labels, ["JPEG", "TIFF", "PNG"]);
    }

    #[test]
    fn new_sheet_defaults_to_jpeg_95() {
        let sheet = ExportSheet::new();
        assert!(!sheet.is_open());
        assert_eq!(sheet.format, SaveFormat::Jpeg);
        assert_eq!(sheet.quality, 95);
    }

    #[test]
    fn chosen_folder_becomes_location() {
        let mut sheet = ExportSheet::new();
        sheet.set_folder(PathBuf::from("/tmp/out"));
        assert_eq!(sheet.location, Location::Folder(PathBuf::from("/tmp/out")));
        assert_eq!(sheet.chosen_folder, Some(PathBuf::from("/tmp/out")));
    }

    #[test]
    fn replace_alert_title_counts_files() {
        let one = ReplaceAlert::new("Roll 12".into(), vec!["FSC_001.jpg".into()]);
        assert_eq!(one.title(), "Replace “FSC_001.jpg” in “Roll 12”?");
        let many = ReplaceAlert::new("Roll 12".into(), vec!["a".into(), "b".into()]);
        assert_eq!(many.title(), "Replace 2 files in “Roll 12”?");
    }
}
