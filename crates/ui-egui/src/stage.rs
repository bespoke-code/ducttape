//! What the canvas shows when there is no photo to preview: some frames, with a
//! card that offers the next step.

use eframe::egui;
use stitch_ui_core::{PanoramaRow, StitchState};

use crate::command::Command;
use crate::widgets::{centered, prominent, secondary};

pub(crate) enum Stage<'a> {
    /// Several selected frames, and how many.
    Selection(usize),
    /// A panorama that is not stitched.
    Panorama(&'a PanoramaRow),
}

fn fit_size(texture: egui::Vec2, bounds: egui::Vec2) -> egui::Vec2 {
    if texture.x <= 0.0 || texture.y <= 0.0 {
        return bounds;
    }
    let scale = (bounds.x / texture.x).min(bounds.y / texture.y);
    texture * scale
}

/// Shows the pictures of the frames above the card. Returns the step that the
/// user chose.
pub(crate) fn show_stage(
    ui: &mut egui::Ui,
    stage: &Stage<'_>,
    textures: &[egui::TextureHandle],
    progress: Option<f32>,
    enabled: &[Command],
) -> Option<Command> {
    let mut command = None;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.18).max(12.0));
        let columns = textures.len().clamp(1, 4);
        let cell = ((ui.available_width() - 80.0) / columns as f32).clamp(80.0, 180.0);
        let tint = match stage {
            Stage::Selection(_) => egui::Color32::WHITE,
            Stage::Panorama(_) => egui::Color32::from_white_alpha(150),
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
                    let row = match stage {
                        Stage::Panorama(row) => row,
                        Stage::Selection(frames) => {
                            ui.strong(format!("{frames} frames selected"));
                            ui.label("Group them to stitch them into one photo.");
                            if ui
                                .add_enabled(
                                    enabled.contains(&Command::NewPanorama),
                                    prominent(Command::NewPanorama.menu_title()),
                                )
                                .clicked()
                            {
                                command = Some(Command::NewPanorama);
                            }
                            return;
                        }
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
                            if let (StitchState::Stitching, Some(progress)) = (&row.state, progress)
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
                                        enabled.contains(&Command::StitchAll),
                                        secondary("Stitch All"),
                                    )
                                    .clicked()
                                {
                                    command = Some(Command::StitchAll);
                                }
                                if ui
                                    .add_enabled(
                                        enabled.contains(&Command::Stitch),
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
    command
}
