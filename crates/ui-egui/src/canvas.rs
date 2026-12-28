//! The canvas: the photo on the GPU, zoom and pan, crop mode and the overlays.

use eframe::egui;
use stitch_domain::{CropHandle, EditSettings, RgbaImage};
use stitch_renderer_wgpu::PreviewRenderer;
use stitch_ui_core::{PreviewInfo, RollItem, Workbench};

use crate::command::Command;
use crate::crop::{
    crop_cursor, crop_hit, draw_crop_grid, draw_crop_rect, position_in_photo, selection_on_screen,
    smallest_selection, StraightenBar,
};
use crate::icons::{self, Icon};
use crate::inspector::Picker;
use crate::style;

/// What the user does on the canvas.
pub(crate) enum CanvasAction {
    BeginCropDrag(CropHandle, (f32, f32)),
    /// The pointer and the smallest selection, as fractions of the photo.
    DragCrop((f32, f32), (f32, f32)),
    EndCropDrag,
    Edit(EditSettings),
    /// A click for the picker, as a fraction of the photo.
    Pick(f32, f32),
    Run(Command),
}

/// How the canvas shows the photo.
pub(crate) struct Canvas {
    zoom: f32,
    pan: egui::Vec2,
    shown: Option<Shown>,
    fitted: egui::Vec2,
    /// True while the user drags the straighten slider.
    straightening: bool,
}

impl Default for Canvas {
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

impl Canvas {
    /// Fits another photo, or one with another size, into the canvas. Returns
    /// the size that a zoom of 1 fits into it. In crop mode the photo gets
    /// larger with each step of the straighten slider. A zoomed photo keeps
    /// the fit that it had, so that it only turns.
    fn fit(&mut self, shown: Shown) -> egui::Vec2 {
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

/// What one step of Zoom In multiplies.
const ZOOM_STEP: f32 = 1.25;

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

/// winit has no file drops on Wayland. It selects Wayland by these variables.
fn on_wayland() -> bool {
    cfg!(target_os = "linux")
        && ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

impl Canvas {
    pub(crate) fn zoom_in(&mut self) {
        self.zoom = (self.zoom * ZOOM_STEP).min(MAX_PREVIEW_ZOOM);
    }

    pub(crate) fn zoom_out(&mut self) {
        self.zoom = (self.zoom / ZOOM_STEP).max(MIN_PREVIEW_ZOOM);
    }

    pub(crate) fn zoom_to_fit(&mut self) {
        self.zoom = 1.0;
        self.pan = egui::Vec2::ZERO;
    }

    /// Shows the photo and returns what the user did there, in order.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        workbench: &Workbench,
        picker: Option<Picker>,
    ) -> Vec<CanvasAction> {
        let mut actions = Vec::new();
        let cropping = workbench.is_cropping();
        let crop_preview = if cropping {
            workbench.crop_preview()
        } else {
            None
        };
        let preview = if cropping {
            crop_preview.as_ref().map(|preview| preview.info())
        } else {
            workbench.preview()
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
            return actions;
        };

        let available = ui.available_size();
        let shown = Shown::new(workbench.shown_photo(), &preview, cropping);
        let photo_size = shown.size;
        let fitted = self.fit(shown);

        let (response, painter) = ui.allocate_painter(available, egui::Sense::click_and_drag());
        let viewport = response.rect;

        let fit = (viewport.size() / fitted).min_elem().max(0.0001);
        let scale = fit * self.zoom;
        // How large the fitted view shows a pixel of the picture.
        let pixel = fit * photo_size.x / preview.image.width() as f32;
        let display = photo_size * scale;
        let center = viewport.center() + self.pan;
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
            let selection = workbench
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
                if self.straightening {
                    draw_crop_grid(&painter, rect, 9);
                } else if workbench.is_dragging_crop() {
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
                    actions.push(CanvasAction::BeginCropDrag(
                        handle,
                        position_in_photo(position, image_rect),
                    ));
                }
            }
            if !ui.input(|input| input.pointer.primary_down()) {
                actions.push(CanvasAction::EndCropDrag);
            } else if let Some(position) = pointer {
                actions.push(CanvasAction::DragCrop(
                    position_in_photo(position, image_rect),
                    smallest_selection(image_rect),
                ));
            }
            let bar = StraightenBar::show(ui, straighten_rect, workbench.current_edits());
            self.straightening = bar.dragged;
            actions.extend(bar.edits.map(CanvasAction::Edit));
        } else {
            self.straightening = false;
            if response.dragged() {
                self.pan += response.drag_delta();
            }
        }
        if response.hovered() {
            let gesture = ViewGesture::read(ui);
            let anchor = gesture.pointer.unwrap_or(viewport.center());
            let mut zoom = self.zoom * gesture.zoom;
            if response.double_clicked() && !cropping && picker.is_none() {
                // Like Photos and Preview: double-click toggles between the
                // fitted view and actual pixels around the clicked point.
                let actual = (1.0 / pixel).max(1.0);
                zoom = if self.zoom < actual * 0.99 {
                    actual
                } else {
                    1.0
                };
            }
            zoom = zoom.clamp(MIN_PREVIEW_ZOOM, (8.0 / pixel).max(MAX_PREVIEW_ZOOM));
            if zoom != self.zoom {
                let ratio = zoom / self.zoom;
                let image_center = viewport.center() + self.pan;
                let center = anchor - (anchor - image_center) * ratio;
                self.pan = center - viewport.center();
                self.zoom = zoom;
            }
            self.pan += gesture.pan;
            if zoom <= 1.0 && gesture.zoom < 1.0 {
                // Zooming out past the fitted view recentres the photo.
                self.pan *= 0.8;
            }
        }
        // Keep part of the photo in view, however far it is dragged.
        let display = photo_size * fit * self.zoom;
        let limit = (display + viewport.size()) * 0.5 - egui::vec2(48.0, 48.0);
        self.pan = self
            .pan
            .clamp(-limit.max(egui::Vec2::ZERO), limit.max(egui::Vec2::ZERO));

        if picker.is_some() && !cropping && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if picker.is_some() && !cropping && response.clicked() {
            if let Some(position) = response.interact_pointer_pos() {
                if image_rect.contains(position) {
                    let x = (position.x - image_rect.left()) / image_rect.width();
                    let y = (position.y - image_rect.top()) / image_rect.height();
                    actions.push(CanvasAction::Pick(x, y));
                }
            }
        }
        let command = self.overlays(ui, viewport, &preview.label, photo_size);
        actions.extend(command.map(CanvasAction::Run));
        actions
    }

