//! The inspector: Adjust, Info and Stitch tabs.

use eframe::egui;
use stitch_application::orientation;
use stitch_domain::{
    EditSettings, PanoramaId, PhotoMetadata, StitchOptions, ToneChannel, TonePoint, BLACK_RANGE,
    CONTRAST_RANGE, EXPOSURE_RANGE, GAMMA_RANGE, WHITE_RANGE,
};
use stitch_ui_core::{StitchState, Workbench};

use crate::command::Command;
use crate::curve_editor::curve_editor;
use crate::histogram::draw_histogram;
use crate::icons::{self, Icon};
use crate::widgets::{
    centered, disclosure, flip_buttons, form_row, prominent, rotate_buttons, rule, secondary,
    segmented, slider_row,
};

/// What a click in the preview picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picker {
    FilmBase,
    Tone(TonePoint),
}

/// Smallest useful adjustment for each tone control.
const EXPOSURE_STEP: f64 = 0.01;

const CONTRAST_STEP: f64 = 0.005;

const LEVEL_STEP: f64 = 0.001;

const GAMMA_STEP: f64 = 0.001;

/// Tabs of the inspector, as a segmented control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InspectorTab {
    Adjust,
    Info,
    Stitch,
}

/// What the user does in the inspector.
pub(crate) enum InspectorAction {
    Edit(EditSettings),
    EditAll(EditSettings),
    Describe(PhotoMetadata),
    DescribeAll(PhotoMetadata),
    Pick(Option<Picker>),
    Rename(PanoramaId, String),
    SetOptions(StitchOptions),
    Run(Command),
}

/// What the inspector needs to know of the app.
pub(crate) struct InspectorView<'a> {
    pub(crate) workbench: &'a Workbench,
    pub(crate) picker: Option<Picker>,
    /// The commands that can run now.
    pub(crate) enabled: &'a [Command],
}

/// What the inspector shows. The edits themselves are in the workbench.
pub(crate) struct Inspector {
    pub(crate) visible: bool,
    pub(crate) tab: InspectorTab,
    /// Scrolls to the levels and opens them in the next frame.
    pub(crate) levels_open: bool,
    level_channel: ToneChannel,
    /// The point of the curve that the user drags.
    curve_drag: Option<usize>,
    /// The stitch options as entered, before Apply.
    options: StitchOptions,
    /// Settings ▸ Advanced: show stitch diagnostics and tuning. Off by
    /// default; the details always go to the log.
    pub(crate) stitching_details: bool,
}

impl Inspector {
    pub(crate) fn new() -> Self {
        Self {
            visible: true,
            tab: InspectorTab::Adjust,
            levels_open: false,
            level_channel: ToneChannel::Red,
            curve_drag: None,
            options: StitchOptions::default(),
            stitching_details: std::env::var_os("DUCTTAPE_STITCHING_DETAILS").is_some(),
        }
    }
}

fn metadata_field(ui: &mut egui::Ui, label: &str, hint: &str, value: &mut String) -> bool {
    let mut changed = false;
    form_row(ui, label, |ui| {
        changed = ui
            .add(
                egui::TextEdit::singleline(value)
                    .desired_width(f32::INFINITY)
                    .hint_text(hint),
            )
            .changed();
    });
    changed
}

/// Edits the name of a panorama and returns it when it changed. The roll stores
/// names without outer spaces, so the field keeps the text as typed; otherwise
/// the space between two words is lost before the second word starts.
fn panorama_name_field(
    ui: &mut egui::Ui,
    panorama: PanoramaId,
    stored: &str,
    hint: &str,
) -> Option<String> {
    let draft_id = ui.scope_id().with(("panorama-name", panorama.0));
    let mut name = ui
        .data(|data| data.get_temp::<String>(draft_id))
        .filter(|draft| draft.trim() == stored)
        .unwrap_or_else(|| stored.to_owned());
    let response = ui.add(
        egui::TextEdit::singleline(&mut name)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
    if response.lost_focus() {
        ui.data_mut(|data| data.remove::<String>(draft_id));
    } else if response.changed() {
        ui.data_mut(|data| data.insert_temp(draft_id, name.clone()));
    }
    response.changed().then_some(name)
}

fn draw_swatch(ui: &mut egui::Ui, color: [u8; 3]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        2.0,
        egui::Color32::from_rgb(color[0], color[1], color[2]),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(140)),
        egui::StrokeKind::Inside,
    );
    ui.label(format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2]));
}

