//! The canvas: the photo on the GPU, zoom and pan, and the overlays.

use eframe::egui;
use stitch_domain::{CropHandle, ImageId, RgbaImage};
use stitch_renderer_wgpu::PreviewRenderer;
use stitch_ui_core::{PreviewInfo, RollItem, StitchState};

use crate::app::DucttapeApp;
use crate::command::Command;
use crate::crop::{
    crop_cursor, crop_hit, draw_crop_grid, draw_crop_rect, position_in_photo, selection_on_screen,
    smallest_selection, StraightenBar,
};
use crate::icons::{self, Icon};
use crate::inspector::Picker;
use crate::style;
use crate::widgets::{centered, prominent, secondary};

pub(crate) struct PreviewState {
    pub(crate) zoom: f32,
    pub(crate) pan: egui::Vec2,
    shown: Option<Shown>,
    fitted: egui::Vec2,
    /// True while the user drags the straighten slider.
    straightening: bool,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            shown: None,
            fitted: egui::Vec2::ZERO,
            straightening: false,
        }
    }
}

/// How far beside 1 the steps of Zoom In and Zoom Out can end. It is much less
/// than a slow pinch changes in a frame.
const ZOOM_ROUNDING: f32 = 1e-5;

/// What the zoom and the position on the canvas are for.
#[derive(Clone, Copy)]
struct Shown {
    photo: Option<RollItem>,
    size: egui::Vec2,
    cropping: bool,
}

impl Shown {
    /// Measures the photo and not its picture: a sharper picture with more
    /// pixels takes the place of the first one while the photo is on screen.
    fn new(photo: Option<RollItem>, preview: &PreviewInfo, cropping: bool) -> Self {
        Self {
            photo,
            size: egui::vec2(preview.size.0 as f32, preview.size.1 as f32),
            cropping,
        }
    }
}

impl PreviewState {
    /// Fits another photo, or one with another size, into the canvas. Returns
    /// the size that a zoom of 1 fits into it. In crop mode the photo gets
    /// larger with each step of the straighten slider. A zoomed photo keeps
    /// the fit that it had, so that it only turns.
    fn show(&mut self, shown: Shown) -> egui::Vec2 {
        let same = self.shown.is_some_and(|before| {
            before.photo == shown.photo
                && (before.size == shown.size || before.cropping && shown.cropping)
        });
        if !same || (self.zoom - 1.0).abs() < ZOOM_ROUNDING {
            self.zoom = 1.0;
        }
        if !same {
            self.pan = egui::Vec2::ZERO;
        }
        if self.zoom == 1.0 {
            self.fitted = shown.size;
        }
        self.shown = Some(shown);
        self.fitted
    }
}

struct PreviewCallback {
    pub(crate) image: Option<std::sync::Arc<RgbaImage>>,
    pub(crate) revision: u64,
    pub(crate) ndc_rect: [f32; 4],
}

