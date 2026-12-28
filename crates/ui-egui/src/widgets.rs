//! Controls shared by the panels: buttons, rows, separators and groups.

use eframe::egui;
use stitch_application::Turn;
use stitch_domain::edit::Flip;
use stitch_domain::RgbaImage;

use crate::icons::{self, Icon};
use crate::style;

pub(crate) fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// Large buttons are capsules of one height, so that they match side by side.
pub(crate) const BUTTON_HEIGHT: u8 = 28;

/// The large button for what the user most likely wants.
pub(crate) fn prominent(text: &str) -> egui::Button<'_> {
    filled(text, style::ACCENT)
}

/// The large button beside a [`prominent`] one.
pub(crate) fn secondary(text: &str) -> egui::Button<'_> {
    capsule(egui::Button::new(text))
}

/// A large button in a color of its own.
pub(crate) fn filled(text: &str, color: egui::Color32) -> egui::Button<'_> {
    capsule(egui::Button::new(egui::RichText::new(text).color(egui::Color32::WHITE)).fill(color))
}

fn capsule(button: egui::Button<'_>) -> egui::Button<'_> {
    button
        .corner_radius(BUTTON_HEIGHT / 2)
        .min_size(egui::vec2(0.0, f32::from(BUTTON_HEIGHT)))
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

/// Height of a segmented control, and of the form row that holds one. A form
/// row lower than its control puts the label above the control's center.
pub(crate) const SEGMENTED_HEIGHT: f32 = 28.0;
const SEGMENTED_MARGIN: f32 = 2.0;
const SEGMENT_GAP: f32 = 2.0;

/// A segmented control: one choice of a few, drawn as joined buttons.
pub(crate) fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    segments(ui, value, options, 52.0)
}

/// A segmented control with equal segments across the available width.
pub(crate) fn wide_segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let count = options.len() as f32;
    let gaps = 2.0 * SEGMENTED_MARGIN + SEGMENT_GAP * (count - 1.0);
    let width = (ui.available_width() - gaps) / count;
    segments(ui, value, options, width)
}