/// A picker in the inspector: on while it waits for a click in the photo.
fn tool_toggle(
    ui: &mut egui::Ui,
    icon: Icon,
    picker: Picker,
    active: Option<Picker>,
    hint: &str,
) -> Option<InspectorAction> {
    let active = active == Some(picker);
    icons::toolbar_button(ui, icon, active, true, hint)
        .clicked()
        .then(|| InspectorAction::Pick((!active).then_some(picker)))
}

impl Inspector {
    /// Shows the inspector and returns what the user did there, in order.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        view: &InspectorView<'_>,
    ) -> Vec<InspectorAction> {
        let mut actions = Vec::new();
        ui.add_space(10.0);
        centered(ui, |ui| {
            segmented(
                ui,
                &mut self.tab,
                &[
                    (InspectorTab::Adjust, "Adjust"),
                    (InspectorTab::Info, "Info"),
                    (InspectorTab::Stitch, "Stitch"),
                ],
            );
        });
        ui.add_space(10.0);
        rule(ui, 0.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 0,
                        bottom: 20,
                    })
                    .show(ui, |ui| match self.tab {
                        InspectorTab::Adjust => self.adjust_tab(ui, view, &mut actions),
                        InspectorTab::Info => metadata_tab(ui, view.workbench, &mut actions),
                        InspectorTab::Stitch => self.stitch_tab(ui, view, &mut actions),
                    });
            });
        actions
    }

    /// Histogram and disclosure groups: Negative, Light, Levels & Curves,
    /// Geometry.
    fn adjust_tab(
        &mut self,
        ui: &mut egui::Ui,
        view: &InspectorView<'_>,
        actions: &mut Vec<InspectorAction>,
    ) {
        let workbench = view.workbench;
        if !workbench.has_preview() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.weak("Select a photo or stitch a panorama to adjust it.");
            });
            return;
        }
        if let Some(histogram) = workbench.histogram() {
            draw_histogram(ui, &histogram);
        }

        let mut edits = workbench.current_edits();
        let mut changed = false;

        disclosure(ui, "Negative", true, |ui| {
            form_row(ui, "Invert", |ui| {
                changed |= ui.checkbox(&mut edits.invert, "").changed();
            });
            form_row(ui, "Film", |ui| {
                let mut mono = edits.monochrome;
                segmented(ui, &mut mono, &[(false, "Color"), (true, "B&W")]);
                if mono != edits.monochrome {
                    edits.monochrome = mono;
                    changed = true;
                }
            });
            form_row(ui, "Film base", |ui| {
                match edits.film_base {
                    Some(base) => draw_swatch(ui, base),
                    None => {
                        ui.weak("None");
                    }
                }
                actions.extend(tool_toggle(
                    ui,
                    Icon::Eyedropper,
                    Picker::FilmBase,
                    view.picker,
                    "Pick the film base in the photo",
                ));
                if ui.button("Auto").clicked() {
                    let photo = workbench.shown_photo();
                    if let Some(base) = photo.and_then(|it| workbench.suggest_film_base(it)) {
                        edits.film_base = Some(base);
                        changed = true;
                    }
                }
                if edits.film_base.is_some() && ui.button("Clear").clicked() {
                    edits.film_base = None;
                    changed = true;
                }
            });
        });

        disclosure(ui, "Light", true, |ui| {
            form_row(ui, "Tone range", |ui| {
                actions.extend(tool_toggle(
                    ui,
                    Icon::EyedropperBlack,
                    Picker::Tone(TonePoint::Black),
                    view.picker,
                    "Pick the black point: click the darkest part of the photo",
                ));
                actions.extend(tool_toggle(
                    ui,
                    Icon::EyedropperWhite,
                    Picker::Tone(TonePoint::White),
                    view.picker,
                    "Pick the white point: click the lightest part of the photo",
                ));
                if ui
                    .button("Reset")
                    .on_hover_text("Reset the black and white levels")
                    .clicked()
                {
                    edits.levels.reset_range();
                    changed = true;
                }
            });
            changed |= slider_row(
                ui,
                "Exposure",
                &mut edits.exposure,
                EXPOSURE_RANGE,
                2,
                EXPOSURE_STEP,
            );
            changed |= slider_row(
                ui,
                "Contrast",
                &mut edits.contrast,
                CONTRAST_RANGE,
                3,
                CONTRAST_STEP,
            );
        });

        rule(ui, 14.0);
        let levels = egui::CollapsingHeader::new(egui::RichText::new("Levels & Curves").strong())
            .id_salt("levels-and-curves")
            .open(self.levels_open.then_some(true))
            .show(ui, |ui| {
                changed |= self.tone_controls(ui, &mut edits);
            });
        if self.levels_open {
            levels.header_response.scroll_to_me(Some(egui::Align::TOP));
            self.levels_open = false;
        }

        disclosure(ui, "Geometry", false, |ui| {
            form_row(ui, "Rotate", |ui| {
                if let Some(turn) = rotate_buttons(ui, true) {
                    edits = orientation::turned(edits.clone(), turn);
                    changed = true;
                }
            });
            form_row(ui, "Flip", |ui| {
                if let Some(flip) = flip_buttons(ui, true) {
                    edits.toggle_flip(flip);
                    changed = true;
                }
            });
            form_row(ui, "Crop", |ui| {
                if ui.button("Crop…").clicked() {
                    actions.push(InspectorAction::Run(Command::Crop));
                }
                if edits.crop.is_some() && ui.button("Reset").clicked() {
                    edits.crop = None;
                    changed = true;
                }
            });
        });

        if changed {
            actions.push(InspectorAction::Edit(edits.clone()));
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let others = workbench.roll().len() > 1 || workbench.result().is_some();
            if ui
                .add_enabled(others, egui::Button::new("Copy to All"))
                .on_hover_text("Copy tone and color settings to every photo and panorama")
                .clicked()
            {
                actions.push(InspectorAction::EditAll(edits));
            }
            if ui.button("Reset All").clicked() {
                actions.push(InspectorAction::Edit(EditSettings::default()));
            }
        });
    }

    /// Name and stitch actions of the active panorama, then the batch.
    /// Diagnostics and tuning appear only with Show Stitching Details on.
    fn stitch_tab(
        &mut self,
        ui: &mut egui::Ui,
        view: &InspectorView<'_>,
        actions: &mut Vec<InspectorAction>,
    ) {
        let workbench = view.workbench;
        let enabled = |command| view.enabled.contains(&command);
        let roll = workbench.roll_view();
        let active = workbench.active_panorama().and_then(|id| roll.panorama(id));
        disclosure(ui, "Panorama", true, |ui| match active {
            Some(row) => {
                form_row(ui, "Name", |ui| {
                    let stored = if row.named { row.name.as_str() } else { "" };
                    if let Some(name) = panorama_name_field(ui, row.id, stored, &row.name) {
                        actions.push(InspectorAction::Rename(row.id, name));
                    }
                });
                form_row(ui, "Frames", |ui| {
                    ui.label(row.frames.len().to_string());
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(enabled(Command::Stitch), prominent("Stitch Panorama"))
                        .clicked()
                    {
                        actions.push(InspectorAction::Run(Command::Stitch));
                    }
                    if ui
                        .add_enabled(enabled(Command::RoughArrange), secondary("Rough Arrange…"))
                        .clicked()
                    {
                        actions.push(InspectorAction::Run(Command::RoughArrange));
                    }
                });
            }
            None => {
                ui.weak("Select a panorama in the sidebar.");
            }
        });

        let stitched = roll
            .panoramas
            .iter()
            .filter(|row| row.state == StitchState::Stitched)
            .count();
        disclosure(ui, "All Panoramas", true, |ui| {
            form_row(ui, "Stitched", |ui| {
                ui.label(format!("{stitched} of {}", roll.panoramas.len()));
            });
            ui.add_space(6.0);
            if ui
                .add_enabled(enabled(Command::StitchAll), secondary("Stitch All"))
                .clicked()
            {
                actions.push(InspectorAction::Run(Command::StitchAll));
            }
        });

        if self.stitching_details {
            disclosure(ui, "Diagnostics", true, |ui| diagnostics(ui, workbench));
            disclosure(ui, "Stitch Tuning", false, |ui| {
                self.settings(ui, workbench.options(), actions);
            });
        }
    }

    fn settings(
        &mut self,
        ui: &mut egui::Ui,
        applied: &StitchOptions,
        actions: &mut Vec<InspectorAction>,
    ) {
        ui.add(egui::Slider::new(&mut self.options.match_ratio, 0.5..=0.95).text("Match ratio"));
        ui.add(egui::Slider::new(&mut self.options.min_inliers, 6..=200).text("Minimum inliers"));
        ui.add(
            egui::Slider::new(&mut self.options.ransac_threshold, 0.5..=20.0)
                .text("RANSAC threshold (px)"),
        );
        ui.add(
            egui::Slider::new(&mut self.options.max_analysis_dimension, 320..=4096)
                .text("Analysis size (px)"),
        );
        ui.add(
            egui::Slider::new(&mut self.options.max_features, 100..=8000)
                .text("Features per image"),
        );
        ui.add(egui::Slider::new(&mut self.options.feather_fraction, 0.0..=0.5).text("Feather"));
        ui.checkbox(
            &mut self.options.normalize_colors,
            "Normalize color and exposure across frames",
        );
        ui.add(
            egui::Slider::new(&mut self.options.max_canvas_dimension, 512..=16_384)
                .text("Max canvas side (px)"),
        );
        ui.horizontal(|ui| {
            if ui
                .add_enabled(*applied != self.options, egui::Button::new("Apply"))
                .clicked()
            {
                actions.push(InspectorAction::SetOptions(self.options.clone()));
            }
            if ui.button("Reset").clicked() {
                self.options = StitchOptions::default();
            }
        });
    }

    fn tone_controls(&mut self, ui: &mut egui::Ui, edits: &mut EditSettings) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.level_channel, ToneChannel::Red, "R");
            ui.selectable_value(&mut self.level_channel, ToneChannel::Green, "G");
            ui.selectable_value(&mut self.level_channel, ToneChannel::Blue, "B");
            ui.selectable_value(&mut self.level_channel, ToneChannel::Gray, "Gray");
        });

        let levels = edits.levels.channel_mut(self.level_channel);
        changed |= ui
            .add(
                egui::Slider::new(&mut levels.black, BLACK_RANGE)
                    .text("Black")
                    .fixed_decimals(3)
                    .step_by(LEVEL_STEP)
                    .drag_value_speed(LEVEL_STEP),
            )
            .on_hover_text("Arrow keys move 0.001. Drag or type the value for fine control.")
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut levels.white, WHITE_RANGE)
                    .text("White")
                    .fixed_decimals(3)
                    .step_by(LEVEL_STEP)
                    .drag_value_speed(LEVEL_STEP),
            )
            .on_hover_text("Arrow keys move 0.001. Drag or type the value for fine control.")
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut levels.gamma, GAMMA_RANGE)
                    .logarithmic(true)
                    .text("Gamma")
                    .fixed_decimals(3)
                    .step_by(GAMMA_STEP)
                    .drag_value_speed(GAMMA_STEP),
            )
            .on_hover_text("Arrow keys move 0.001. Drag or type the value for fine control.")
            .changed();

        let curve = edits.curves.channel_mut(self.level_channel);
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Tone curve");
            if ui.button("Reset Curve").clicked() {
                curve.reset();
                changed = true;
            }
        });
        let color = match self.level_channel {
            ToneChannel::Red => egui::Color32::from_rgb(230, 90, 90),
            ToneChannel::Green => egui::Color32::from_rgb(90, 220, 120),
            ToneChannel::Blue => egui::Color32::from_rgb(100, 150, 240),
            ToneChannel::Gray => egui::Color32::from_gray(210),
        };
        changed |= curve_editor(ui, curve, &mut self.curve_drag, color);
        ui.weak("Click adds a point. Drag moves it. Right-click removes an inner point.");
        changed
    }
}

