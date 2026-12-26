//! The card that sheets, file panels and alerts are drawn on, after the
//! current macOS design: it floats over the dimmed window, is rounded on all
//! sides, and its curve grows with its size.

use egui::{
    vec2, Align, Align2, Button, Color32, Context, CornerRadius, FontId, Frame, Id, Key, Layout,
    Margin, Modal, ModalResponse, Modifiers, RichText, Role, Sense, Stroke, Ui, UiBuilder, Vec2,
    WidgetInfo, Window,
};

use crate::style::{self, ACCENT};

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

/// An alert before the user loses work. `Some(true)` is the button `action`,
/// `Some(false)` is Cancel.
pub(crate) fn destructive_alert(
    ctx: &Context,
    question: &str,
    text: &str,
    action: &str,
) -> Option<bool> {
    let response = sheet(ctx, question, ALERT_WIDTH, |ui| {
        title(ui, question);
        ui.label(text);
        ui.add_space(12.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let agreed = ui.add(destructive_button(action)).clicked();
            let cancel = ui.add(button("Cancel")).clicked();
            (agreed, cancel)
        })
        .inner
    });
    let (agreed, mut cancel) = response.inner;
    if response.is_top_modal {
        cancel |= ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    }
    if agreed {
        Some(true)
    } else {
        cancel.then_some(false)
    }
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

/// A window of a fixed `size` with a sidebar, as in System Settings. The panes
/// scroll, so nothing moves when another one is shown. True when closed.
pub(crate) fn split_window(
    ctx: &Context,
    name: &str,
    size: Vec2,
    sidebar_width: f32,
    sidebar: impl FnOnce(&mut Ui),
    pane: impl FnOnce(&mut Ui),
) -> bool {
    let radius = radius(size);
    let frame = Frame::window(&ctx.global_style())
        .corner_radius(radius)
        .inner_margin(Margin::ZERO);
    let mut closed = false;
    window(ctx, name)
        .frame(frame)
        .resizable(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let (left, right) = rect.split_left_right_at_x(rect.left() + sidebar_width);
            let palette = style::palette(ui.visuals());
            let corners = CornerRadius {
                nw: radius,
                sw: radius,
                ne: 0,
                se: 0,
            };
            ui.painter().rect_filled(left, corners, palette.sidebar);
            let edge = Stroke::new(1.0, palette.separator);
            ui.painter().vline(left.right(), left.y_range(), edge);
            let close = left.left_top() + vec2(20.0, 20.0);
            closed = close_button(ui, close);
            let below = egui::Rect::from_min_max(left.min + vec2(0.0, 40.0), left.max);
            let inside = |rect: egui::Rect| UiBuilder::new().max_rect(rect);
            ui.scope_builder(inside(below.shrink2(vec2(10.0, 0.0))), sidebar);
            // Clear of the round corner, which does not clip what scrolls.
            let clear = Vec2::splat(f32::from(radius) * 0.3);
            let right = egui::Rect::from_min_max(right.min, right.max - clear);
            ui.scope_builder(inside(right), |ui| {
                ui.set_clip_rect(right.intersect(ui.clip_rect()));
                pane(ui);
            });
        });
    closed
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
    let closed = close_button(ui, bar.left_center() + vec2(7.0, 0.0));
    ui.add_space(6.0);
    closed
}

fn close_button(ui: &mut Ui, center: egui::Pos2) -> bool {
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
    close.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_with_a_sidebar_stays_in_place_when_the_pane_changes() {
        let ctx = Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0));
        let size = vec2(640.0, 520.0);
        let shown = |height: f32| {
            // A window has its final size after a few frames.
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..egui::RawInput::default()
                };
                let pane = |ui: &mut Ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.allocate_space(vec2(200.0, height));
                    });
                };
                let mut output = ctx.run_ui(input, |ui| {
                    split_window(ui.ctx(), "Panes", size, 180.0, |_| {}, pane);
                });
                output.textures_delta.clear();
            }
            ctx.memory(|memory| memory.area_rect(Id::unique("Panes")))
                .unwrap()
        };
        let long = shown(2000.0);
        assert!(screen.contains_rect(long), "{long:?}");
        assert!((long.size() - size).abs().max_elem() <= 2.0, "{long:?}");
        assert_eq!(shown(50.0), long);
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
