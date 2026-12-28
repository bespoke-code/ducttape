//! Rough Arrange: a window where the user places the frames of a panorama
//! by hand.

use eframe::egui;
use stitch_application::orientation::{quarter_turn, Turn};
use stitch_domain::{
    normalized_rotation, rotation_is_identity, ImageId, RoughPlacement, SourceImage,
};
use stitch_ui_core::Workbench;

use crate::sheet;
use crate::widgets::texture;

/// Default horizontal overlap when a rough layout starts.
const ARRANGE_OVERLAP: f32 = 0.15;

struct ArrangeItem {
    id: ImageId,
    name: String,
    /// Top-left corner of the transformed bounds in reference-image pixels.
    position: egui::Vec2,
    /// Source image size after the edit rotation, in pixels.
    source_size: egui::Vec2,
    /// Clockwise placement rotation in degrees.
    rotation: f32,
    /// Placement scale relative to the source pixels.
    zoom: f32,
    texture: egui::TextureHandle,
}

impl ArrangeItem {
    fn placement(&self) -> RoughPlacement {
        RoughPlacement {
            x: self.position.x,
            y: self.position.y,
            rotation: self.rotation,
            zoom: self.zoom,
        }
    }

    fn transformed_size(&self) -> egui::Vec2 {
        let (width, height) = self
            .placement()
            .bounds((self.source_size.x, self.source_size.y));
        egui::vec2(width, height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArrangeLayout {
    Horizontal,
    Vertical,
}

pub(crate) struct ArrangeState {
    items: Vec<ArrangeItem>,
    scale: f32,
    view_zoom: f32,
    /// Scroll offset to apply on the next frame, set by a pinch.
    scroll_to: Option<egui::Vec2>,
    scene: egui::Rect,
    drag: Option<usize>,
    selected: Option<usize>,
    layout: ArrangeLayout,
}

/// How the user leaves the window.
pub(crate) enum ArrangeAction {
    Close,
    /// Stitches with these placements.
    Stitch(Vec<(ImageId, RoughPlacement)>),
}

impl ArrangeState {
    fn reset_layout(&mut self) {
        self.drag = None;
        let extent = self
            .items
            .iter()
            .map(|item| match self.layout {
                ArrangeLayout::Horizontal => item.transformed_size().y,
                ArrangeLayout::Vertical => item.transformed_size().x,
            })
            .fold(0.0_f32, f32::max);
        let mut cursor = 0.0;
        for item in &mut self.items {
            let size = item.transformed_size();
            item.position = match self.layout {
                ArrangeLayout::Horizontal => egui::vec2(cursor, ((extent - size.y) * 0.5).max(0.0)),
                ArrangeLayout::Vertical => egui::vec2(((extent - size.x) * 0.5).max(0.0), cursor),
            };
            cursor += match self.layout {
                ArrangeLayout::Horizontal => size.x,
                ArrangeLayout::Vertical => size.y,
            } * (1.0 - ARRANGE_OVERLAP);
        }
        self.rebuild_scene();
    }

    fn rebuild_scene(&mut self) {
        let mut bounds = egui::Rect::NOTHING;
        for item in &self.items {
            let rect = egui::Rect::from_min_size(
                egui::pos2(item.position.x, item.position.y),
                item.transformed_size(),
            );
            bounds = bounds.union(rect);
        }
        if !bounds.is_positive() {
            bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1.0, 1.0));
        }
        self.scene = bounds.expand2(egui::vec2(
            bounds.width() * 0.25 + 200.0,
            bounds.height() * 0.25 + 200.0,
        ));
    }
}

fn arrange_corners(item: &ArrangeItem, origin: egui::Pos2, scale: f32) -> [egui::Pos2; 4] {
    let placement = item
        .placement()
        .homography((item.source_size.x, item.source_size.y));
    let width = f64::from(item.source_size.x);
    let height = f64::from(item.source_size.y);
    [(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)].map(|(x, y)| {
        let point = placement
            .transform(stitch_domain::Point::new(x, y))
            .unwrap_or_default();
        origin + egui::vec2(point.x as f32, point.y as f32) * scale
    })
}

fn arrange_frame_controls(ui: &mut egui::Ui, state: &mut ArrangeState) -> bool {
    let Some(index) = state.selected else {
        ui.weak("Click a frame to rotate or scale it.");
        return false;
    };
    if index >= state.items.len() {
        state.selected = None;
        return false;
    }
    let reference = index == 0;
    let item = &mut state.items[index];
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Frame {} · {}", index + 1, item.name));
        ui.add_enabled_ui(!reference, |ui| {
            if ui
                .button("Left 90°")
                .on_hover_text("Rotate counter-clockwise")
                .clicked()
            {
                item.rotation = quarter_turn(item.rotation, Turn::Left);
                changed = true;
            }
            if ui
                .button("Right 90°")
                .on_hover_text("Rotate clockwise")
                .clicked()
            {
                item.rotation = quarter_turn(item.rotation, Turn::Right);
                changed = true;
            }
            changed |= ui
                .add(
                    egui::DragValue::new(&mut item.rotation)
                        .speed(0.5)
                        .suffix("°"),
                )
                .changed();
            changed |= ui
                .add(
                    egui::Slider::new(&mut item.zoom, 0.1..=4.0)
                        .logarithmic(true)
                        .text("Scale"),
                )
                .changed();
            if ui.button("Reset Frame").clicked() {
                item.rotation = 0.0;
                item.zoom = 1.0;
                changed = true;
            }
        });
        if reference {
            ui.weak("The reference frame stays fixed.");
        }
    });
    item.rotation = normalized_rotation(item.rotation);
    changed
}