fn metadata_tab(ui: &mut egui::Ui, workbench: &Workbench, actions: &mut Vec<InspectorAction>) {
    ui.add_space(6.0);
    if !workbench.has_preview() {
        ui.vertical_centered(|ui| {
            ui.weak("Select a photo or stitch a panorama to add details.");
        });
        return;
    }

    let mut metadata = workbench.current_metadata();
    let mut changed = false;
    disclosure(ui, "Camera", true, |ui| {
        changed |= metadata_field(ui, "Camera", "Nikon FM2", &mut metadata.camera);
        changed |= metadata_field(ui, "Lens", "Nikkor 50mm f/1.8", &mut metadata.lens);
        changed |= metadata_field(ui, "Focal length", "50 mm", &mut metadata.focal_length);
    });
    disclosure(ui, "Film", true, |ui| {
        changed |= metadata_field(ui, "Film", "Kodak Portra 400", &mut metadata.film);
        changed |= metadata_field(ui, "ISO", "400", &mut metadata.iso);
    });
    disclosure(ui, "Exposure", true, |ui| {
        changed |= metadata_field(ui, "Aperture", "f/2.8", &mut metadata.aperture);
        changed |= metadata_field(ui, "Shutter", "1/125", &mut metadata.shutter_speed);
    });
    disclosure(ui, "Date and Place", true, |ui| {
        changed |= metadata_field(ui, "Date", "YYYY-MM-DD", &mut metadata.date);
        changed |= metadata_field(ui, "Location", "", &mut metadata.location);
    });
    disclosure(ui, "Notes", true, |ui| {
        changed |= ui
            .add(
                egui::TextEdit::multiline(&mut metadata.notes)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text("Development, scanner, push process…"),
            )
            .changed();
    });

    let mut reset = false;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let others = workbench.roll().len() > 1 || workbench.result().is_some();
        if ui
            .add_enabled(others, egui::Button::new("Copy to All"))
            .on_hover_text("Copy these details to every photo and panorama")
            .clicked()
        {
            actions.push(InspectorAction::DescribeAll(metadata.clone()));
        }
        reset = ui.button("Reset").clicked();
    });

    if reset {
        actions.push(InspectorAction::Describe(PhotoMetadata::default()));
    } else if changed {
        actions.push(InspectorAction::Describe(metadata));
    }
}