impl egui_wgpu::CallbackTrait for PreviewCallback {
    fn prepare(
        &self,
        device: &egui_wgpu::wgpu::Device,
        queue: &egui_wgpu::wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut egui_wgpu::wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<egui_wgpu::wgpu::CommandBuffer> {
        if let Some(renderer) = resources.get_mut::<PreviewRenderer>() {
            renderer.prepare(
                device,
                queue,
                self.image.as_ref(),
                self.revision,
                self.ndc_rect,
            );
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut egui_wgpu::wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(renderer) = resources.get::<PreviewRenderer>() {
            // egui-wgpu sets the viewport but not the scissor for callbacks.
            // Clip the image to the central panel so a zoomed image cannot
            // paint over the side panels.
            let clip = info.clip_rect_in_pixels();
            let screen = [info.screen_size_px[0] as i32, info.screen_size_px[1] as i32];
            let min_x = clip.left_px.max(0);
            let min_y = clip.top_px.max(0);
            let max_x = (clip.left_px + clip.width_px).min(screen[0]);
            let max_y = (clip.top_px + clip.height_px).min(screen[1]);
            if max_x > min_x && max_y > min_y {
                pass.set_scissor_rect(
                    min_x as u32,
                    min_y as u32,
                    (max_x - min_x) as u32,
                    (max_y - min_y) as u32,
                );
                renderer.paint(pass);
            }
        }
    }
}

const MIN_PREVIEW_ZOOM: f32 = 0.1;

const MAX_PREVIEW_ZOOM: f32 = 20.0;

/// Trackpad and mouse input for a zoomable view, following macOS conventions:
/// two-finger scrolling pans (with system momentum), pinching or
/// Command-scrolling zooms, and a mouse wheel without a modifier zooms too,
/// since a wheel has no other use in a photo viewer.
struct ViewGesture {
    pub(crate) pan: egui::Vec2,
    pub(crate) zoom: f32,
    pub(crate) pointer: Option<egui::Pos2>,
}

impl ViewGesture {
    fn read(ui: &egui::Ui) -> Self {
        ui.input(|input| {
            let mut pan = egui::Vec2::ZERO;
            let mut zoom = input.zoom_delta();
            for event in &input.events {
                let egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                if modifiers.command || modifiers.ctrl {
                    // egui already turned this into zoom_delta.
                    continue;
                }
                match unit {
                    egui::MouseWheelUnit::Point => pan += *delta,
                    egui::MouseWheelUnit::Line => zoom *= (delta.y * 0.12).exp(),
                    egui::MouseWheelUnit::Page => zoom *= (delta.y * 0.5).exp(),
                }
            }
            Self {
                pan,
                zoom,
                pointer: input.pointer.hover_pos(),
            }
        })
    }
}

/// Projects the visible part of the image into the callback viewport.
fn rect_in_ndc(image_rect: egui::Rect, viewport: egui::Rect) -> [f32; 4] {
    let width = viewport.width().max(1.0);
    let height = viewport.height().max(1.0);
    [
        (image_rect.left() - viewport.left()) / width * 2.0 - 1.0,
        1.0 - (image_rect.top() - viewport.top()) / height * 2.0,
        (image_rect.right() - viewport.left()) / width * 2.0 - 1.0,
        1.0 - (image_rect.bottom() - viewport.top()) / height * 2.0,
    ]
}

fn fit_size(texture: egui::Vec2, bounds: egui::Vec2) -> egui::Vec2 {
    if texture.x <= 0.0 || texture.y <= 0.0 {
        return bounds;
    }
    let scale = (bounds.x / texture.x).min(bounds.y / texture.y);
    texture * scale
}

/// winit has no file drops on Wayland. It selects Wayland by these variables.
fn on_wayland() -> bool {
    cfg!(target_os = "linux")
        && ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

impl DucttapeApp {
    /// What the canvas shows when there is no photo to preview: the frames of
    /// an unstitched panorama, or several selected frames, with a card that
    /// offers the next step.
    pub(crate) fn stage(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) -> bool {
        let selection = self.sidebar.selection.clone();
        let multiple = selection.len() > 1;
        let panorama = match self.workbench.shown_photo() {
            Some(RollItem::Panorama(id)) if self.workbench.result().is_none() => Some(id),
            _ => None,
        };
        if !multiple && panorama.is_none() {
            return false;
        }
        let view = self.workbench.roll_view();
        let row = panorama.and_then(|id| view.panoramas.iter().find(|row| row.id == id));
        let frames: Vec<ImageId> = if multiple {
            selection.clone()
        } else {
            row.map(|row| row.frames.iter().map(|frame| frame.id).collect())
                .unwrap_or_default()
        };
        let textures: Vec<egui::TextureHandle> = frames
            .iter()
            .filter_map(|id| self.thumbnail_of(ctx, *id))
            .collect();
        let mut command = None;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.18).max(12.0));
            let columns = textures.len().clamp(1, 4);
            let cell = ((ui.available_width() - 80.0) / columns as f32).clamp(80.0, 180.0);
            let tint = if multiple {
                egui::Color32::WHITE
            } else {
                egui::Color32::from_white_alpha(150)
            };
            for row in textures.chunks(columns) {
                let sizes: Vec<egui::Vec2> = row
                    .iter()
                    .map(|texture| fit_size(texture.size_vec2(), egui::vec2(cell, cell)))
                    .collect();
                let width =
                    sizes.iter().map(|size| size.x).sum::<f32>() + 6.0 * (sizes.len() as f32 - 1.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(((ui.available_width() - width) * 0.5).max(0.0));
                    for (texture, size) in row.iter().zip(sizes) {
                        ui.add(egui::Image::new(texture).fit_to_exact_size(size).tint(tint));
                    }
                });
            }
            ui.add_space(16.0);
            egui::Frame::group(ui.style())
                .corner_radius(8)
                .inner_margin(egui::Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    ui.set_max_width(360.0);
                    ui.vertical_centered(|ui| {
                        if multiple {
                            ui.strong(format!("{} frames selected", frames.len()));
                            ui.label("Group them to stitch them into one photo.");
                            if ui
                                .add_enabled(
                                    self.can_run(Command::NewPanorama),
                                    prominent(Command::NewPanorama.menu_title()),
                                )
                                .clicked()
                            {
                                command = Some(Command::NewPanorama);
                            }
                            return;
                        }
                        let Some(row) = row else {
                            return;
                        };
                        match &row.state {
                            StitchState::Failed(_) => {
                                ui.strong(format!("{} could not be stitched", row.name));
                                ui.label(
                                    "One frame shares no detail the app can match. \
                                     Place the frames by hand, then stitch again.",
                                );
                                if ui.add(prominent("Rough Arrange…")).clicked() {
                                    command = Some(Command::RoughArrange);
                                }
                            }
                            StitchState::Queued | StitchState::Stitching => {
                                ui.strong(if row.state == StitchState::Queued {
                                    "Waiting to stitch…"
                                } else {
                                    "Stitching…"
                                });
                                if let (StitchState::Stitching, Some(progress)) =
                                    (&row.state, self.progress())
                                {
                                    ui.add(egui::ProgressBar::new(progress).desired_width(220.0));
                                }
                                ui.weak("You can keep editing other photos.");
                            }
                            StitchState::NotStitched | StitchState::Stitched => {
                                ui.strong("Not stitched yet");
                                ui.label(format!(
                                    "{} frames. The app finds how they fit together.",
                                    row.frames.len()
                                ));
                                centered(ui, |ui| {
                                    if ui
                                        .add_enabled(
                                            self.can_run(Command::StitchAll),
                                            secondary("Stitch All"),
                                        )
                                        .clicked()
                                    {
                                        command = Some(Command::StitchAll);
                                    }
                                    if ui
                                        .add_enabled(
                                            self.can_run(Command::Stitch),
                                            prominent("Stitch Panorama"),
                                        )
                                        .clicked()
                                    {
                                        command = Some(Command::Stitch);
                                    }
                                });
                            }
                        }
                    });
                });
        });
        if let Some(command) = command {
            self.run_command(ctx, command);
        }
        true
    }

    pub(crate) fn preview_area(&mut self, ui: &mut egui::Ui) {
        let cropping = self.workbench.is_cropping();
        let crop_preview = if cropping {
            self.workbench.crop_preview()
        } else {
            None
        };
        let preview = if cropping {
            crop_preview.as_ref().map(|preview| preview.info())
        } else {
            self.workbench.preview()
        };
        let Some(preview) = preview else {
            ui.centered_and_justified(|ui| {
                ui.weak(if cfg!(target_os = "macos") {
                    "Drag scans here, or choose File ▸ Add Images."
                } else if on_wayland() {
                    "Click Add Images in the toolbar."
                } else {
                    "Drag scans here, or click Add Images in the toolbar."
                });
            });
            return;
        };

        let available = ui.available_size();
        let shown = Shown::new(self.workbench.shown_photo(), &preview, cropping);
        let photo_size = shown.size;
        let fitted = self.preview.show(shown);

        let (response, painter) = ui.allocate_painter(available, egui::Sense::click_and_drag());
        let viewport = response.rect;

        let fit = (viewport.size() / fitted).min_elem().max(0.0001);
        let scale = fit * self.preview.zoom;
        // How large the fitted view shows a pixel of the picture.
        let pixel = fit * photo_size.x / preview.image.width() as f32;
        let display = photo_size * scale;
        let center = viewport.center() + self.preview.pan;
        let image_rect = egui::Rect::from_center_size(center, display);

        let visible = image_rect.intersect(viewport);
        if visible.is_positive() {
            let ndc_rect = rect_in_ndc(image_rect, visible);
            painter.add(egui_wgpu::Callback::new_paint_callback(
                visible,
                PreviewCallback {
                    image: Some(preview.image.clone()),
                    revision: preview.revision ^ u64::from(cropping) << 62,
                    ndc_rect,
                },
            ));
        }

        if cropping {
            let straighten_rect = egui::Rect::from_center_size(
                egui::pos2(viewport.center().x, viewport.bottom() - 84.0),
                egui::vec2(viewport.width().min(380.0), 40.0),
            );
            let pointer = ui
                .input(|input| input.pointer.latest_pos())
                .filter(|position| !straighten_rect.contains(*position));
            let selection = self
                .workbench
                .crop_selection()
                .map(|selection| selection_on_screen(selection, image_rect));
            if let Some(rect) = selection {
                if let Some(position) = pointer {
                    let cursor = crop_hit(rect, position)
                        .map(crop_cursor)
                        .unwrap_or(egui::CursorIcon::Crosshair);
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(cursor);
                    }
                }
                if self.preview.straightening {
                    draw_crop_grid(&painter, rect, 9);
                } else if self.workbench.is_dragging_crop() {
                    draw_crop_grid(&painter, rect, 3);
                }
                draw_crop_rect(&painter, rect, true);
            } else if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }

            let pressed = response.hovered() && ui.input(|input| input.pointer.primary_pressed());
            if pressed {
                if let Some(position) = pointer.filter(|position| image_rect.contains(*position)) {
                    let handle = selection
                        .and_then(|rect| crop_hit(rect, position))
                        .unwrap_or(CropHandle::New);
                    self.workbench
                        .begin_crop_drag(handle, position_in_photo(position, image_rect));
                }
            }
            if !ui.input(|input| input.pointer.primary_down()) {
                self.workbench.end_crop_drag();
            } else if let Some(position) = pointer {
                self.workbench.drag_crop(
                    position_in_photo(position, image_rect),
                    smallest_selection(image_rect),
                );
            }
            let bar = StraightenBar::show(ui, straighten_rect, self.workbench.current_edits());
            self.preview.straightening = bar.dragged;
            if let Some(edits) = bar.edits {
                self.workbench.update_current_edits(edits);
            }
        } else {
            self.preview.straightening = false;
            if response.dragged() {
                self.preview.pan += response.drag_delta();
            }
        }
        if response.hovered() {
            let gesture = ViewGesture::read(ui);
            let anchor = gesture.pointer.unwrap_or(viewport.center());
            let mut zoom = self.preview.zoom * gesture.zoom;
            if response.double_clicked() && !cropping && self.picker.is_none() {
                // Like Photos and Preview: double-click toggles between the
                // fitted view and actual pixels around the clicked point.
                let actual = (1.0 / pixel).max(1.0);
                zoom = if self.preview.zoom < actual * 0.99 {
                    actual
                } else {
                    1.0
                };
            }
            zoom = zoom.clamp(MIN_PREVIEW_ZOOM, (8.0 / pixel).max(MAX_PREVIEW_ZOOM));
            if zoom != self.preview.zoom {
                let ratio = zoom / self.preview.zoom;
                let image_center = viewport.center() + self.preview.pan;
                let center = anchor - (anchor - image_center) * ratio;
                self.preview.pan = center - viewport.center();
                self.preview.zoom = zoom;
            }
            self.preview.pan += gesture.pan;
            if zoom <= 1.0 && gesture.zoom < 1.0 {
                // Zooming out past the fitted view recentres the photo.
                self.preview.pan *= 0.8;
            }
        }
        // Keep part of the photo in view, however far it is dragged.
        let display = photo_size * fit * self.preview.zoom;
        let limit = (display + viewport.size()) * 0.5 - egui::vec2(48.0, 48.0);
        self.preview.pan = self
            .preview
            .pan
            .clamp(-limit.max(egui::Vec2::ZERO), limit.max(egui::Vec2::ZERO));

        if self.picker.is_some() && !cropping && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if let Some(picker) = self.picker.filter(|_| !cropping && response.clicked()) {
            if let Some(position) = response.interact_pointer_pos() {
                if image_rect.contains(position) {
                    let x = (position.x - image_rect.left()) / image_rect.width();
                    let y = (position.y - image_rect.top()) / image_rect.height();
                    let picked = match picker {
                        Picker::FilmBase => self.workbench.pick_film_base(x, y),
                        Picker::Tone(point) => self.workbench.pick_tone_point(point, x, y),
                    };
                    if picked {
                        self.picker = None;
                    }
                }
            }
        }
        self.canvas_overlays(ui, viewport, &preview.label, photo_size);
    }

    /// A chip naming the photo and a HUD with the zoom controls, floating
    /// over the canvas.
    fn canvas_overlays(
        &mut self,
        ui: &mut egui::Ui,
        viewport: egui::Rect,
        label: &str,
        size: egui::Vec2,
    ) {
        let palette = style::palette(ui.visuals());
        let overlay = |radius: u8, margin: egui::Margin| {
            egui::Frame::new()
                .fill(palette.hud)
                .stroke(egui::Stroke::new(1.0, palette.separator))
                .corner_radius(radius)
                .inner_margin(margin)
        };

        let chip = egui::RichText::new(format!("{label} · {} × {}", size.x, size.y))
            .size(11.0)
            .color(palette.secondary);
        let chip_rect = egui::Rect::from_min_size(
            viewport.min + egui::vec2(14.0, 14.0),
            egui::vec2(viewport.width() - 28.0, 22.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(chip_rect), |ui| {
            overlay(6, egui::Margin::symmetric(8, 3))
                .show(ui, |ui| ui.add(egui::Label::new(chip).truncate()));
        });

        let hud_rect = egui::Rect::from_center_size(
            egui::pos2(viewport.center().x, viewport.bottom() - 36.0),
            egui::vec2(156.0, 36.0),
        );
        let mut command = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(hud_rect), |ui| {
            overlay(18, egui::Margin::same(4))
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 20,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(64),
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if icons::toolbar_button(
                            ui,
                            Icon::ZoomOut,
                            false,
                            true,
                            &self.tooltip(Command::ZoomOut),
                        )
                        .clicked()
                        {
                            command = Some(Command::ZoomOut);
                        }
                        ui.add_sized(
                            [44.0, 28.0],
                            egui::Label::new(
                                egui::RichText::new(format!("{:.0}%", self.preview.zoom * 100.0))
                                    .size(12.0)
                                    .color(palette.secondary),
                            ),
                        );
                        for (icon, zoom) in [
                            (Icon::ZoomIn, Command::ZoomIn),
                            (Icon::Fit, Command::ZoomToFit),
                        ] {
                            if icons::toolbar_button(ui, icon, false, true, &self.tooltip(zoom))
                                .clicked()
                            {
                                command = Some(zoom);
                            }
                        }
                    });
                });
        });
        if let Some(command) = command {
            let ctx = ui.ctx().clone();
            self.run_command(&ctx, command);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(cropping: bool, width: f32, height: f32) -> Shown {
        Shown {
            photo: None,
            size: egui::vec2(width, height),
            cropping,
        }
    }

    #[test]
    fn a_zoomed_photo_keeps_its_view_while_it_is_straightened() {
        let mut view = PreviewState::default();
        let upright = shown(true, 2000.0, 1000.0);
        view.show(upright);
        view.zoom = 2.5;
        view.pan = egui::vec2(120.0, -40.0);
        // The box around the photo grows with the angle.
        for (width, height) in [(2017.0, 1035.0), (2060.0, 1500.0), (2121.0, 2121.0)] {
            assert_eq!(view.show(shown(true, width, height)), upright.size);
            assert_eq!((view.zoom, view.pan), (2.5, egui::vec2(120.0, -40.0)));
        }

        // Zoom Out and Zoom In as often is the fitted view again.
        view.zoom = 0.999_999_9;
        assert_eq!(view.show(shown(true, 2060.0, 1500.0)).y, 1500.0);

        // A slow pinch starts with a tiny step.
        view.zoom = 1.0005;
        view.show(shown(true, 2060.0, 1500.0));
        assert_eq!(view.zoom, 1.0005);

        // Zoom to Fit fits the photo as it lies now.
        view.zoom = 1.0;
        assert_eq!(view.show(shown(true, 2121.0, 2121.0)).y, 2121.0);

        view.zoom = 2.5;
        let another = Shown {
            photo: Some(RollItem::Single(ImageId(1))),
            ..upright
        };
        view.show(another);
        assert_eq!((view.zoom, view.pan), (1.0, egui::Vec2::ZERO));

        // Done shows another part of the photo.
        view.show(upright);
        view.zoom = 2.5;
        view.show(shown(false, 900.0, 700.0));
        assert_eq!((view.zoom, view.pan), (1.0, egui::Vec2::ZERO));
    }

    #[test]
    fn a_fitted_photo_stays_fitted_while_it_is_straightened() {
        let mut view = PreviewState::default();
        for (width, height) in [(2000.0, 1000.0), (2060.0, 1500.0)] {
            assert_eq!(
                view.show(shown(true, width, height)),
                egui::vec2(width, height)
            );
            assert_eq!(view.zoom, 1.0);
        }
    }

    #[test]
    fn a_zoomed_photo_keeps_its_view_when_a_sharper_picture_arrives() {
        for cropping in [false, true] {
            let mut view = PreviewState::default();
            let views = [320, 2400].map(|width| {
                let height = width * 2 / 3;
                let pixels = vec![0; (width * height * 4) as usize];
                let preview = PreviewInfo {
                    image: RgbaImage::new(width, height, pixels).unwrap().into(),
                    label: String::new(),
                    revision: 0,
                    size: (3000, 2000),
                };
                let fitted = view.show(Shown::new(None, &preview, cropping));
                if width == 320 {
                    view.zoom = 3.0;
                }
                (fitted, view.zoom)
            });
            assert_eq!(views, [(egui::vec2(3000.0, 2000.0), 3.0); 2]);
        }
    }
}