fn draw_arrange(ui: &mut egui::Ui, state: &mut ArrangeState) {
    let viewport = ui.available_size();
    let viewport_rect = egui::Rect::from_min_size(ui.cursor().min, viewport);
    let scale = state.scale * state.view_zoom;
    let scene = state.scene;
    let desired = egui::vec2(
        (scene.width() * scale).max(viewport.x.max(320.0)),
        (scene.height() * scale).max(viewport.y.max(320.0)),
    );
    let mut area = egui::ScrollArea::both().auto_shrink([false, false]);
    if let Some(offset) = state.scroll_to.take() {
        area = area.scroll_offset(offset);
    }
    let output = area.show(ui, |ui| {
        let (response, painter) = ui.allocate_painter(desired, egui::Sense::hover());
        let canvas = response.rect;
        painter.rect_filled(canvas, 0.0, egui::Color32::from_gray(22));
        let scene_px = scene.size() * scale;
        let origin = canvas.min + ((canvas.size() - scene_px) * 0.5) - scene.min.to_vec2() * scale;

        for index in 0..state.items.len() {
            let (id, corners) = {
                let item = &state.items[index];
                (item.id, arrange_corners(item, origin, scale))
            };
            let bounds = egui::Rect::from_points(&corners);
            let sense = if index == 0 {
                egui::Sense::click()
            } else {
                egui::Sense::click_and_drag()
            };
            let interaction =
                ui.interact(bounds, ui.scope_id().with(("arrange-frame", id.0)), sense);
            if interaction.clicked() {
                state.selected = Some(index);
            }
            if index > 0 {
                if interaction.drag_started() {
                    state.drag = Some(index);
                    state.selected = Some(index);
                }
                if interaction.dragged() && state.drag == Some(index) {
                    state.items[index].position += interaction.drag_delta() / scale;
                }
                if interaction.drag_stopped() && state.drag == Some(index) {
                    state.drag = None;
                }
                if interaction.hovered() {
                    ui.ctx().set_cursor_icon(if interaction.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
            }

            let item = &state.items[index];
            let corners = arrange_corners(item, origin, scale);
            let mut mesh = egui::Mesh::with_texture(item.texture.id());
            let uvs = [
                egui::pos2(0.0, 0.0),
                egui::pos2(1.0, 0.0),
                egui::pos2(1.0, 1.0),
                egui::pos2(0.0, 1.0),
            ];
            for (position, uv) in corners.into_iter().zip(uvs) {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: position,
                    uv,
                    color: egui::Color32::WHITE,
                });
            }
            mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
            painter.add(egui::Shape::mesh(mesh));

            let stroke = if state.drag == Some(index) || state.selected == Some(index) {
                egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(255, 200, 60))
            } else if index == 0 {
                egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(90, 170, 240))
            } else {
                egui::Stroke::new(1.0_f32, egui::Color32::from_gray(120))
            };
            painter.add(egui::Shape::closed_line(corners.to_vec(), stroke));
            let caption = if index == 0 {
                format!("1 · {} · reference", item.name)
            } else {
                format!("{} · {}", index + 1, item.name)
            };
            painter.text(
                egui::Rect::from_points(&corners).left_top() + egui::vec2(5.0, 4.0),
                egui::Align2::LEFT_TOP,
                caption,
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
        }
    });

    // Two-finger scrolling pans through the scroll area; a pinch zooms the
    // layout around the pointer.
    let pointer = ui.input(|input| input.pointer.hover_pos());
    let zoom = ui.input(|input| input.zoom_delta());
    if let Some(pointer) = pointer.filter(|pointer| viewport_rect.contains(*pointer)) {
        let view_zoom = (state.view_zoom * zoom).clamp(0.1, 4.0);
        if view_zoom != state.view_zoom {
            let ratio = view_zoom / state.view_zoom;
            let local = pointer - viewport_rect.min;
            let offset = (output.state.clamped_offset() + local) * ratio - local;
            state.view_zoom = view_zoom;
            state.scroll_to = Some(offset.max(egui::Vec2::ZERO));
        }
    }
}