fn diagnostics(ui: &mut egui::Ui, workbench: &Workbench) {
    let monospace = |text: String| egui::RichText::new(text).monospace().small();
    let Some(result) = workbench.result() else {
        if let Some(StitchState::Failed(message)) = workbench
            .active_panorama()
            .and_then(|id| workbench.panorama_state(id))
        {
            ui.label(monospace(message));
        } else {
            ui.weak("Stitch the panorama to see its diagnostics.");
        }
        return;
    };
    let diagnostics = &result.diagnostics;
    ui.label(monospace(format!(
        "canvas {}×{} · scale {:.0}% · {:.2} s",
        diagnostics.output_width,
        diagnostics.output_height,
        diagnostics.output_scale * 100.0,
        diagnostics.duration_ms as f64 / 1000.0
    )));
    ui.label(monospace(format!(
        "features {}",
        diagnostics
            .features_per_image
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )));
    for pair in &diagnostics.pairs {
        let from = workbench.frame_number(pair.from).unwrap_or(0);
        let to = workbench.frame_number(pair.to).unwrap_or(0);
        ui.label(monospace(format!(
            "{from} → {to}  matches {}  inliers {}  rms {:.2} px{}",
            pair.num_matches,
            pair.num_inliers,
            pair.rms_error,
            if pair.used_for_alignment {
                ""
            } else {
                "  rejected"
            }
        )));
    }
}

