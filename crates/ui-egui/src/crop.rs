//! Crop mode: the crop toolbar, the straighten slider and the selection
//! drawn over the photo.

use eframe::egui;
use stitch_domain::{normalized_rotation, CropSelection};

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

/// A crop selection in normalized image coordinates.
pub(crate) type CropDraft = egui::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CropHandle {
    New,
    Move,
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CropDrag {
    pub(crate) handle: CropHandle,
    pub(crate) origin: CropDraft,
    pub(crate) anchor: egui::Pos2,
}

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

/// The selection a normalized crop rectangle on the canvas stands for.
fn selection_of(draft: CropDraft) -> CropSelection {
    CropSelection {
        left: draft.min.x,
        top: draft.min.y,
        right: draft.max.x,
        bottom: draft.max.y,
    }
}

fn draft_of(selection: CropSelection) -> CropDraft {
    egui::Rect::from_min_max(
        egui::pos2(selection.left, selection.top),
        egui::pos2(selection.right, selection.bottom),
    )
}

pub(crate) fn normalized_rect_to_screen(rect: CropDraft, image_rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(
            image_rect.left() + rect.min.x * image_rect.width(),
            image_rect.top() + rect.min.y * image_rect.height(),
        ),
        egui::pos2(
            image_rect.left() + rect.max.x * image_rect.width(),
            image_rect.top() + rect.max.y * image_rect.height(),
        ),
    )
}

