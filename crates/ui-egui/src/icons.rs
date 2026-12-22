//! Toolbar glyphs drawn as vector strokes on a 16×16 grid (see docs/mockups/index.html).

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use egui::{
    pos2, vec2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, Response, Role, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Icon {
    Sidebar,
    Inspector,
    AddPhoto,
    Caret,
    Stitch,
    Hand,
    Eyedropper,
    EyedropperBlack,
    EyedropperWhite,
    Crop,
    RotateLeft,
    RotateRight,
    FlipHorizontal,
    FlipVertical,
    Compare,
    Check,
    Warning,
    ZoomIn,
    ZoomOut,
    Fit,
    Menu,
    Agent,
    Memory,
    Gear,
}

const BUTTON_SIZE: Vec2 = vec2(32.0, 28.0);
const PULL_DOWN_WIDTH: f32 = 42.0;
const GLYPH_SIZE: f32 = 18.0;
/// Toolbar buttons are capsules.
const BUTTON_RADIUS: u8 = 14;

pub(crate) fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    painter.extend(shapes(rect, icon, color));
}

struct Grid {
    origin: Pos2,
    k: f32,
    stroke: Stroke,
    out: Vec<Shape>,
}

impl Grid {
    fn new(rect: Rect, color: Color32) -> Self {
        let side = rect.width().min(rect.height());
        let k = side / 16.0;
        Self {
            origin: rect.center() - Vec2::splat(side / 2.0),
            k,
            stroke: Stroke::new((1.35 * k).max(1.0), color),
            out: Vec::with_capacity(6),
        }
    }

    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.k
    }

    fn seg(&mut self, a: (f32, f32), b: (f32, f32)) {
        let s = Shape::line_segment([self.p(a.0, a.1), self.p(b.0, b.1)], self.stroke);
        self.out.push(s);
    }

    fn line(&mut self, pts: &[(f32, f32)]) {
        let pts = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.out.push(Shape::line(pts, self.stroke));
    }

    fn closed(&mut self, pts: &[(f32, f32)]) {
        let pts = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.out.push(Shape::closed_line(pts, self.stroke));
    }

    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.p(x0, y0), self.p(x1, y1));
        let s = Shape::rect_stroke(rect, r * self.k, self.stroke, StrokeKind::Middle);
        self.out.push(s);
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32) {
        self.out.push(Shape::circle_stroke(
            self.p(cx, cy),
            r * self.k,
            self.stroke,
        ));
    }

    fn dot(&mut self, cx: f32, cy: f32, r: f32, fill: Color32) {
        self.out
            .push(Shape::circle_filled(self.p(cx, cy), r * self.k, fill));
    }

    fn arc_points(&self, pts: &mut Vec<Pos2>, c: (f32, f32), r: f32, a0: f32, a1: f32) {
        let n = ((a1 - a0).abs() * r * self.k / 2.0).ceil().clamp(3.0, 32.0) as usize;
        pts.extend((0..=n).map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            self.p(c.0 + r * a.cos(), c.1 + r * a.sin())
        }));
    }

    fn finish(self) -> Vec<Shape> {
        self.out
    }
}

