//! The tone curve editor of the Levels and Curves disclosure group.

use eframe::egui;
use stitch_domain::{CurvePoint, ToneCurve};

fn curve_to_screen(point: CurvePoint, rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        rect.left() + point.x * rect.width(),
        rect.bottom() - point.y * rect.height(),
    )
}

fn screen_to_curve(position: egui::Pos2, rect: egui::Rect) -> CurvePoint {
    CurvePoint {
        x: ((position.x - rect.left()) / rect.width()).clamp(0.0, 1.0),
        y: ((rect.bottom() - position.y) / rect.height()).clamp(0.0, 1.0),
    }
}

fn nearest_curve_point(
    points: &[CurvePoint],
    position: egui::Pos2,
    rect: egui::Rect,
) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .map(|(index, point)| (index, curve_to_screen(*point, rect).distance(position)))
        .filter(|(_, distance)| *distance <= 12.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

/// A square tone-curve editor with add, drag and remove interactions.
pub(crate) fn curve_editor(
    ui: &mut egui::Ui,
    curve: &mut ToneCurve,
    drag: &mut Option<usize>,
    color: egui::Color32,
) -> bool {
    let side = ui.available_width().clamp(160.0, 280.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, egui::Color32::from_gray(18));

    for step in 0..=4 {
        let t = step as f32 / 4.0;
        let x = rect.left() + t * rect.width();
        let y = rect.bottom() - t * rect.height();
        let stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_gray(38));
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            stroke,
        );
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            stroke,
        );
    }
    painter.line_segment(
        [
            curve_to_screen(CurvePoint { x: 0.0, y: 0.0 }, rect),
            curve_to_screen(CurvePoint { x: 1.0, y: 1.0 }, rect),
        ],
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(70)),
    );

    let mut points = curve.points().to_vec();
    let mut changed = false;

    if response.drag_started() {
        if let Some(position) = response.interact_pointer_pos() {
            match nearest_curve_point(&points, position, rect) {
                Some(index) => *drag = Some(index),
                None => {
                    let point = screen_to_curve(position, rect);
                    points.push(point);
                    points.sort_by(|a, b| a.x.total_cmp(&b.x));
                    *drag = points
                        .iter()
                        .position(|candidate| (candidate.x - point.x).abs() < 1e-6);
                }
            }
            changed = true;
        }
    }

    if response.dragged() {
        if let (Some(index), Some(position)) = (*drag, response.interact_pointer_pos()) {
            let mut updated = screen_to_curve(position, rect);
            if index == 0 {
                updated.x = 0.0;
            } else if index + 1 == points.len() {
                updated.x = 1.0;
            } else {
                let low = points[index - 1].x + 0.004;
                let high = points[index + 1].x - 0.004;
                updated.x = updated.x.clamp(low, high.max(low));
            }
            if let Some(point) = points.get_mut(index) {
                *point = updated;
                changed = true;
            }
        }
    }
    if response.drag_stopped() {
        *drag = None;
    }

    if response.clicked() {
        if let Some(position) = response.interact_pointer_pos() {
            if nearest_curve_point(&points, position, rect).is_none() {
                points.push(screen_to_curve(position, rect));
                changed = true;
            }
        }
    }
    if response.secondary_clicked() {
        if let Some(position) = response.interact_pointer_pos() {
            if let Some(index) = nearest_curve_point(&points, position, rect) {
                if index > 0 && index + 1 < points.len() {
                    points.remove(index);
                    *drag = None;
                    changed = true;
                }
            }
        }
    }

    if changed {
        curve.set_points(points);
    }

    let samples: Vec<egui::Pos2> = (0..=128)
        .map(|step| {
            let x = step as f32 / 128.0;
            curve_to_screen(
                CurvePoint {
                    x,
                    y: curve.evaluate(x),
                },
                rect,
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        samples,
        egui::Stroke::new(1.5_f32, color),
    ));

    for (index, point) in curve.points().iter().enumerate() {
        let position = curve_to_screen(*point, rect);
        let radius = if *drag == Some(index) { 6.0 } else { 4.5 };
        painter.circle_filled(position, radius, color);
        painter.circle_stroke(
            position,
            radius,
            egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
        );
    }

    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    changed
}
