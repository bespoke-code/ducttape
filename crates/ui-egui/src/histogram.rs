//! The histogram of the photo on the canvas.

use eframe::egui;
use stitch_domain::Histogram;

pub(crate) fn draw_histogram(ui: &mut egui::Ui, histogram: &Histogram) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 110.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(18));
    let peak = histogram.peak();
    let to_screen = |bin: usize, value: f32| {
        egui::pos2(
            rect.left() + rect.width() * bin as f32 / 255.0,
            rect.bottom() - rect.height() * (value / peak).sqrt(),
        )
    };
    let channels = [
        (&histogram.red, egui::Color32::from_rgb(230, 90, 90)),
        (&histogram.green, egui::Color32::from_rgb(90, 220, 120)),
        (&histogram.blue, egui::Color32::from_rgb(100, 150, 240)),
    ];
    for (values, color) in channels {
        let points: Vec<egui::Pos2> = (0..256).map(|bin| to_screen(bin, values[bin])).collect();
        painter.add(egui::Shape::line(points, egui::Stroke::new(1.0_f32, color)));
    }
}