pub(crate) fn shapes(rect: Rect, icon: Icon, color: Color32) -> Vec<Shape> {
    let mut g = Grid::new(rect, color);
    match icon {
        Icon::Sidebar => {
            g.rect(1.5, 2.5, 14.5, 13.5, 2.0);
            g.seg((6.0, 2.5), (6.0, 13.5));
            g.seg((3.0, 5.0), (4.2, 5.0));
            g.seg((3.0, 7.0), (4.2, 7.0));
        }
        Icon::Inspector => {
            g.rect(1.5, 2.5, 14.5, 13.5, 2.0);
            g.seg((10.0, 2.5), (10.0, 13.5));
            g.seg((11.8, 5.0), (13.0, 5.0));
            g.seg((11.8, 7.0), (13.0, 7.0));
        }
        Icon::AddPhoto => {
            g.rect(1.5, 3.0, 11.5, 12.0, 1.5);
            g.line(&[
                (1.5, 10.0),
                (4.5, 7.0),
                (7.5, 10.0),
                (9.0, 8.5),
                (11.5, 11.0),
            ]);
            g.seg((13.3, 1.5), (13.3, 5.5));
            g.seg((11.3, 3.5), (15.3, 3.5));
        }
        Icon::Caret => g.line(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)]),
        Icon::Stitch => {
            g.rect(1.5, 3.5, 14.5, 12.5, 1.5);
            g.seg((5.8, 3.5), (5.8, 12.5));
            g.seg((10.2, 3.5), (10.2, 12.5));
        }
        Icon::Hand => hand(&mut g),
        Icon::Eyedropper => eyedropper(&mut g),
        Icon::EyedropperBlack | Icon::EyedropperWhite => {
            eyedropper(&mut g);
            let fill = if icon == Icon::EyedropperBlack {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            g.dot(12.5, 12.5, 2.3, fill);
            g.circle(12.5, 12.5, 2.3);
        }
        Icon::Crop => {
            g.line(&[(4.0, 1.5), (4.0, 12.0), (14.5, 12.0)]);
            g.line(&[(1.5, 4.0), (12.0, 4.0), (12.0, 14.5)]);
        }
        Icon::RotateLeft => rotate(&mut g, false),
        Icon::RotateRight => rotate(&mut g, true),
        Icon::FlipHorizontal => flip(&mut g, color, |x, y| (x, y)),
        Icon::FlipVertical => flip(&mut g, color, |x, y| (y, x)),
        Icon::Compare => {
            let r = (2.0 * g.k).round() as u8;
            let half = Rect::from_min_max(g.p(8.0, 2.5), g.p(14.5, 13.5));
            let radius = CornerRadius {
                nw: 0,
                ne: r,
                sw: 0,
                se: r,
            };
            g.out
                .push(Shape::rect_filled(half, radius, color.gamma_multiply(0.35)));
            g.rect(1.5, 2.5, 14.5, 13.5, 2.0);
            g.seg((8.0, 1.0), (8.0, 15.0));
        }
        Icon::Check => g.line(&[(3.0, 8.5), (6.0, 11.5), (13.0, 4.5)]),
        Icon::ZoomIn | Icon::ZoomOut => {
            g.circle(7.0, 7.0, 4.8);
            g.line(&[(10.5, 10.5), (14.0, 14.0)]);
            g.line(&[(5.0, 7.0), (9.0, 7.0)]);
            if icon == Icon::ZoomIn {
                g.line(&[(7.0, 5.0), (7.0, 9.0)]);
            }
        }
        Icon::Fit => {
            g.line(&[(2.0, 6.0), (2.0, 2.0), (6.0, 2.0)]);
            g.line(&[(14.0, 6.0), (14.0, 2.0), (10.0, 2.0)]);
            g.line(&[(2.0, 10.0), (2.0, 14.0), (6.0, 14.0)]);
            g.line(&[(14.0, 10.0), (14.0, 14.0), (10.0, 14.0)]);
        }
        Icon::Menu => {
            g.seg((2.5, 4.0), (13.5, 4.0));
            g.seg((2.5, 8.0), (13.5, 8.0));
            g.seg((2.5, 12.0), (13.5, 12.0));
        }
        Icon::Agent => {
            // Two four-pointed stars.
            for (x, y, tip) in [(6.5, 9.0, 5.0), (12.5, 3.5, 2.5)] {
                let waist = tip * 0.25;
                g.closed(&[
                    (x, y - tip),
                    (x + waist, y - waist),
                    (x + tip, y),
                    (x + waist, y + waist),
                    (x, y + tip),
                    (x - waist, y + waist),
                    (x - tip, y),
                    (x - waist, y - waist),
                ]);
            }
        }
        Icon::Memory => {
            // A chip with its pins.
            g.rect(3.5, 3.5, 12.5, 12.5, 1.5);
            g.rect(6.2, 6.2, 9.8, 9.8, 0.5);
            for at in [5.8, 10.2] {
                g.seg((at, 1.5), (at, 3.5));
                g.seg((at, 12.5), (at, 14.5));
                g.seg((1.5, at), (3.5, at));
                g.seg((12.5, at), (14.5, at));
            }
        }
        Icon::Gear => {
            g.circle(8.0, 8.0, 4.4);
            g.circle(8.0, 8.0, 1.5);
            for tooth in 0..8 {
                let (sin, cos) = (tooth as f32 * PI / 4.0).sin_cos();
                g.seg(
                    (8.0 + 4.4 * cos, 8.0 + 4.4 * sin),
                    (8.0 + 6.4 * cos, 8.0 + 6.4 * sin),
                );
            }
        }
        Icon::Warning => {
            g.circle(8.0, 8.0, 6.5);
            g.seg((8.0, 4.6), (8.0, 8.8));
            g.dot(8.0, 11.2, 0.9, color);
        }
    }
    g.finish()
}

