//! Crop mode: the crop toolbar, the straighten slider and the selection
//! drawn over the photo.

use eframe::egui;
use stitch_domain::{normalized_rotation, CropHandle, CropSelection};

use crate::app::DucttapeApp;
use crate::icons::{self, Icon};
use crate::style;
use crate::widgets::prominent;

/// Visual size of the crop handles and the thinnest usable border.
const CROP_HANDLE_RADIUS: f32 = 7.0;

const CROP_HANDLE_SIZE: f32 = 6.0;

const CROP_MIN_SIZE: f32 = 12.0;

/// The straighten slider turns the photo this far, in degrees, to each side
/// of the nearest quarter turn.
const STRAIGHTEN_RANGE: f32 = 45.0;

const STRAIGHTEN_STEP: f64 = 0.1;

/// Thin guide lines that split the selection into `divisions` columns and
/// rows: thirds while it moves, a fine grid while the photo turns.
pub(crate) fn draw_crop_grid(painter: &egui::Painter, rect: egui::Rect, divisions: u32) {
    let stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_white_alpha(90));
    for step in 1..divisions {
        let fraction = step as f32 / divisions as f32;
        let x = rect.left() + rect.width() * fraction;
        let y = rect.top() + rect.height() * fraction;
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            stroke,
        );
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            stroke,
        );
    }
}

pub(crate) fn selection_on_screen(selection: CropSelection, image_rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        image_rect.lerp_inside(egui::vec2(selection.left, selection.top)),
        image_rect.lerp_inside(egui::vec2(selection.right, selection.bottom)),
    )
}

/// A screen position as a fraction of the photo.
pub(crate) fn position_in_photo(position: egui::Pos2, image_rect: egui::Rect) -> (f32, f32) {
    let offset = position - image_rect.min;
    (
        (offset.x / image_rect.width().max(1.0)).clamp(0.0, 1.0),
        (offset.y / image_rect.height().max(1.0)).clamp(0.0, 1.0),
    )
}

/// The smallest selection the user can still grab, as a fraction of the
/// photo.
pub(crate) fn smallest_selection(image_rect: egui::Rect) -> (f32, f32) {
    (
        CROP_MIN_SIZE / image_rect.width().max(1.0),
        CROP_MIN_SIZE / image_rect.height().max(1.0),
    )
}

fn crop_handle_position(handle: CropHandle, rect: egui::Rect) -> egui::Pos2 {
    let center = rect.center();
    match handle {
        CropHandle::NorthWest => rect.left_top(),
        CropHandle::North => egui::pos2(center.x, rect.top()),
        CropHandle::NorthEast => rect.right_top(),
        CropHandle::East => egui::pos2(rect.right(), center.y),
        CropHandle::SouthEast => rect.right_bottom(),
        CropHandle::South => egui::pos2(center.x, rect.bottom()),
        CropHandle::SouthWest => rect.left_bottom(),
        CropHandle::West => egui::pos2(rect.left(), center.y),
        CropHandle::Move | CropHandle::New => center,
    }
}

pub(crate) fn crop_hit(rect: egui::Rect, position: egui::Pos2) -> Option<CropHandle> {
    for handle in [
        CropHandle::NorthWest,
        CropHandle::North,
        CropHandle::NorthEast,
        CropHandle::East,
        CropHandle::SouthEast,
        CropHandle::South,
        CropHandle::SouthWest,
        CropHandle::West,
    ] {
        if crop_handle_position(handle, rect).distance(position) <= CROP_HANDLE_RADIUS {
            return Some(handle);
        }
    }
    rect.contains(position).then_some(CropHandle::Move)
}

pub(crate) fn crop_cursor(handle: CropHandle) -> egui::CursorIcon {
    match handle {
        CropHandle::New => egui::CursorIcon::Crosshair,
        CropHandle::Move => egui::CursorIcon::Grab,
        CropHandle::NorthWest | CropHandle::SouthEast => egui::CursorIcon::ResizeNwSe,
        CropHandle::NorthEast | CropHandle::SouthWest => egui::CursorIcon::ResizeNeSw,
        CropHandle::North | CropHandle::South => egui::CursorIcon::ResizeVertical,
        CropHandle::East | CropHandle::West => egui::CursorIcon::ResizeHorizontal,
    }
}