fn segments<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
    min_width: f32,
) -> bool {
    let palette = style::palette(ui.visuals());
    let mut changed = false;
    egui::Frame::new()
        .fill(palette.control)
        .corner_radius(7)
        .inner_margin(SEGMENTED_MARGIN)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SEGMENT_GAP;
                for (option, label) in options {
                    let selected = *value == *option;
                    let button = egui::Button::new(egui::RichText::new(*label).size(12.0))
                        .fill(if selected {
                            palette.segment
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .corner_radius(5)
                        .min_size(egui::vec2(min_width, 20.0));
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
pub(crate) fn form_row<R>(
    ui: &mut egui::Ui,
    label: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let label_size = egui::vec2(FORM_LABEL_WIDTH, SEGMENTED_HEIGHT);
    form_row_sized(ui, label, label_size, add)
}

/// A form row with a label column of `label_size`. Its height must be at least
/// that of the tallest control.
pub(crate) fn form_row_sized<R>(
    ui: &mut egui::Ui,
    label: &str,
    label_size: egui::Vec2,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(label_size.y);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(label_size, layout, |ui| {
            ui.set_min_width(label_size.x);
            ui.label(egui::RichText::new(label).size(12.0).weak());
        });
        add(ui)
    })
    .inner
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

/// A labelled slider: the name and value on one line, the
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

/// Rotate Left and Rotate Right. Returns the turn of a click.
pub(crate) fn rotate_buttons(ui: &mut egui::Ui, enabled: bool) -> Option<Turn> {
    clicked_button(
        ui,
        enabled,
        [
            (Icon::RotateLeft, "Rotate Left", Turn::Left),
            (Icon::RotateRight, "Rotate Right", Turn::Right),
        ],
    )
}

/// Flip Horizontal and Flip Vertical. Returns the flip of a click.
pub(crate) fn flip_buttons(ui: &mut egui::Ui, enabled: bool) -> Option<Flip> {
    clicked_button(
        ui,
        enabled,
        [
            (Icon::FlipHorizontal, "Flip Horizontal", Flip::Horizontal),
            (Icon::FlipVertical, "Flip Vertical", Flip::Vertical),
        ],
    )
}

/// Hands a picture to the GPU.
pub(crate) fn texture(ctx: &egui::Context, name: String, image: &RgbaImage) -> egui::TextureHandle {
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.pixels(),
    );
    ctx.load_texture(name, color, egui::TextureOptions::LINEAR)
}

fn clicked_button<T>(ui: &mut egui::Ui, enabled: bool, buttons: [(Icon, &str, T); 2]) -> Option<T> {
    let mut clicked = None;
    for (icon, name, action) in buttons {
        if icons::toolbar_button(ui, icon, false, enabled, name).clicked() {
            clicked = Some(action);
        }
    }
    clicked
}

#[cfg(test)]
pub(crate) mod tests {
    use egui::{Context, RawInput, Rect, Ui, WidgetRect};

    use super::*;
    use crate::icons::{toolbar_button, Icon};

    #[test]
    fn two_large_buttons_in_the_center_match() {
        let ctx = Context::default();
        style::apply(&ctx, style::Fonts::default());
        let mut buttons = [Rect::NOTHING; 2];
        let mut middle = 0.0;
        for _ in 0..3 {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                middle = ui.max_rect().center().x;
                centered(ui, |ui| {
                    buttons = [secondary("Short"), prominent("A longer title")]
                        .map(|button| ui.add(button).rect);
                });
            });
            output.textures_delta.clear();
        }
        let [left, right] = buttons;
        assert_eq!(left.y_range(), right.y_range());
        assert!((left.left() + right.right() - 2.0 * middle).abs() <= 1.0);
    }

    /// Shows `add` until its layout is final, then finds the form rows with a
    /// label column of `label_width`: each label with the controls beside it.
    pub(crate) fn form_rows(label_width: f32, mut add: impl FnMut(&mut Ui)) -> Vec<Vec<Rect>> {
        let ctx = Context::default();
        style::apply(&ctx, style::Fonts::default());
        for _ in 0..3 {
            let mut output = ctx.run_ui(RawInput::default(), &mut add);
            output.textures_delta.clear();
        }
        let widgets: Vec<_> = ctx.viewport(|viewport| {
            let layers = viewport.prev_pass.widgets.layers();
            layers.flat_map(|(_, widgets)| widgets.to_vec()).collect()
        });
        let (controls, areas): (Vec<&WidgetRect>, Vec<&WidgetRect>) = widgets
            .iter()
            .partition(|widget| widget.sense.interactive());
        areas
            .iter()
            .filter(|area| (area.rect.width() - label_width).abs() < 0.1)
            .filter_map(|column| {
                let label = controls
                    .iter()
                    .find(|widget| column.rect.contains_rect(widget.rect))?;
                let beside = controls.iter().filter(|widget| {
                    widget.rect.left() >= column.rect.right()
                        && widget.rect.y_range().contains(label.rect.center().y)
                });
                Some(
                    [label]
                        .into_iter()
                        .chain(beside)
                        .map(|it| it.rect)
                        .collect(),
                )
            })
            .collect()
    }

    pub(crate) fn assert_level(rows: &[Vec<Rect>]) {
        for row in rows {
            assert!(row.len() > 1, "a label without a control: {row:?}");
            for control in &row[1..] {
                let offset = control.center().y - row[0].center().y;
                assert!(offset.abs() <= 1.0, "{offset} points off: {row:?}");
            }
        }
    }

    #[test]
    fn inspector_labels_are_level_with_their_controls() {
        let rows = form_rows(FORM_LABEL_WIDTH, |ui| {
            form_row(ui, "Film", |ui| {
                segmented(ui, &mut false, &[(false, "Color"), (true, "B&W")]);
            });
            form_row(ui, "Rotate", |ui| {
                toolbar_button(ui, Icon::RotateLeft, false, true, "Rotate Left");
                ui.add(egui::DragValue::new(&mut 0.0));
            });
            form_row(ui, "Crop", |ui| {
                let _ = ui.button("Crop…");
            });
            form_row(ui, "Invert", |ui| {
                ui.checkbox(&mut false, "");
            });
            form_row(ui, "Name", |ui| {
                ui.text_edit_singleline(&mut String::new());
            });
        });
        assert_eq!(rows.len(), 5);
        assert_level(&rows);
    }
}