fn eyedropper(g: &mut Grid) {
    g.circle(11.9, 4.1, 2.1);
    g.line(&[(7.9, 5.3), (10.7, 8.1)]);
    g.closed(&[
        (8.8, 6.2),
        (9.8, 7.2),
        (4.0, 13.0),
        (3.0, 13.0),
        (3.0, 12.0),
    ]);
}

fn rotate(g: &mut Grid, clockwise: bool) {
    let mut pts = Vec::with_capacity(40);
    let (cx, a0, a1, tip) = if clockwise {
        (16.0 - 8.29, -0.278, -4.765, 9.0)
    } else {
        (8.29, 3.42, 1.623 + TAU, 7.0)
    };
    g.arc_points(&mut pts, (cx, 8.01), 5.5, a0, a1);
    g.out.push(Shape::line(pts, g.stroke));
    let x = if clockwise { 13.0 } else { 3.0 };
    g.line(&[(x, 2.5), (x, 6.5), (tip, 6.5)]);
}

/// Two mirrored triangles on each side of a dashed axis. `place` maps the
/// left-to-right layout to the drawn one.
fn flip(g: &mut Grid, color: Color32, place: impl Fn(f32, f32) -> (f32, f32)) {
    for (start, end) in [(1.0, 3.0), (5.0, 7.0), (9.0, 11.0), (13.0, 15.0)] {
        g.seg(place(8.0, start), place(8.0, end));
    }
    g.closed(&[place(1.5, 12.5), place(6.0, 3.5), place(6.0, 12.5)]);
    let mirrored = [place(10.0, 3.5), place(14.5, 12.5), place(10.0, 12.5)]
        .map(|(x, y)| g.p(x, y))
        .to_vec();
    g.out.push(Shape::convex_polygon(
        mirrored,
        color.gamma_multiply(0.35),
        g.stroke,
    ));
}

fn hand(g: &mut Grid) {
    let finger = |g: &Grid, x: f32, top: f32, bottom_l: f32, bottom_r: f32| {
        let mut pts = Vec::with_capacity(16);
        pts.push(g.p(x, bottom_l));
        g.arc_points(&mut pts, (x + 1.0, top), 1.0, PI, TAU);
        pts.push(g.p(x + 2.0, bottom_r));
        Shape::line(pts, g.stroke)
    };
    let fingers = [
        finger(g, 5.0, 3.5, 8.0, 7.0),
        finger(g, 7.0, 2.5, 7.0, 7.0),
        finger(g, 9.0, 3.5, 7.0, 8.0),
    ];
    g.out.extend(fingers);

    let mut pts = Vec::with_capacity(48);
    pts.push(g.p(11.0, 8.0));
    g.arc_points(&mut pts, (12.0, 5.5), 1.0, PI, TAU);
    g.arc_points(&mut pts, (8.5, 10.0), 4.5, 0.0, FRAC_PI_2);
    pts.extend([
        g.p(8.0, 14.5),
        g.p(6.2, 14.1),
        g.p(4.8, 12.9),
        g.p(2.6, 10.0),
    ]);
    g.arc_points(&mut pts, (3.4, 9.4), 1.0, 2.5, 4.9);
    pts.push(g.p(5.0, 9.8));
    g.out.push(Shape::line(pts, g.stroke));
}

fn button_fill(ui: &Ui, response: &Response, selected: bool, enabled: bool) -> Color32 {
    let visuals = ui.visuals();
    if enabled && response.is_pointer_button_down_on() {
        visuals.widgets.active.weak_bg_fill
    } else if selected && enabled {
        visuals.selection.bg_fill
    } else if enabled && response.hovered() {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    }
}