#[cfg(test)]
mod tests {
    use stitch_domain::RgbaImage;

    use super::*;

    /// Types `keys` one frame at a time into the name field of a panorama and
    /// returns the stored name, which has no outer spaces.
    fn type_panorama_name(keys: &[&str]) -> String {
        let ctx = egui::Context::default();
        let mut stored = String::new();
        let mut frame = |events: Vec<egui::Event>, focus: bool| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let field = ui.next_auto_id();
                if let Some(name) = panorama_name_field(ui, PanoramaId(1), &stored, "FSC_001") {
                    stored = name.trim().to_owned();
                }
                if focus {
                    ui.memory_mut(|memory| memory.request_focus(field));
                }
            });
            output.textures_delta.clear();
        };
        frame(Vec::new(), true);
        for key in keys {
            frame(vec![egui::Event::Text((*key).to_owned())], false);
        }
        stored
    }

    #[test]
    fn panorama_name_keeps_spaces_typed_between_words() {
        let typed = type_panorama_name(&["A", " ", "b", " ", " ", "c", " "]);
        assert_eq!(typed, "A b  c");
    }

    /// What a click on the picker of the film base picks next.
    fn click_film_base(active: Option<Picker>) -> Option<Option<Picker>> {
        let ctx = egui::Context::default();
        let mut picked = None;
        let mut place = egui::Pos2::ZERO;
        for pressed in [None, Some(true), Some(false)] {
            let button = pressed.map(|pressed| egui::Event::PointerButton {
                pos: place,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let moved = egui::Event::PointerMoved(place);
            let input = egui::RawInput {
                events: [moved].into_iter().chain(button).collect(),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let action = tool_toggle(ui, Icon::Eyedropper, Picker::FilmBase, active, "");
                if let Some(InspectorAction::Pick(picker)) = action {
                    picked = Some(picker);
                }
                place = ui.min_rect().center();
            });
            output.textures_delta.clear();
        }
        picked
    }

    #[test]
    fn a_picker_turns_on_replaces_another_and_turns_off() {
        let film_base = Some(Picker::FilmBase);
        let black = Some(Picker::Tone(TonePoint::Black));
        assert_eq!(click_film_base(None), Some(film_base));
        assert_eq!(click_film_base(black), Some(film_base));
        assert_eq!(click_film_base(film_base), Some(None));
    }

    fn developed(settings: EditSettings) -> RgbaImage {
        let image = RgbaImage::from_fn(256, 1, |x, _| [x as u8, x as u8, x as u8, 255]);
        settings.develop(&image)
    }

    fn worst_channel_change(first: &RgbaImage, second: &RgbaImage) -> u8 {
        first
            .pixels()
            .iter()
            .zip(second.pixels())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn exposure_slider_steps_are_visually_small() {
        let before = developed(EditSettings::default());
        let after = developed(EditSettings {
            exposure: EXPOSURE_STEP as f32,
            ..EditSettings::default()
        });
        assert!(
            worst_channel_change(&before, &after) <= 2,
            "one exposure step moves a channel too far"
        );
    }

    #[test]
    fn contrast_slider_steps_are_visually_small_at_the_extremes() {
        let before = developed(EditSettings {
            contrast: 1.0,
            ..EditSettings::default()
        });
        let after = developed(EditSettings {
            contrast: 1.0 - CONTRAST_STEP as f32,
            ..EditSettings::default()
        });
        assert!(
            worst_channel_change(&before, &after) <= 8,
            "one contrast step moves a channel too far"
        );
    }

    #[test]
    fn levels_and_gamma_slider_steps_are_sub_level() {
        let before = developed(EditSettings {
            levels: stitch_domain::Levels {
                red: stitch_domain::ChannelLevels {
                    black: 0.2,
                    white: 0.8,
                    gamma: 1.0,
                },
                ..stitch_domain::Levels::default()
            },
            ..EditSettings::default()
        });
        let after = developed(EditSettings {
            levels: stitch_domain::Levels {
                red: stitch_domain::ChannelLevels {
                    black: 0.2 + LEVEL_STEP as f32,
                    white: 0.8,
                    gamma: 1.0 + GAMMA_STEP as f32,
                },
                ..stitch_domain::Levels::default()
            },
            ..EditSettings::default()
        });
        assert!(
            worst_channel_change(&before, &after) <= 2,
            "one levels or gamma step moves a channel too far"
        );
    }
}