pub(crate) fn draw_crop_rect(painter: &egui::Painter, rect: egui::Rect, active: bool) {
    if !rect.is_positive() {
        return;
    }
    painter.rect_filled(rect, 0.0, egui::Color32::from_white_alpha(14));
    let color = if active {
        egui::Color32::from_rgb(255, 200, 60)
    } else {
        egui::Color32::from_rgb(230, 160, 40)
    };
    painter.rect_stroke(
        rect,
        0.0,
        egui::Stroke::new(1.0_f32, color),
        egui::StrokeKind::Inside,
    );
    if active {
        for handle in [
            CropHandle::NorthWest,
            CropHandle::North,
            CropHandle::NorthEast,
            CropHandle::East,
            CropHandle::SouthEast,
            CropHandle::South,
            CropHandle::SouthWest,
            CropHandle::West,
        ] {
            let position = crop_handle_position(handle, rect);
            painter.rect_filled(
                egui::Rect::from_center_size(
                    position,
                    egui::vec2(CROP_HANDLE_SIZE, CROP_HANDLE_SIZE),
                ),
                1.0,
                color,
            );
        }
    }
}

impl DucttapeApp {
    /// Opens crop mode, or closes it without its selection.
    pub(crate) fn toggle_crop(&mut self) {
        if self.workbench.is_cropping() {
            self.workbench.finish_crop(None);
        } else {
            self.workbench.begin_crop();
        }
        self.picker = None;
        self.straightening = false;
    }

    /// Moves crop mode to the photo on the canvas, or closes it.
    pub(crate) fn follow_crop(&mut self) -> bool {
        let moved = self.workbench.follow_crop();
        if moved {
            self.straightening = false;
        }
        moved
    }

    /// Crop is a temporary editing state: the toolbar shows only its
    /// controls, with Cancel and Done. The straighten slider is below the
    /// photo.
    pub(crate) fn crop_toolbar(&mut self, ui: &mut egui::Ui) -> egui::Response {
        ui.horizontal_centered(|ui| {
            let edits = self.workbench.current_edits();
            icons::toolbar_group(ui, |ui| {
                if icons::toolbar_button(ui, Icon::RotateLeft, false, true, "Rotate Left").clicked()
                {
                    self.workbench.turn_crop(edits.view_rotation() - 90.0);
                }
                if icons::toolbar_button(ui, Icon::RotateRight, false, true, "Rotate Right")
                    .clicked()
                {
                    self.workbench.turn_crop(edits.view_rotation() + 90.0);
                }
                if icons::toolbar_button(ui, Icon::FlipHorizontal, false, true, "Flip Horizontal")
                    .clicked()
                {
                    self.workbench
                        .flip_crop(stitch_domain::edit::Flip::Horizontal);
                }
                if icons::toolbar_button(ui, Icon::FlipVertical, false, true, "Flip Vertical")
                    .clicked()
                {
                    self.workbench
                        .flip_crop(stitch_domain::edit::Flip::Vertical);
                }
            });
            ui.add_space(8.0);
            if ui.button("Select All").clicked() {
                self.workbench.select_whole_photo();
            }
            ui.add_space(8.0);
            if ui.button("Cancel").clicked() {
                self.workbench.cancel_crop();
            }
            let done = prominent("Done");
            if ui.add(done).clicked() {
                self.workbench.finish_crop(self.workbench.crop_selection());
            }
        })
        .response
    }

    /// The straighten slider: a fine turn around the nearest quarter turn,
    /// so the user can level the film edge against the crop grid.
    pub(crate) fn straighten_bar(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let view = self.workbench.current_edits().view_rotation();
        let quarter = normalized_rotation((view / 90.0).round() * 90.0);
        let mut fine = view - (view / 90.0).round() * 90.0;
        let palette = style::palette(ui.visuals());
        let builder = egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Center));
        ui.scope_builder(builder, |ui| {
            egui::Frame::new()
                .fill(palette.hud)
                .stroke(egui::Stroke::new(1.0, palette.separator))
                .corner_radius(18)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Straighten");
                        let slider = ui.add(
                            egui::Slider::new(&mut fine, -STRAIGHTEN_RANGE..=STRAIGHTEN_RANGE)
                                .step_by(STRAIGHTEN_STEP)
                                .fixed_decimals(1)
                                .suffix("°"),
                        );
                        self.straightening = slider.dragged();
                        if slider.changed() {
                            self.workbench.turn_crop(quarter + fine);
                        }
                        if ui
                            .add_enabled(fine.abs() > 1e-3, egui::Button::new("Reset"))
                            .clicked()
                        {
                            self.workbench.turn_crop(quarter);
                        }
                    });
                });
        });
    }
}
