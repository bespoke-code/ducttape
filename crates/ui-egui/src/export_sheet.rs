//! The Export sheet of a film roll and the sheet that asks before files are
//! replaced.

use std::path::{Path, PathBuf};

use egui::{
    vec2, Align, Color32, Context, Frame, Key, Layout, Margin, Modifiers, RichText, ScrollArea,
    Sense, Slider, Stroke, StrokeKind, TextEdit, Ui,
};
use stitch_domain::ImageLocator;
use stitch_domain::{SaveFormat, DEFAULT_JPEG_QUALITY, JPEG_QUALITIES};
use stitch_ui_core::{ExportEntry, Workbench};

use crate::sheet::{self, sheet};
use crate::widgets::{form_row_sized, wide_segmented, SEGMENTED_HEIGHT};

const SHEET_WIDTH: f32 = 430.0;
const LABEL_WIDTH: f32 = 64.0;
const FILE_LIST_HEIGHT: f32 = 150.0;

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
            Self::Folder(path) => ImageLocator::from(path.as_path()).display_name(),
        }
    }

    fn path_in(&self, home: Option<&Path>) -> Option<PathBuf> {
        match self {
            Self::Desktop => home.map(|home| home.join("Desktop")),
            Self::Documents => home.map(|home| home.join("Documents")),
            Self::Pictures => home.map(|home| home.join("Pictures")),
            Self::Folder(path) => Some(path.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportSheetAction {
    ChooseFolder,
    Export(RollExport),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RollExport {
    pub(crate) folder: PathBuf,
    pub(crate) format: SaveFormat,
    pub(crate) quality: u8,
    /// Without it, an alert asks before files are replaced.
    pub(crate) replace: bool,
}

pub(crate) struct ExportSheet {
    home: Option<PathBuf>,
    open: bool,
    format: SaveFormat,
    quality: u8,
    location: Location,
    chosen_folder: Option<PathBuf>,
    /// The last export, until its files are known to be new.
    started: Option<RollExport>,
    alert: Option<(ReplaceAlert, RollExport)>,
}

impl ExportSheet {
    pub(crate) fn new(home: Option<PathBuf>) -> Self {
        Self {
            home,
            open: false,
            format: SaveFormat::Jpeg,
            quality: DEFAULT_JPEG_QUALITY,
            location: Location::Pictures,
            chosen_folder: None,
            started: None,
            alert: None,
        }
    }

    pub(crate) fn open(&mut self) {
        self.open = true;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open || self.alert.is_some()
    }

    pub(crate) fn set_folder(&mut self, folder: PathBuf) {
        self.chosen_folder = Some(folder.clone());
        self.location = Location::Folder(folder);
    }

    /// Asks if the last export replaces `files`, which are in its folder.
    pub(crate) fn ask_to_replace(&mut self, folder_name: String, files: Vec<String>) {
        if let Some(export) = self.started.take() {
            self.alert = Some((ReplaceAlert { folder_name, files }, export));
        }
    }

    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        workbench: &Workbench,
    ) -> Option<ExportSheetAction> {
        let idle = !workbench.is_busy();
        if let Some((alert, export)) = self.alert.take() {
            match alert.show(ctx) {
                Some(true) if idle => {
                    return Some(ExportSheetAction::Export(RollExport {
                        replace: true,
                        ..export
                    }));
                }
                Some(_) => self.open = true,
                None => self.alert = Some((alert, export)),
            }
        }
        if !self.open {
            return None;
        }
        let entries = workbench.export_plan(self.format.extension());
        let parent = self.location.path_in(self.home.as_deref());
        let can_export = idle && parent.is_some() && entries.iter().any(|entry| entry.ready);

        let response = sheet(ctx, "export-sheet", SHEET_WIDTH, |ui| {
            self.draw(
                ui,
                workbench.roll_name(),
                &workbench.roll_folder_name(),
                &entries,
                can_export,
            )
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
            let export = RollExport {
                folder: workbench.export_folder(&parent),
                format: self.format,
                quality: self.quality,
                replace: false,
            };
            self.started = Some(export.clone());
            return Some(ExportSheetAction::Export(export));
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
        sheet::title(ui, &format!("Export “{roll_name}”"));

        form_row(ui, "Folder", |ui| {
            let mut name = folder_name;
            ui.add_enabled(
                false,
                TextEdit::singleline(&mut name).desired_width(f32::INFINITY),
            );
        });
        let choose = form_row(ui, "Where", |ui| self.where_pop_up_button(ui));
        let format_row = vec2(LABEL_WIDTH, SEGMENTED_HEIGHT);
        form_row_sized(ui, "Format", format_row, |ui| {
            let formats = FORMATS.map(|format| (format, format.label()));
            wide_segmented(ui, &mut self.format, &formats);
        });
        if self.format == SaveFormat::Jpeg {
            form_row(ui, "Quality", |ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 56.0).max(80.0);
                ui.add(Slider::new(&mut self.quality, JPEG_QUALITIES));
            });
        }

        ui.add_space(8.0);
        file_list(ui, folder_name, |ui, weak| {
            for entry in entries {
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
                file_row(ui, name, |ui| {
                    ui.label(source.color(weak).small());
                });
            }
        });
        ui.add_space(12.0);

        let (cancel, export) = ui
            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                let export = ui
                    .add_enabled(can_export, sheet::default_button("Export"))
                    .clicked();
                let cancel = ui.add(sheet::button("Cancel")).clicked();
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
}

fn form_row<R>(ui: &mut Ui, label: &str, content: impl FnOnce(&mut Ui) -> R) -> R {
    let height = ui.spacing().interact_size.y;
    form_row_sized(ui, label, vec2(LABEL_WIDTH, height), content)
}

/// The files in the export folder. `rows` gets the color of weak text.
fn file_list(ui: &mut Ui, folder_name: &str, rows: impl FnOnce(&mut Ui, Color32)) {
    let weak = ui.visuals().weak_text_color();
    let fill = ui.visuals().extreme_bg_color;
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(sheet::GROUP_RADIUS)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .max_height(FILE_LIST_HEIGHT)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        folder_icon(ui, weak);
                        ui.label(RichText::new(folder_name).strong());
                    });
                    rows(ui, weak);
                });
        });
}

