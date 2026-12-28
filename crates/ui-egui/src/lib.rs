//! egui adapter for the ducttape workbench.
//!
//! The adapter only renders [`stitch_ui_core::Workbench`] state and forwards
//! user intents. Background work runs in [`stitch_ui_core::Jobs`]; the GPU
//! preview goes through [`stitch_renderer_wgpu::PreviewRenderer`] inside an
//! egui-wgpu paint callback.

mod agent;
mod app;
mod arrange;
mod canvas;
mod command;
mod crop;
mod curve_editor;
mod export_sheet;
mod file_panel;
mod histogram;
mod icons;
mod inspector;
#[cfg(target_os = "macos")]
mod menu;
#[cfg(target_os = "macos")]
mod native;
mod quit_question;
mod run_command;
mod settings;
mod sheet;
mod sidebar;
mod stage;
mod style;
mod toolbar;
mod widgets;

pub use app::{DucttapeApp, Services};
pub use settings::Settings;
pub use style::Fonts;