impl ArrangeState {
    /// The frames that a stitch works on now. `thumbnail` gives the picture
    /// of a frame that is not rotated.
    pub(crate) fn new(
        ctx: &egui::Context,
        workbench: &Workbench,
        mut thumbnail: impl FnMut(&SourceImage) -> egui::TextureHandle,
    ) -> Self {
        let roll = workbench.roll();
        let images: Vec<&SourceImage> = workbench
            .arrange_frames()
            .into_iter()
            .filter_map(|id| roll.get(id))
            .collect();
        let rotations: Vec<f32> = images
            .iter()
            .map(|image| workbench.photo_edits(image.id).rotation)
            .collect();
        let sizes: Vec<egui::Vec2> = images
            .iter()
            .map(|image| {
                let (width, height) = workbench.arranged_size(image.id).unwrap_or_default();
                egui::vec2(width, height)
            })
            .collect();
        let first_height = sizes.first().map(|size| size.y).unwrap_or(0.0);
        let mut cursor = 0.0f32;
        let mut items = Vec::with_capacity(images.len());
        for (index, image) in images.iter().enumerate() {
            let source_size = sizes[index];
            let placement = workbench
                .rough_placement(image.id)
                .unwrap_or(RoughPlacement {
                    x: cursor,
                    y: ((first_height - source_size.y) * 0.5).max(0.0),
                    rotation: 0.0,
                    zoom: 1.0,
                });
            let (position, rotation, zoom) = (
                egui::vec2(placement.x, placement.y),
                placement.rotation,
                placement.zoom,
            );
            cursor = position.x
                + placement.bounds((source_size.x, source_size.y)).0 * (1.0 - ARRANGE_OVERLAP);
            let texture = if rotation_is_identity(rotations[index]) {
                thumbnail(image)
            } else {
                let rotated = image.thumbnail.rotated(rotations[index]);
                texture(
                    ctx,
                    format!("arrange-{}-{}", image.id.0, rotations[index].to_bits()),
                    &rotated,
                )
            };
            items.push(ArrangeItem {
                id: image.id,
                name: image.name.clone(),
                position,
                source_size,
                rotation,
                zoom,
                texture,
            });
        }
        let max_side = sizes
            .iter()
            .map(|size| size.x.max(size.y))
            .fold(0.0_f32, f32::max)
            .max(1.0);
        let scale = (320.0 / max_side).clamp(0.01, 1.0);
        let mut state = ArrangeState {
            items,
            scale,
            view_zoom: 1.0,
            scroll_to: None,
            scene: egui::Rect::NOTHING,
            drag: None,
            selected: None,
            layout: ArrangeLayout::Horizontal,
        };
        state.rebuild_scene();
        state
    }

    /// Shows the window and returns how the user leaves it, once they do.
    pub(crate) fn show(&mut self, ctx: &egui::Context) -> Option<ArrangeAction> {
        let mut action = None;
        sheet::window(ctx, "Rough Arrange")
            .default_size(egui::vec2(860.0, 620.0))
            .resizable(true)
            .show(ctx, |ui| {
                if sheet::window_title(ui, "Rough Arrange") {
                    action = Some(ArrangeAction::Close);
                }
                ui.weak("Drag the frames until they overlap. The first frame stays in place.");
                let mut layout = None;
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Row").clicked() {
                        layout = Some(ArrangeLayout::Horizontal);
                    }
                    if ui.button("Column").clicked() {
                        layout = Some(ArrangeLayout::Vertical);
                    }
                    if ui.button("Apply and Stitch").clicked() {
                        action = Some(ArrangeAction::Stitch(self.placements()));
                    }
                });
                if let Some(layout) = layout {
                    self.layout = layout;
                    self.reset_layout();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("View Zoom");
                    if ui.button("−").clicked() {
                        self.view_zoom = (self.view_zoom / 1.25).clamp(0.1, 4.0);
                    }
                    ui.add(
                        egui::Slider::new(&mut self.view_zoom, 0.1..=4.0)
                            .logarithmic(true)
                            .show_value(false),
                    );
                    if ui.button("+").clicked() {
                        self.view_zoom = (self.view_zoom * 1.25).clamp(0.1, 4.0);
                    }
                    if ui.button("Fit").clicked() {
                        self.view_zoom = 1.0;
                    }
                });
                if arrange_frame_controls(ui, self) {
                    self.rebuild_scene();
                }
                ui.separator();
                draw_arrange(ui, self);
            });
        action
    }

    fn placements(&self) -> Vec<(ImageId, RoughPlacement)> {
        self.items
            .iter()
            .map(|item| (item.id, item.placement()))
            .collect()
    }
}