    /// A chip naming the photo and a HUD with the zoom controls, floating
    /// over the canvas.
    fn overlays(
        &self,
        ui: &mut egui::Ui,
        viewport: egui::Rect,
        label: &str,
        size: egui::Vec2,
    ) -> Option<Command> {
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
                            &Command::ZoomOut.tooltip(Command::ZoomOut.menu_title()),
                        )
                        .clicked()
                        {
                            command = Some(Command::ZoomOut);
                        }
                        ui.add_sized(
                            [44.0, 28.0],
                            egui::Label::new(
                                egui::RichText::new(format!("{:.0}%", self.zoom * 100.0))
                                    .size(12.0)
                                    .color(palette.secondary),
                            ),
                        );
                        for (icon, zoom) in [
                            (Icon::ZoomIn, Command::ZoomIn),
                            (Icon::Fit, Command::ZoomToFit),
                        ] {
                            if icons::toolbar_button(
                                ui,
                                icon,
                                false,
                                true,
                                &zoom.tooltip(zoom.menu_title()),
                            )
                            .clicked()
                            {
                                command = Some(zoom);
                            }
                        }
                    });
                });
        });
        command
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
        let mut view = Canvas::default();
        let upright = shown(true, 2000.0, 1000.0);
        view.fit(upright);
        view.zoom = 2.5;
        view.pan = egui::vec2(120.0, -40.0);
        // The box around the photo grows with the angle.
        for (width, height) in [(2017.0, 1035.0), (2060.0, 1500.0), (2121.0, 2121.0)] {
            assert_eq!(view.fit(shown(true, width, height)), upright.size);
            assert_eq!((view.zoom, view.pan), (2.5, egui::vec2(120.0, -40.0)));
        }

        // Zoom Out and Zoom In as often is the fitted view again.
        view.zoom = 0.999_999_9;
        assert_eq!(view.fit(shown(true, 2060.0, 1500.0)).y, 1500.0);

        // A slow pinch starts with a tiny step.
        view.zoom = 1.0005;
        view.fit(shown(true, 2060.0, 1500.0));
        assert_eq!(view.zoom, 1.0005);

        // Zoom to Fit fits the photo as it lies now.
        view.zoom = 1.0;
        assert_eq!(view.fit(shown(true, 2121.0, 2121.0)).y, 2121.0);

        view.zoom = 2.5;
        let another = Shown {
            photo: Some(RollItem::Single(stitch_domain::ImageId(1))),
            ..upright
        };
        view.fit(another);
        assert_eq!((view.zoom, view.pan), (1.0, egui::Vec2::ZERO));

        // Done shows another part of the photo.
        view.fit(upright);
        view.zoom = 2.5;
        view.fit(shown(false, 900.0, 700.0));
        assert_eq!((view.zoom, view.pan), (1.0, egui::Vec2::ZERO));
    }

    #[test]
    fn a_fitted_photo_stays_fitted_while_it_is_straightened() {
        let mut view = Canvas::default();
        for (width, height) in [(2000.0, 1000.0), (2060.0, 1500.0)] {
            assert_eq!(
                view.fit(shown(true, width, height)),
                egui::vec2(width, height)
            );
            assert_eq!(view.zoom, 1.0);
        }
    }

    #[test]
    fn a_zoomed_photo_keeps_its_view_when_a_sharper_picture_arrives() {
        for cropping in [false, true] {
            let mut view = Canvas::default();
            let views = [320, 2400].map(|width| {
                let height = width * 2 / 3;
                let pixels = vec![0; (width * height * 4) as usize];
                let preview = PreviewInfo {
                    image: RgbaImage::new(width, height, pixels).unwrap().into(),
                    label: String::new(),
                    revision: 0,
                    size: (3000, 2000),
                };
                let fitted = view.fit(Shown::new(None, &preview, cropping));
                if width == 320 {
                    view.zoom = 3.0;
                }
                (fitted, view.zoom)
            });
            assert_eq!(views, [(egui::vec2(3000.0, 2000.0), 3.0); 2]);
        }
    }
}