pub(crate) fn screen_to_normalized(position: egui::Pos2, image_rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        ((position.x - image_rect.left()) / image_rect.width().max(1.0)).clamp(0.0, 1.0),
        ((position.y - image_rect.top()) / image_rect.height().max(1.0)).clamp(0.0, 1.0),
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

pub(crate) fn update_crop_draft(
    drag: CropDrag,
    pointer: egui::Pos2,
    image_rect: egui::Rect,
) -> CropDraft {
    let pointer = screen_to_normalized(pointer, image_rect);
    let min_width = (CROP_MIN_SIZE / image_rect.width().max(1.0)).min(0.5);
    let min_height = (CROP_MIN_SIZE / image_rect.height().max(1.0)).min(0.5);
    let rect = match drag.handle {
        CropHandle::New => egui::Rect::from_two_pos(drag.anchor, pointer),
        CropHandle::Move => {
            let delta = pointer - drag.anchor;
            let dx = delta.x.clamp(-drag.origin.min.x, 1.0 - drag.origin.max.x);
            let dy = delta.y.clamp(-drag.origin.min.y, 1.0 - drag.origin.max.y);
            drag.origin.translate(egui::vec2(dx, dy))
        }
        handle => {
            let mut min = drag.origin.min;
            let mut max = drag.origin.max;
            if matches!(
                handle,
                CropHandle::NorthWest | CropHandle::West | CropHandle::SouthWest
            ) {
                min.x = pointer.x;
            }
            if matches!(
                handle,
                CropHandle::NorthEast | CropHandle::East | CropHandle::SouthEast
            ) {
                max.x = pointer.x;
            }
            if matches!(
                handle,
                CropHandle::NorthWest | CropHandle::North | CropHandle::NorthEast
            ) {
                min.y = pointer.y;
            }
            if matches!(
                handle,
                CropHandle::SouthWest | CropHandle::South | CropHandle::SouthEast
            ) {
                max.y = pointer.y;
            }
            egui::Rect::from_two_pos(min, max)
        }
    };
    let rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x.clamp(0.0, 1.0), rect.min.y.clamp(0.0, 1.0)),
        egui::pos2(rect.max.x.clamp(0.0, 1.0), rect.max.y.clamp(0.0, 1.0)),
    );
    let width = rect.width().max(min_width);
    let height = rect.height().max(min_height);
    let min_x = rect.min.x.min(1.0 - width);
    let min_y = rect.min.y.min(1.0 - height);
    egui::Rect::from_min_size(egui::pos2(min_x, min_y), egui::vec2(width, height))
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
        self.reset_crop_draft();
    }

    /// Takes the selection from the photo that crop mode shows now.
    fn reset_crop_draft(&mut self) {
        self.crop_draft = self.workbench.crop_selection().map(draft_of);
        self.crop_drag = None;
        self.straightening = false;
    }

    /// Moves crop mode to the photo on the canvas, or closes it.
    pub(crate) fn follow_crop(&mut self) -> bool {
        let moved = self.workbench.follow_crop();
        if moved {
            self.reset_crop_draft();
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
                    self.turn_crop(edits.view_rotation() - 90.0);
                }
                if icons::toolbar_button(ui, Icon::RotateRight, false, true, "Rotate Right")
                    .clicked()
                {
                    self.turn_crop(edits.view_rotation() + 90.0);
                }
                if icons::toolbar_button(ui, Icon::FlipHorizontal, false, true, "Flip Horizontal")
                    .clicked()
                {
                    self.flip_crop(stitch_domain::edit::Flip::Horizontal);
                }
                if icons::toolbar_button(ui, Icon::FlipVertical, false, true, "Flip Vertical")
                    .clicked()
                {
                    self.flip_crop(stitch_domain::edit::Flip::Vertical);
                }
            });
            ui.add_space(8.0);
            if ui.button("Select All").clicked() {
                self.crop_draft = Some(draft_of(CropSelection::FULL));
            }
            ui.add_space(8.0);
            if ui.button("Cancel").clicked() {
                self.workbench.cancel_crop();
            }
            let done = prominent("Done");
            if ui.add(done).clicked() {
                self.workbench
                    .finish_crop(self.crop_draft.map(selection_of));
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
                            self.turn_crop(quarter + fine);
                        }
                        if ui
                            .add_enabled(fine.abs() > 1e-3, egui::Button::new("Reset"))
                            .clicked()
                        {
                            self.turn_crop(quarter);
                        }
                    });
                });
        });
    }

    /// Turns the photo in crop mode to `view_rotation` degrees as the viewer
    /// sees it. The selection turns with the photo and stays inside it.
    fn turn_crop(&mut self, view_rotation: f32) {
        let mut selection = self.crop_draft.map(selection_of);
        if self.workbench.turn_crop(&mut selection, view_rotation) {
            self.crop_draft = selection.map(draft_of);
            self.crop_drag = None;
        }
    }

    /// Mirrors the photo in crop mode. The selection mirrors with it.
    fn flip_crop(&mut self, flip: stitch_domain::edit::Flip) {
        let mut selection = self.crop_draft.map(selection_of);
        if self.workbench.flip_crop(&mut selection, flip) {
            self.crop_draft = selection.map(draft_of);
            self.crop_drag = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_drag_stays_inside_the_image() {
        let image_rect =
            egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let origin = egui::Rect::from_min_max(egui::pos2(0.2, 0.2), egui::pos2(0.6, 0.6));
        let drag = CropDrag {
            handle: CropHandle::Move,
            origin,
            anchor: egui::pos2(0.4, 0.4),
        };
        let moved = update_crop_draft(drag, egui::pos2(1000.0, -500.0), image_rect);
        assert!(moved.min.x >= 0.0 && moved.min.y >= 0.0);
        assert!(moved.max.x <= 1.0 && moved.max.y <= 1.0);
        assert!((moved.width() - origin.width()).abs() <= f32::EPSILON);
        assert!((moved.height() - origin.height()).abs() <= f32::EPSILON);
    }

    #[test]
    fn crop_drag_can_start_from_a_click() {
        let image_rect =
            egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let anchor = screen_to_normalized(egui::pos2(60.0, 50.0), image_rect);
        let drag = CropDrag {
            handle: CropHandle::New,
            origin: egui::Rect::from_min_size(anchor, egui::Vec2::ZERO),
            anchor,
        };
        let draft = update_crop_draft(drag, egui::pos2(500.0, 500.0), image_rect);
        assert!(draft.width() > 0.0 && draft.height() > 0.0);
        assert!(draft.max.x <= 1.0 && draft.max.y <= 1.0);
    }
}
