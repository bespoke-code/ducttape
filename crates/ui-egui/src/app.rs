//! The window: the services it holds, the sheets and alerts it shows and
//! the panels it lays out every frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use stitch_application::{RollService, StitchService};
use stitch_domain::{ImageId, SaveOptions, SourceImage, StitchOptions};
use stitch_renderer_wgpu::PreviewRenderer;
use stitch_ui_core::{DropEffect, Jobs, PreviewTarget, Workbench, WorkbenchStatus};

use crate::arrange::ArrangeState;
use crate::canvas::PreviewState;
use crate::crop::{CropDraft, CropDrag};
use crate::dialog::{DialogMode, DialogOutcome, FileDialog, SaveFormat};
use crate::export_sheet::{ExportSheet, ExportSheetAction, ReplaceAlert};
use crate::inspector::{InspectorTab, LevelChannel, Picker};
#[cfg(target_os = "macos")]
use crate::menu;
#[cfg(target_os = "macos")]
use crate::native;
use crate::settings::Settings;
use crate::sidebar::{Sidebar, SidebarAction};
use crate::style;

/// A roll export that waits for the user to confirm replacing files.
pub(crate) struct PendingExport {
    pub(crate) folder: PathBuf,
    pub(crate) format: SaveFormat,
    pub(crate) quality: u8,
}

/// The egui application shell.
pub struct ScanToImgApp {
    pub(crate) workbench: Workbench,
    pub(crate) jobs: Jobs,
    pub(crate) dialog: FileDialog,
    /// What the in-app or system folder panel was opened for.
    pub(crate) folder_for_export: bool,
    pub(crate) thumbnails: HashMap<ImageId, egui::TextureHandle>,
    pub(crate) options: StitchOptions,
    pub(crate) preview: PreviewState,
    pub(crate) gpu_available: bool,
    pub(crate) picker: Option<Picker>,
    pub(crate) level_channel: LevelChannel,
    pub(crate) levels_open: bool,
    pub(crate) curve_drag: Option<usize>,
    pub(crate) crop_mode: bool,
    /// True while the user drags the straighten slider.
    pub(crate) straightening: bool,
    pub(crate) crop_draft: Option<CropDraft>,
    pub(crate) crop_drag: Option<CropDrag>,
    pub(crate) arrange_open: bool,
    pub(crate) arrange: Option<ArrangeState>,
    pub(crate) sidebar: Sidebar,
    pub(crate) show_sidebar: bool,
    pub(crate) show_inspector: bool,
    pub(crate) inspector_tab: InspectorTab,
    pub(crate) export_sheet: ExportSheet,
    pub(crate) replace_alert: Option<(ReplaceAlert, PendingExport)>,
    pub(crate) photo_format: SaveFormat,
    pub(crate) roll_title: Option<String>,
    pub(crate) settings: Settings,
    pub(crate) settings_open: bool,
    /// Settings ▸ Advanced: show stitch diagnostics and tuning in the
    /// inspector. Off by default; the details always go to the log.
    pub(crate) show_stitching_details: bool,
    #[cfg(target_os = "macos")]
    pub(crate) menu: Option<menu::MenuBar>,
    /// The window fills the screen; it has no window controls then.
    pub(crate) full_screen: bool,
}

