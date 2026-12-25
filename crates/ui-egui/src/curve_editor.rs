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

    let mut changed = false;
    if let Some(position) = response.interact_pointer_pos() {
        let nearest = nearest_curve_point(curve.points(), position, rect);
        let target = screen_to_curve(position, rect);
        if response.drag_started() {
            // A quick drag has already left the point it began on.
            let start = ui.input(|input| input.pointer.press_origin());
            let start = start.unwrap_or(position);
            *drag = nearest_curve_point(curve.points(), start, rect)
                .or_else(|| curve.add_point(screen_to_curve(start, rect)));
        }
        if let Some(index) = drag.filter(|_| response.dragged()) {
            curve.move_point(index, target);
            changed = true;
        }
        if response.clicked() && nearest.is_none() {
            changed |= curve.add_point(target).is_some();
        }
        if let Some(index) = nearest.filter(|_| response.secondary_clicked()) {
            changed |= curve.remove_point(index);
        }
    }
    if response.drag_stopped() {
        *drag = None;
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

#[cfg(test)]
mod tests {
    use egui::{pos2, vec2, Event, PointerButton, Rect};

    use super::*;

    #[test]
    fn a_quick_drag_moves_the_point_it_began_on() {
        let ctx = egui::Context::default();
        let point = |x, y| CurvePoint { x, y };
        let ends = [point(0.0, 0.0), point(1.0, 1.0)];
        let mut curve = ToneCurve::through(vec![ends[0], point(0.5, 0.5), ends[1]]).unwrap();
        let mut drag = None;
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0))),
                events,
                ..egui::RawInput::default()
            };
            let mut rect = Rect::NOTHING;
            let mut output = ctx.run_ui(input, |ui| {
                let side = ui.available_width().clamp(160.0, 280.0);
                rect = Rect::from_min_size(ui.cursor().min, vec2(side, side));
                curve_editor(ui, &mut curve, &mut drag, egui::Color32::WHITE);
            });
            output.textures_delta.clear();
            rect
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };

        let rect = frame(Vec::new());
        let start = curve_to_screen(point(0.5, 0.5), rect);
        let end = curve_to_screen(point(0.25, 0.75), rect);
        frame(vec![Event::PointerMoved(start)]);
        frame(vec![button(start, true)]);
        frame(vec![Event::PointerMoved(end)]);
        frame(vec![button(end, false)]);

        assert_eq!(curve.points().len(), 3);
        let moved = curve_to_screen(curve.points()[1], rect);
        assert!(moved.distance(end) < 1.0, "{moved} is not at {end}");
        assert_eq!(drag, None);
    }
}