fn glyph_color(ui: &Ui, selected: bool, enabled: bool) -> Color32 {
    let visuals = ui.visuals();
    if !enabled {
        crate::style::palette(visuals).tertiary
    } else if selected {
        crate::style::ACCENT
    } else {
        visuals.text_color()
    }
}

fn allocate(ui: &mut Ui, size: Vec2, enabled: bool) -> (Rect, Response) {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    ui.allocate_exact_size(size, sense)
}

/// A borderless toolbar button: 32×28 pt, rounded hover/pressed fill, accent-tinted fill when
/// `selected`, dimmed when disabled.
pub(crate) fn toolbar_button(
    ui: &mut Ui,
    icon: Icon,
    selected: bool,
    enabled: bool,
    tooltip: &str,
) -> Response {
    let (rect, response) = allocate(ui, BUTTON_SIZE, enabled);
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, tooltip));
    if ui.is_rect_visible(rect) {
        let fill = button_fill(ui, &response, selected, enabled);
        let painter = ui.painter();
        painter.rect_filled(rect, BUTTON_RADIUS, fill);
        let glyph = Rect::from_center_size(rect.center(), Vec2::splat(GLYPH_SIZE));
        paint(painter, glyph, icon, glyph_color(ui, selected, enabled));
    }
    response.on_hover_text(tooltip)
}

/// A toolbar button with a small trailing caret, for pull-down menus.
pub(crate) fn pull_down_button(ui: &mut Ui, icon: Icon, enabled: bool, tooltip: &str) -> Response {
    let (rect, response) = allocate(ui, vec2(PULL_DOWN_WIDTH, BUTTON_SIZE.y), enabled);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, tooltip));
    if ui.is_rect_visible(rect) {
        let fill = button_fill(ui, &response, false, enabled);
        let color = glyph_color(ui, false, enabled);
        let painter = ui.painter();
        painter.rect_filled(rect, BUTTON_RADIUS, fill);
        let glyph_center = pos2(rect.left() + 17.0, rect.center().y);
        let glyph = Rect::from_center_size(glyph_center, Vec2::splat(GLYPH_SIZE));
        paint(painter, glyph, icon, color);
        let caret_center = pos2(rect.right() - 8.0, rect.center().y);
        let caret = Rect::from_center_size(caret_center, Vec2::splat(9.0));
        paint(painter, caret, Icon::Caret, color);
    }
    response.on_hover_text(tooltip)
}

/// Toolbar buttons laid out horizontally on a subtle rounded background.
pub(crate) fn toolbar_group<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let fill = crate::style::palette(ui.visuals()).group;
    Frame::new()
        .fill(fill)
        .corner_radius(BUTTON_RADIUS + 2)
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                add(ui)
            })
            .inner
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[Icon] = &[
        Icon::Sidebar,
        Icon::Inspector,
        Icon::AddPhoto,
        Icon::Caret,
        Icon::Stitch,
        Icon::Hand,
        Icon::Eyedropper,
        Icon::EyedropperBlack,
        Icon::EyedropperWhite,
        Icon::Crop,
        Icon::RotateLeft,
        Icon::RotateRight,
        Icon::FlipHorizontal,
        Icon::FlipVertical,
        Icon::Compare,
        Icon::Check,
        Icon::Warning,
        Icon::ZoomIn,
        Icon::ZoomOut,
        Icon::Fit,
        Icon::Menu,
        Icon::Agent,
        Icon::Memory,
        Icon::Gear,
    ];

    #[test]
    fn every_icon_paints_inside_its_rect() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), Vec2::splat(18.0));
        let half_stroke = Grid::new(rect, Color32::WHITE).stroke.width / 2.0;
        let bounds = rect.expand(half_stroke + 0.01);
        for &icon in ALL {
            let shapes = shapes(rect, icon, Color32::WHITE);
            assert!(!shapes.is_empty(), "{icon:?} paints nothing");
            for shape in &shapes {
                let r = shape.visual_bounding_rect();
                assert!(bounds.contains_rect(r), "{icon:?} leaves its rect: {r:?}");
            }
        }
    }
}
