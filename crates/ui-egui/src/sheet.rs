//! The card that sheets, file panels and alerts are drawn on, after the
//! current macOS design: it floats over the dimmed window, is rounded on all
//! sides, and its curve grows with its size.

use egui::{
    vec2, Align2, Button, Color32, Context, FontId, Frame, Id, Margin, Modal, ModalResponse,
    RichText, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, Window,
};

use crate::style::ACCENT;

/// At least the largest radius, so that text never reaches into a corner.
const MARGIN: u8 = 20;
pub(crate) const GROUP_RADIUS: u8 = 8;
/// Width of an alert with a short text.
pub(crate) const ALERT_WIDTH: f32 = 288.0;
const BUTTON_HEIGHT: u8 = 28;

/// Shows `content`, `width` points wide, on a card in the center of the
/// window.
pub(crate) fn sheet<R>(
    ctx: &Context,
    id: &str,
    width: f32,
    content: impl FnOnce(&mut Ui) -> R,
) -> ModalResponse<R> {
    let id = Id::unique(id);
    Modal::new(id).frame(card(ctx, id)).show(ctx, |ui| {
        ui.set_width(width);
        content(ui)
    })
}

/// The card of the window `id`, with the curve for the size it had last.
fn card(ctx: &Context, id: Id) -> Frame {
    let size = ctx
        .memory(|memory| memory.area_rect(id))
        .map_or(Vec2::ZERO, |rect| rect.size());
    Frame::window(&ctx.global_style())
        .corner_radius(radius(size))
        .inner_margin(Margin::same(MARGIN as i8))
}

/// The corner radius for a window of `size`: the same curve on a small alert
/// as on a large panel would make the alert look like an egg.
fn radius(size: Vec2) -> u8 {
    (size.min_elem() * 0.045).clamp(8.0, f32::from(MARGIN)) as u8
}

pub(crate) fn title(ui: &mut Ui, title: &str) {
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).strong());
    });
    ui.add_space(10.0);
}

pub(crate) fn button(text: &str) -> Button<'_> {
    capsule(Button::new(text))
}

/// The button that Return presses.
pub(crate) fn default_button(text: &str) -> Button<'_> {
    capsule(Button::new(RichText::new(text).color(Color32::WHITE)).fill(ACCENT))
}

pub(crate) fn destructive_button(text: &str) -> Button<'_> {
    let red = Color32::from_rgb(255, 59, 48);
    capsule(Button::new(RichText::new(text).color(Color32::WHITE)).fill(red))
}

/// Large buttons are capsules.
fn capsule(button: Button<'_>) -> Button<'_> {
    button
        .corner_radius(BUTTON_HEIGHT / 2)
        .min_size(vec2(84.0, f32::from(BUTTON_HEIGHT)))
}

/// A movable window that opens in the center. Start its content with
/// [`window_title`].
pub(crate) fn window(ctx: &Context, name: &str) -> Window<'static> {
    let id = Id::unique(name);
    Window::new(name.to_owned())
        .id(id)
        .frame(card(ctx, id))
        .title_bar(false)
        .pivot(Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
}

/// A window whose height follows its pane. The top edge stays in place, so
/// that the pane control is under the pointer after a switch.
pub(crate) fn pane_window(ctx: &Context, name: &str, width: f32) -> Window<'static> {
    let content = ctx.content_rect();
    window(ctx, name)
        .pivot(Align2::CENTER_TOP)
        .default_pos(content.center_top() + vec2(0.0, content.height() * 0.1))
        .default_width(width)
        .resizable(false)
}

/// The title with the close button on its leading side. True when closed.
pub(crate) fn window_title(ui: &mut Ui, title: &str) -> bool {
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    ui.painter().text(
        bar.center(),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(13.0),
        ui.visuals().strong_text_color(),
    );
    let center = bar.left_center() + vec2(7.0, 0.0);
    let button = egui::Rect::from_center_size(center, vec2(20.0, 20.0));
    let close = ui.interact(button, ui.scope_id().with("close"), Sense::click());
    close.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Close"));
    ui.painter()
        .circle_filled(center, 7.0, Color32::from_rgb(255, 95, 87));
    if close.hovered() || close.has_focus() {
        let stroke = Stroke::new(1.3, Color32::from_black_alpha(150));
        for tip in [vec2(2.6, 2.6), vec2(2.6, -2.6)] {
            ui.painter()
                .line_segment([center - tip, center + tip], stroke);
        }
    }
    ui.add_space(6.0);
    close.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_with_panes_keeps_its_top_edge_when_the_pane_changes() {
        let ctx = Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0));
        let shown = |height: f32| {
            // The window has its new size after a few frames.
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..egui::RawInput::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    pane_window(ui.ctx(), "Panes", 360.0).show(ui.ctx(), |ui| {
                        window_title(ui, "Panes");
                        ui.allocate_space(vec2(200.0, height));
                    });
                });
                output.textures_delta.clear();
            }
            ctx.memory(|memory| memory.area_rect(Id::unique("Panes")))
                .unwrap()
        };
        let (tall, short) = (shown(440.0), shown(150.0));
        assert!(tall.height() > short.height() + 200.0);
        assert_eq!(tall.left_top(), short.left_top());
        assert_eq!(shown(440.0), tall);
    }

    #[test]
    fn the_curve_grows_with_the_window_and_stays_clear_of_the_text() {
        let radii = [
            vec2(330.0, 140.0),
            vec2(400.0, 260.0),
            vec2(470.0, 400.0),
            vec2(1400.0, 900.0),
        ]
        .map(radius);
        assert!(radii.windows(2).all(|pair| pair[0] < pair[1]), "{radii:?}");
        assert!(radii.iter().all(|radius| *radius <= MARGIN));
        assert_eq!(radius(vec2(1400.0, 140.0)), radii[0]);
    }
}
