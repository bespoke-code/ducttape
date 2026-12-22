//! Controls shared by the panels: buttons, rows, separators and groups.

use eframe::egui;

use crate::style;

pub(crate) fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

pub(crate) fn prominent(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(egui::Color32::WHITE))
        .fill(style::ACCENT)
        .corner_radius(14)
        .min_size(egui::vec2(0.0, 28.0))
}

/// A separator across the whole panel, `inset` being the margin of the
/// content it sits in.
pub(crate) fn rule(ui: &mut egui::Ui, inset: f32) {
    let rect = ui.available_rect_before_wrap();
    let stroke = egui::Stroke::new(1.0, style::palette(ui.visuals()).separator);
    ui.painter().hline(
        (rect.left() - inset)..=(rect.right() + inset),
        rect.top(),
        stroke,
    );
    ui.add_space(1.0);
}

/// A segmented control: one choice of a few, drawn as joined buttons.
pub(crate) fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let palette = style::palette(ui.visuals());
    let mut changed = false;
    egui::Frame::new()
        .fill(palette.control)
        .corner_radius(7)
        .inner_margin(2.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (option, label) in options {
                    let selected = *value == *option;
                    let button = egui::Button::new(egui::RichText::new(*label).size(12.0))
                        .fill(if selected {
                            palette.segment
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .corner_radius(5)
                        .min_size(egui::vec2(52.0, 20.0));
                    if ui.add(button).clicked() && !selected {
                        *value = *option;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// A row of the inspector: a right-aligned label column, then the controls.
pub(crate) fn form_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(egui::vec2(FORM_LABEL_WIDTH, 28.0), layout, |ui| {
            ui.set_min_width(FORM_LABEL_WIDTH);
            ui.label(egui::RichText::new(label).size(12.0).weak());
        });
        add(ui);
    });
}

/// Rows of [`setting_row`] on one card, as in System Settings.
pub(crate) fn setting_group(
    ui: &mut egui::Ui,
    title: Option<&str>,
    add: impl FnOnce(&mut egui::Ui),
) {
    if let Some(title) = title {
        ui.strong(title);
    }
    egui::Frame::new()
        .fill(style::palette(ui.visuals()).group)
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(12, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        });
    ui.add_space(12.0);
}

/// The name of a setting on the left, its control on the right.
pub(crate) fn setting_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    if ui.min_rect().height() > 0.0 {
        rule(ui, 0.0);
    }
    let size = egui::vec2(ui.available_width(), 38.0);
    let row = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(size, row, |ui| {
        ui.set_min_size(size);
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
    });
}

/// A macOS switch. `label` is its name for screen readers.
pub(crate) fn switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(36.0, 20.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let (enabled, value) = (ui.is_enabled(), *on);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, value, label));
    let slide = ui.ctx().animate_bool_responsive(response.id, *on);
    let off = style::palette(ui.visuals()).control_active;
    let radius = rect.height() / 2.0;
    let painter = ui.painter();
    painter.rect_filled(rect, radius, off.lerp_to_gamma(style::ACCENT, slide));
    let ends = rect.shrink(radius).left()..=rect.shrink(radius).right();
    let knob = egui::pos2(egui::lerp(ends, slide), rect.center().y);
    painter.circle_filled(knob, radius - 2.0, egui::Color32::WHITE);
    if response.has_focus() {
        let ring = egui::Stroke::new(2.0, style::palette(ui.visuals()).selection);
        painter.rect_stroke(rect, radius, ring, egui::StrokeKind::Outside);
    }
    response
}

const FORM_LABEL_WIDTH: f32 = 84.0;

/// A labelled slider as in the mockup: the name and value on one line, the
/// slider across the full width below.
pub(crate) fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    step: f64,
) -> bool {
    let mut changed = false;
    ui.add_space(6.0);
    egui::Sides::new().height(20.0).show(
        ui,
        |ui| {
            ui.label(egui::RichText::new(label).size(12.0));
        },
        |ui| {
            changed |= ui
                .add(
                    egui::DragValue::new(value)
                        .range(range.clone())
                        .fixed_decimals(decimals)
                        .speed(step),
                )
                .changed();
        },
    );
    ui.spacing_mut().slider_width = ui.available_width();
    ui.visuals_mut().selection.bg_fill = style::ACCENT;
    changed |= ui
        .add(
            egui::Slider::new(value, range)
                .show_value(false)
                .step_by(step),
        )
        .on_hover_text("Arrow keys move one step. Type the value for fine control.")
        .changed();
    changed
}

/// Centers content of unknown width, using its width from the last frame.
pub(crate) fn centered(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let id = ui.scope_id().with("centered-width");
    let width: f32 = ui.data(|data| data.get_temp(id)).unwrap_or(0.0);
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - width) * 0.5).max(0.0));
        let start = ui.cursor().left();
        add(ui);
        let measured = ui.min_rect().right() - start;
        if (measured - width).abs() > 0.5 {
            ui.data_mut(|data| data.insert_temp(id, measured));
            ui.ctx().request_repaint();
        }
    });
}

/// A disclosure group with a bold title, as inspectors use.
pub(crate) fn disclosure(
    ui: &mut egui::Ui,
    title: &str,
    open: bool,
    add: impl FnOnce(&mut egui::Ui),
) {
    rule(ui, 14.0);
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .id_salt(title)
        .default_open(open)
        .show(ui, add);
}