impl eframe::App for ScanToImgApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.follow_full_screen(&ctx);
        if self.jobs.poll(&mut self.workbench).import_started {
            self.close_arrange();
        }
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.add_paths(dropped);
        }

        for command in self.pending_commands(&ctx) {
            self.run_command(&ctx, command);
        }
        #[cfg(target_os = "macos")]
        if let Some(mut menu) = self.menu.take() {
            menu.update(
                |command| self.can_run(command),
                |command| self.menu_title(command),
            );
            self.menu = Some(menu);
        }

        if let Some(outcome) = self.dialog.show(&ctx) {
            self.handle_dialog_outcome(outcome);
        }
        self.arrange_window(&ctx);
        self.settings_window(&ctx);
        self.error_alert(&ctx);

        let roll_name = self.workbench.roll_name().to_owned();
        let folder_name = self.workbench.roll_folder_name();
        let workbench = &self.workbench;
        let action = self
            .export_sheet
            .show(&ctx, &roll_name, &folder_name, &|extension| {
                workbench.export_plan(extension)
            });
        match action {
            Some(ExportSheetAction::ChooseFolder) => self.request_file(DialogMode::SaveFolder),
            Some(ExportSheetAction::Export {
                parent,
                format,
                quality,
            }) => {
                let folder = self.workbench.export_folder(&parent);
                self.begin_roll_export(PendingExport {
                    folder,
                    format,
                    quality,
                });
            }
            None => {}
        }
        if let Some((mut alert, export)) = self.replace_alert.take() {
            match alert.show(&ctx) {
                Some(true) => self.export_roll(export),
                Some(false) => self.export_sheet.open(),
                None => self.replace_alert = Some((alert, export)),
            }
        }

        let toolbar_height = if cfg!(target_os = "macos") {
            MACOS_TITLE_BAR_HEIGHT
        } else {
            44.0
        };
        let palette = style::palette(&ctx.global_style().visuals);
        egui::Panel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(palette.toolbar)
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 10,
                        top: 0,
                        bottom: 0,
                    }),
            )
            .exact_size(toolbar_height)
            .resizable(false)
            .show(ui, |ui| {
                self.toolbar(&ctx, ui);
            });
        if self.show_sidebar {
            egui::Panel::left("sidebar")
                .frame(egui::Frame::new().fill(palette.sidebar))
                .resizable(true)
                .default_size(256.0)
                .size_range(220.0..=380.0)
                .show(ui, |ui| {
                    let view = self.workbench.roll_view();
                    let active = self.workbench.active_panorama();
                    let shown = match self.workbench.preview_target() {
                        PreviewTarget::Image(id) => Some(id),
                        PreviewTarget::Stitched => None,
                    };
                    let busy = self.workbench.is_busy();
                    let mut thumbnails = std::mem::take(&mut self.thumbnails);
                    let roll = self.workbench.roll();
                    let mut thumbnail = |id: ImageId| {
                        if let Some(texture) = thumbnails.get(&id) {
                            return Some(texture.clone());
                        }
                        let image = roll.get(id)?;
                        let texture = load_thumbnail(&ctx, image);
                        thumbnails.insert(id, texture.clone());
                        Some(texture)
                    };
                    let actions = self
                        .sidebar
                        .show(ui, &view, active, shown, busy, &mut thumbnail);
                    self.thumbnails = thumbnails;
                    self.handle_sidebar(&ctx, actions);
                });
        }
        if self.show_inspector {
            egui::Panel::right("inspector")
                .frame(egui::Frame::new().fill(palette.inspector))
                .resizable(true)
                .default_size(300.0)
                .size_range(260.0..=420.0)
                .show(ui, |ui| self.inspector(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.canvas))
            .show(ui, |ui| {
                if self.stage(&ctx, ui) {
                    return;
                }
                if self.gpu_available {
                    self.preview_area(ui);
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.colored_label(
                            egui::Color32::from_rgb(230, 110, 110),
                            "GPU preview unavailable. Start the app with a wgpu-capable backend.",
                        );
                    });
                }
            });
    }
}

fn load_thumbnail(ctx: &egui::Context, image: &SourceImage) -> egui::TextureHandle {
    let thumbnail = image.thumbnail.as_ref();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [thumbnail.width() as usize, thumbnail.height() as usize],
        thumbnail.pixels(),
    );
    ctx.load_texture(
        format!("thumbnail-{}", image.id.0),
        color,
        egui::TextureOptions::LINEAR,
    )
}

/// Width kept free for the close, minimize and zoom buttons when the toolbar
/// shares the macOS title bar.
pub(crate) const MACOS_WINDOW_CONTROLS_WIDTH: f32 = 78.0;

/// Height of the standard macOS title bar, which the toolbar fills.
const MACOS_TITLE_BAR_HEIGHT: f32 = 52.0;