fn file_row(ui: &mut Ui, name: RichText, trailing: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.add_space(22.0);
        ui.label(name);
        ui.with_layout(Layout::right_to_left(Align::Center), trailing);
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

pub(crate) struct ReplaceAlert {
    pub(crate) folder_name: String,
    pub(crate) files: Vec<String>,
}

impl ReplaceAlert {
    fn title(&self) -> String {
        match self.files.as_slice() {
            [file] => format!("Replace “{file}” in “{}”?", self.folder_name),
            files => format!("Replace {} files in “{}”?", files.len(), self.folder_name),
        }
    }

    /// `Some(true)` replaces the files, `Some(false)` cancels the export.
    pub(crate) fn show(&self, ctx: &Context) -> Option<bool> {
        let response = sheet(ctx, "replace-alert", SHEET_WIDTH, |ui| {
            sheet::title(ui, &self.title());
            file_list(ui, &self.folder_name, |ui, _| {
                for file in &self.files {
                    file_row(ui, RichText::new(file), |_| {});
                }
            });
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let replace = ui.add(sheet::destructive_button("Replace")).clicked();
                let cancel = ui.add(sheet::button("Cancel")).clicked();
                (cancel, replace)
            })
            .inner
        });
        let (mut cancel, replace) = response.inner;
        if response.is_top_modal && !response.any_popup_open {
            // Return does nothing, so nobody replaces files by habit.
            cancel |= ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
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
    use crate::widgets::tests::{assert_level, form_rows};

    #[test]
    fn standard_places_resolve_in_home() {
        let home = Path::new("/home/ada");
        assert_eq!(
            Location::Desktop.path_in(Some(home)),
            Some(home.join("Desktop"))
        );
        assert_eq!(
            Location::Documents.path_in(Some(home)),
            Some(home.join("Documents"))
        );
        assert_eq!(
            Location::Pictures.path_in(Some(home)),
            Some(home.join("Pictures"))
        );
    }

    #[test]
    fn chosen_folder_ignores_home() {
        let folder = PathBuf::from("/Volumes/Scans");
        let location = Location::Folder(folder.clone());
        assert_eq!(
            location.path_in(Some(Path::new("/home/ada"))),
            Some(folder.clone())
        );
        assert_eq!(location.path_in(None), Some(folder));
        assert_eq!(Location::Desktop.path_in(None), None);
        assert_eq!(location.label(), "Scans");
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
        let sheet = ExportSheet::new(None);
        assert!(!sheet.is_open());
        assert_eq!(sheet.format, SaveFormat::Jpeg);
        assert_eq!(sheet.quality, 95);
    }

    #[test]
    fn chosen_folder_becomes_location() {
        let mut sheet = ExportSheet::new(None);
        sheet.set_folder(PathBuf::from("/tmp/out"));
        assert_eq!(sheet.location, Location::Folder(PathBuf::from("/tmp/out")));
        assert_eq!(sheet.chosen_folder, Some(PathBuf::from("/tmp/out")));
    }

    #[test]
    fn every_label_is_level_with_its_control() {
        let mut sheet = ExportSheet::new(Some(PathBuf::from("/home/ada")));
        sheet.open();
        let rows = form_rows(LABEL_WIDTH, |ui| {
            sheet.show(ui.ctx(), &Workbench::new());
        });
        assert_eq!(rows.len(), 4);
        assert_level(&rows);
    }

    #[test]
    fn replace_alert_title_counts_files() {
        let title = |files: &[&str]| {
            let alert = ReplaceAlert {
                folder_name: "Roll 12".to_owned(),
                files: files.iter().map(|file| (*file).to_owned()).collect(),
            };
            alert.title()
        };
        assert_eq!(
            title(&["FSC_001.jpg"]),
            "Replace “FSC_001.jpg” in “Roll 12”?"
        );
        assert_eq!(title(&["a", "b"]), "Replace 2 files in “Roll 12”?");
    }
}