impl ScanToImgApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        roll_service: RollService,
        stitch_service: StitchService,
        settings: Settings,
        pending_paths: Vec<PathBuf>,
    ) -> Self {
        let gpu_available = if let Some(state) = cc.wgpu_render_state.as_ref() {
            let renderer = PreviewRenderer::new(&state.device, state.target_format, 1);
            state.renderer.write().callback_resources.insert(renderer);
            true
        } else {
            log::error!("wgpu render state is unavailable; the preview will be disabled");
            false
        };

        style::apply(&cc.egui_ctx);
        #[cfg(target_os = "macos")]
        native::unify_title_bar();
        let options = StitchOptions::default();
        let mut workbench = Workbench::new();
        workbench.set_preview_size(roll_service.limits().preview_size);
        let ctx = cc.egui_ctx.clone();
        let mut jobs = Jobs::new(
            roll_service,
            stitch_service,
            Arc::new(move || ctx.request_repaint()),
            Arc::new(stitch_imaging::release_free_memory),
        );
        jobs.add(&mut workbench, pending_paths);
        Self {
            workbench,
            jobs,
            dialog: FileDialog::default(),
            folder_for_export: false,
            thumbnails: HashMap::new(),
            options,
            preview: PreviewState::default(),
            gpu_available,
            picker: None,
            level_channel: LevelChannel::Red,
            levels_open: false,
            curve_drag: None,
            crop_mode: false,
            straightening: false,
            crop_draft: None,
            crop_drag: None,
            arrange_open: false,
            arrange: None,
            sidebar: Sidebar::new(),
            show_sidebar: true,
            show_inspector: true,
            inspector_tab: InspectorTab::Adjust,
            export_sheet: ExportSheet::new(),
            replace_alert: None,
            photo_format: SaveFormat::Jpeg,
            roll_title: None,
            settings,
            settings_open: false,
            show_stitching_details: std::env::var_os("SCAN_TO_IMG_STITCHING_DETAILS").is_some(),
            #[cfg(target_os = "macos")]
            menu: menu::MenuBar::install(&cc.egui_ctx),
            full_screen: false,
        }
    }

    /// Frames a Remove command acts on.
    pub(crate) fn removal_targets(&self) -> Vec<ImageId> {
        if self.sidebar.selection.is_empty() {
            match self.workbench.preview_target() {
                PreviewTarget::Image(id) => vec![id],
                PreviewTarget::Stitched => Vec::new(),
            }
        } else {
            self.sidebar.selection.clone()
        }
    }

    /// Opens the Open or Save panel for `mode`: the system panel on macOS,
    /// the matching in-app panel elsewhere.
    pub(crate) fn request_file(&mut self, mode: DialogMode) {
        let (start, filename) = match mode {
            DialogMode::AddImages | DialogMode::OpenFolder => (None, String::new()),
            DialogMode::SaveImage => (
                self.workbench.default_export_folder(),
                self.workbench
                    .default_photo_name(self.photo_format.extension()),
            ),
            DialogMode::SaveFolder => (self.workbench.default_export_folder(), String::new()),
        };
        self.folder_for_export = mode == DialogMode::SaveFolder;
        // SCAN_TO_IMG_BUILTIN_PANELS=1 shows the Linux panels on macOS, so
        // both can be checked on one machine.
        #[cfg(target_os = "macos")]
        if std::env::var_os("SCAN_TO_IMG_BUILTIN_PANELS").is_none() {
            if let Some(outcome) = native::run(mode, start, filename) {
                self.handle_dialog_outcome(outcome);
            }
            return;
        }
        self.dialog.open_in(mode, start, filename);
    }

    /// Adds scans and folders to the roll; Rough Arrange closes when the
    /// import starts.
    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        if self.jobs.add(&mut self.workbench, paths) {
            self.close_arrange();
        }
    }

    pub(crate) fn remove(&mut self, frames: Vec<ImageId>) {
        for id in frames {
            if let Err(error) = self.workbench.remove_image(id) {
                self.workbench.fail_stitch(error.to_string());
                break;
            }
            self.thumbnails.remove(&id);
        }
        self.sidebar.selection.clear();
        self.close_arrange();
    }

    pub(crate) fn group(&mut self, frames: Vec<ImageId>) {
        match self.workbench.group_frames(&frames) {
            Ok(id) => {
                self.sidebar.selection.clear();
                let _ = self.workbench.select_panorama(id);
                self.close_arrange();
            }
            Err(error) => self.workbench.notify(error.to_string()),
        }
    }

    fn handle_sidebar(&mut self, ctx: &egui::Context, actions: Vec<SidebarAction>) {
        for action in actions {
            let result = match action {
                SidebarAction::SelectFrame(id) => {
                    self.picker = None;
                    self.workbench.select_image(id)
                }
                SidebarAction::SelectPanorama(id) => {
                    self.picker = None;
                    self.workbench.select_panorama(id)
                }
                SidebarAction::Group(frames) => {
                    self.group(frames);
                    Ok(())
                }
                SidebarAction::AddToPanorama(frames, id) => {
                    self.workbench.add_to_panorama(&frames, id)
                }
                SidebarAction::MakeSingle(frames) => self.workbench.make_single(&frames),
                SidebarAction::Ungroup(id) => self.workbench.ungroup(id),
                SidebarAction::Rename(id, name) => {
                    self.workbench.rename_panorama(id, &name);
                    Ok(())
                }
                SidebarAction::Stitch(id) => {
                    let _ = self.workbench.select_panorama(id);
                    self.jobs.stitch(&mut self.workbench);
                    Ok(())
                }
                SidebarAction::StitchAll => {
                    self.jobs.stitch_all(&mut self.workbench);
                    Ok(())
                }
                SidebarAction::RoughArrange(id) => {
                    let _ = self.workbench.select_panorama(id);
                    self.open_arrange(ctx);
                    Ok(())
                }
                SidebarAction::SetMonochrome(frames, monochrome) => {
                    self.workbench.set_monochrome(&frames, monochrome);
                    Ok(())
                }
                SidebarAction::Remove(frames) => {
                    self.remove(frames);
                    Ok(())
                }
                SidebarAction::Drop(target, dragged) => {
                    self.workbench.drop_frames(target, &dragged).map(|effect| {
                        if let Some(DropEffect::NewPanorama(_)) = effect {
                            self.sidebar.selection.clear();
                            self.close_arrange();
                        }
                    })
                }
            };
            if let Err(error) = result {
                self.workbench.notify(error.to_string());
            }
        }
    }

    fn handle_dialog_outcome(&mut self, outcome: DialogOutcome) {
        match outcome {
            DialogOutcome::AddImages(paths) => self.add_paths(paths),
            DialogOutcome::OpenFolder(folder) => {
                if self.jobs.open_folder(&mut self.workbench, &folder) {
                    self.close_arrange();
                }
            }
            DialogOutcome::SaveImage(mut path) => {
                match SaveFormat::from_path(&path) {
                    Some(format) => self.photo_format = format,
                    None => {
                        path.set_extension(self.photo_format.extension());
                    }
                }
                self.jobs.export_photo(&mut self.workbench, &path);
            }
            DialogOutcome::SaveFolder(folder) => {
                if self.folder_for_export {
                    self.export_sheet.set_folder(folder);
                    self.export_sheet.open();
                }
            }
        }
    }

    /// Checks for files the export would replace and asks first.
    fn begin_roll_export(&mut self, export: PendingExport) {
        let existing =
            self.jobs
                .files_to_replace(&self.workbench, &export.folder, export.format.extension());
        if existing.is_empty() {
            self.export_roll(export);
        } else {
            let alert = ReplaceAlert::new(self.workbench.roll_folder_name(), existing);
            self.replace_alert = Some((alert, export));
        }
    }

    fn export_roll(&mut self, export: PendingExport) {
        let options = SaveOptions {
            jpeg_quality: export.quality,
        };
        self.jobs.export_roll(
            &mut self.workbench,
            &export.folder,
            export.format.extension(),
            &options,
        );
    }

    pub(crate) fn thumbnail(
        &mut self,
        ctx: &egui::Context,
        image: &SourceImage,
    ) -> egui::TextureHandle {
        self.thumbnails
            .entry(image.id)
            .or_insert_with(|| load_thumbnail(ctx, image))
            .clone()
    }

    pub(crate) fn thumbnail_of(
        &mut self,
        ctx: &egui::Context,
        id: ImageId,
    ) -> Option<egui::TextureHandle> {
        let image = self.workbench.roll().get(id)?.clone();
        Some(self.thumbnail(ctx, &image))
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .show(ctx, |ui| {
                if self.settings.memory_section(ui) {
                    self.apply_settings();
                }
                ui.add_space(8.0);
                ui.strong("Advanced");
                ui.checkbox(&mut self.show_stitching_details, "Show stitching details")
                    .on_hover_text("Show diagnostics and tuning in the Stitch inspector");
            });
        self.settings_open = open;
    }

    /// Hands changed settings to the services and saves them.
    fn apply_settings(&mut self) {
        let limits = self.settings.limits();
        self.jobs.reconfigure(limits);
        self.workbench.set_preview_size(limits.preview_size);
        self.settings.save();
    }

    /// Errors that stop the user, shown as an alert.
    fn error_alert(&mut self, ctx: &egui::Context) {
        let WorkbenchStatus::Failed(message) = self.workbench.status().clone() else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("error-alert")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.strong("Something went wrong");
            ui.label(message);
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.button("OK").clicked()
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.workbench.acknowledge_error();
        }
    }
}
