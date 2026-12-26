//! The window: the services it holds, the sheets and alerts it shows and
//! the panels it lays out every frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use stitch_application::{RollService, StitchService};
use stitch_domain::{ImageId, SaveFormat, SaveOptions, SourceImage, StitchOptions, ToneChannel};
use stitch_renderer_wgpu::PreviewRenderer;
use stitch_ui_core::{
    Agent, AgentSetup, DropEffect, Jobs, PreviewTarget, RollItem, Wake, Workbench, WorkbenchStatus,
};

use crate::arrange::ArrangeState;
use crate::canvas::PreviewState;
use crate::export_sheet::{ExportSheet, ExportSheetAction, ReplaceAlert};
use crate::file_panel::{FileChoice, FilePanel, FilePanelMode};
use crate::inspector::{InspectorTab, Picker};
#[cfg(target_os = "macos")]
use crate::menu;
#[cfg(target_os = "macos")]
use crate::native;
use crate::settings::{advanced_section, pane_list, setup_sections, Settings, SettingsPane};
use crate::sheet;
use crate::sidebar::{Sidebar, SidebarAction};
use crate::style::{self, Fonts};
use crate::widgets::plural;

/// A roll export that may need the user to confirm replacing files.
pub(crate) struct PendingExport {
    pub(crate) folder: PathBuf,
    pub(crate) format: SaveFormat,
    pub(crate) quality: u8,
}

/// What the app needs from the outside.
pub struct Services {
    pub roll: RollService,
    pub stitch: StitchService,
    /// The home folder of the user.
    pub home: Option<PathBuf>,
    /// Gives freed image memory back to the system. Runs on the UI thread.
    pub release_memory: Wake,
    pub agent: Agent,
    pub agent_setup: AgentSetup,
}

/// The egui application shell.
pub struct DucttapeApp {
    pub(crate) workbench: Workbench,
    pub(crate) jobs: Jobs,
    pub(crate) agent: Agent,
    pub(crate) agent_setup: AgentSetup,
    pub(crate) file_panel: FilePanel,
    requested_panel: Option<FilePanelMode>,
    /// The photo that the save panel is open for.
    photo_to_export: Option<RollItem>,
    pub(crate) thumbnails: HashMap<ImageId, egui::TextureHandle>,
    pub(crate) options: StitchOptions,
    pub(crate) preview: PreviewState,
    pub(crate) gpu_available: bool,
    pub(crate) picker: Option<Picker>,
    pub(crate) level_channel: ToneChannel,
    pub(crate) levels_open: bool,
    pub(crate) curve_drag: Option<usize>,
    /// True while the user drags the straighten slider.
    pub(crate) straightening: bool,
    pub(crate) arrange_open: bool,
    pub(crate) arrange: Option<ArrangeState>,
    pub(crate) sidebar: Sidebar,
    pub(crate) show_sidebar: bool,
    pub(crate) show_inspector: bool,
    pub(crate) inspector_tab: InspectorTab,
    pub(crate) export_sheet: ExportSheet,
    /// The running roll export, until its files are known to be new.
    pub(crate) pending_export: Option<PendingExport>,
    pub(crate) replace_alert: Option<(ReplaceAlert, PendingExport)>,
    /// Asks if the user wants to lose what is not exported.
    pub(crate) quit_alert: bool,
    /// The user agreed to lose it.
    quit_agreed: bool,
    pub(crate) photo_format: SaveFormat,
    pub(crate) roll_title: Option<String>,
    window_title: String,
    pub(crate) settings: Settings,
    pub(crate) settings_open: bool,
    pub(crate) settings_pane: SettingsPane,
    /// Settings ▸ Advanced: show stitch diagnostics and tuning in the
    /// inspector. Off by default; the details always go to the log.
    pub(crate) show_stitching_details: bool,
    #[cfg(target_os = "macos")]
    pub(crate) menu: Option<menu::MenuBar>,
    /// The window fills the screen; it has no window controls then.
    pub(crate) full_screen: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum QuitStep {
    Nothing,
    Ask,
    Close,
}

/// `closes`: the window is about to close. `held_back`: macOS wanted to quit
/// the app. It does not try again, so the app closes the window when the last
/// photo was exported meanwhile.
fn quit_step(must_ask: bool, closes: bool, held_back: bool) -> QuitStep {
    match (must_ask, closes || held_back) {
        (true, true) => QuitStep::Ask,
        (false, true) if held_back => QuitStep::Close,
        _ => QuitStep::Nothing,
    }
}

impl eframe::App for DucttapeApp {
    fn on_exit(&mut self) {
        self.jobs.finish_export();
        self.settings.finish_saving();
    }

    /// Runs before each `ui`, and also while the window is hidden, so that a
    /// batch goes on in a minimized window.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // First, so that no work of an agent comes between the panel and this.
        if let Some(choice) = self.file_panel.poll(!self.workbench.is_busy()) {
            self.take_choice(choice);
        }
        let mut polled = self.jobs.poll(&mut self.workbench);
        self.serve_agents(ctx, &mut polled);
        self.settle(ctx);
        self.guard_quit(ctx);
        if polled.import_started && !self.workbench.holds_canvas() {
            self.close_arrange();
        }
        if let Some(export) = self
            .pending_export
            .take_if(|_| !polled.files_to_replace.is_empty())
        {
            let alert =
                ReplaceAlert::new(self.workbench.roll_folder_name(), polled.files_to_replace);
            self.replace_alert = Some((alert, export));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.follow_full_screen(&ctx);
        self.follow_roll_name(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.jobs.add(dropped);
        }

        for command in self.pending_commands(&ctx) {
            self.run_command(&ctx, command);
        }
        #[cfg(target_os = "macos")]
        if let Some(mut menu) = self.menu.take() {
            // A focused text field has its own undo, and AppKit leaves it the key
            // of a greyed-out item.
            let typing = ctx.text_edit_focused();
            menu.update(
                |command| {
                    if typing && command.belongs_to_text() {
                        return true;
                    }
                    self.can_run(command) && !(typing && command.conflicts_with_text())
                },
                |command| self.menu_title(command),
            );
            self.menu = Some(menu);
        }

        if self.file_panel.is_open() {
            // Covers the window, with its sheets, until the user is done.
            egui::Modal::new(egui::Id::unique("file panel"))
                .frame(egui::Frame::NONE)
                .show(&ctx, |_| {});
        }
        self.arrange_window(&ctx);
        self.settings_window(&ctx);
        self.error_alert(&ctx);
        self.agent_alert(&ctx);
        self.quit_alert(&ctx);

        let roll_name = self.workbench.roll_name().to_owned();
        let folder_name = self.workbench.roll_folder_name();
        let workbench = &self.workbench;
        let action = self.export_sheet.show(
            &ctx,
            &roll_name,
            &folder_name,
            !workbench.is_busy(),
            &|extension| workbench.export_plan(extension),
        );
        match action {
            Some(ExportSheetAction::ChooseFolder) => self.request_file(FilePanelMode::SaveFolder),
            Some(ExportSheetAction::Export {
                parent,
                format,
                quality,
            }) => {
                let folder = self.workbench.export_folder(&parent);
                self.export_roll(
                    PendingExport {
                        folder,
                        format,
                        quality,
                    },
                    false,
                );
            }
            None => {}
        }
        if let Some((mut alert, export)) = self.replace_alert.take() {
            match alert.show(&ctx) {
                Some(true) if !self.workbench.is_busy() => self.export_roll(export, true),
                Some(_) => self.export_sheet.open(),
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
                    let shown = self.shown_frame();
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
                if self.follow_crop() {
                    // The toolbar is already drawn for the photo before.
                    ctx.request_repaint();
                }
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
        if self.settle(&ctx) || ctx.input(ends_a_move) {
            // The menus are already drawn without the new step, and a move
            // that just ended becomes a step in the next frame.
            ctx.request_repaint();
        }
        self.update_quit_guard();
        self.open_requested_panel(frame);
    }
}

const ARROWS: [egui::Key; 4] = [
    egui::Key::ArrowLeft,
    egui::Key::ArrowRight,
    egui::Key::ArrowUp,
    egui::Key::ArrowDown,
];

/// True while a drag or a held arrow key can move a slider, and in the frame
/// of the release: the last move can come with it.
fn moves_a_control(input: &egui::InputState) -> bool {
    input.pointer.any_down()
        || ARROWS.into_iter().any(|key| input.key_down(key))
        || ends_a_move(input)
}

fn ends_a_move(input: &egui::InputState) -> bool {
    input.pointer.any_released() || ARROWS.into_iter().any(|key| input.key_released(key))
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

impl DucttapeApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        services: Services,
        settings: Settings,
        fonts: Fonts,
        pending_paths: Vec<PathBuf>,
    ) -> Self {
        let Services {
            roll,
            stitch,
            home,
            release_memory,
            agent,
            agent_setup,
        } = services;
        let gpu_available = if let Some(state) = cc.wgpu_render_state.as_ref() {
            let renderer = PreviewRenderer::new(&state.device, state.target_format, 1);
            state.renderer.write().callback_resources.insert(renderer);
            true
        } else {
            log::error!("wgpu render state is unavailable; the preview will be disabled");
            false
        };

        style::apply(&cc.egui_ctx, fonts);
        #[cfg(target_os = "macos")]
        native::unify_title_bar();
        let options = StitchOptions::default();
        let workbench = Workbench::new();
        let ctx = cc.egui_ctx.clone();
        let wake: Wake = Arc::new(move || ctx.request_repaint());
        #[cfg(target_os = "macos")]
        native::guard_termination(wake.clone());
        let mut jobs = Jobs::new(roll, stitch, wake.clone(), release_memory);
        jobs.add(pending_paths);
        let export_sheet = ExportSheet::new(home);
        Self {
            workbench,
            jobs,
            agent,
            agent_setup,
            file_panel: FilePanel::new(wake),
            requested_panel: None,
            photo_to_export: None,
            thumbnails: HashMap::new(),
            options,
            preview: PreviewState::default(),
            gpu_available,
            picker: None,
            level_channel: ToneChannel::Red,
            levels_open: false,
            curve_drag: None,
            straightening: false,
            arrange_open: false,
            arrange: None,
            sidebar: Sidebar::new(),
            show_sidebar: true,
            show_inspector: true,
            inspector_tab: InspectorTab::Adjust,
            export_sheet,
            pending_export: None,
            replace_alert: None,
            quit_alert: false,
            quit_agreed: false,
            photo_format: SaveFormat::Jpeg,
            roll_title: None,
            window_title: String::new(),
            settings,
            settings_open: false,
            settings_pane: SettingsPane::Memory,
            show_stitching_details: std::env::var_os("DUCTTAPE_STITCHING_DETAILS").is_some(),
            #[cfg(target_os = "macos")]
            menu: menu::MenuBar::install(&cc.egui_ctx),
            full_screen: false,
        }
    }

    /// Frames a Remove command acts on: what the sidebar highlights, or the
    /// photo on the canvas while the sidebar is hidden.
    pub(crate) fn removal_targets(&self) -> Vec<ImageId> {
        if self.show_sidebar {
            self.workbench.removal_targets(&self.sidebar.selection)
        } else {
            self.workbench
                .removal_targets(self.shown_frame().as_slice())
        }
    }

    fn shown_frame(&self) -> Option<ImageId> {
        match self.workbench.preview_target() {
            PreviewTarget::Image(id) => Some(id),
            PreviewTarget::Stitched => None,
        }
    }

    /// Opens the Open or Save panel of the system at the end of this frame.
    pub(crate) fn request_file(&mut self, mode: FilePanelMode) {
        if !self.file_panel.is_open() {
            self.requested_panel = Some(mode);
        }
    }

    fn open_requested_panel(&mut self, window: &eframe::Frame) {
        let Some(mode) = self.requested_panel.take() else {
            return;
        };
        let (folder, file_name) = match mode {
            FilePanelMode::AddImages | FilePanelMode::OpenFolder => (None, String::new()),
            FilePanelMode::SaveImage => (
                self.workbench.default_export_folder(),
                self.workbench
                    .default_photo_name(self.photo_format.extension()),
            ),
            FilePanelMode::SaveFolder => (self.workbench.default_export_folder(), String::new()),
        };
        self.photo_to_export = self.workbench.shown_photo();
        let panel = &mut self.file_panel;
        let open = || panel.open(mode, folder, &file_name, window);
        #[cfg(target_os = "macos")]
        if let Some(menu) = &self.menu {
            return menu.with_system_editing(open);
        }
        open();
    }

    pub(crate) fn remove(&mut self, frames: Vec<ImageId>) {
        if let Err(error) = self.workbench.remove_frames(&frames) {
            self.workbench.fail_stitch(error.to_string());
        }
        self.follow_roll();
    }

    /// Drops what the window holds of the roll before a removal, undo or
    /// redo, and marks the photo that is on the canvas now.
    pub(crate) fn follow_roll(&mut self) {
        let roll = self.workbench.roll();
        self.thumbnails.retain(|id, _| roll.get(*id).is_some());
        self.sidebar.select(self.shown_frame());
        self.picker = None;
        self.close_arrange();
    }

    /// Makes a finished change one step to undo. A drag, a held arrow key
    /// and typed text are finished only at their end.
    pub(crate) fn settle(&mut self, ctx: &egui::Context) -> bool {
        if ctx.input(moves_a_control) || ctx.text_edit_focused() {
            false
        } else if self.jobs.is_idle(&self.workbench) {
            self.workbench.settle()
        } else {
            self.workbench.settle_during_work()
        }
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
                    self.workbench.drop_on(target, &dragged).map(|effect| {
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

    fn take_choice(&mut self, choice: FileChoice) {
        match choice {
            FileChoice::AddImages(paths) => self.jobs.add(paths),
            FileChoice::OpenFolder(folder) => self.jobs.open_folder(&folder),
            FileChoice::SaveImage(path) => {
                if let Some(format) = SaveFormat::from_path(&path) {
                    self.photo_format = format;
                }
                if let Some(photo) = self.photo_to_export {
                    self.jobs
                        .export_photo(&mut self.workbench, photo, &path, self.photo_format);
                }
            }
            FileChoice::SaveFolder(folder) => {
                self.export_sheet.set_folder(folder);
                self.export_sheet.open();
            }
            FileChoice::Failed => self
                .workbench
                .fail_stitch("The file dialog stopped unexpectedly."),
        }
    }

    /// Exports the roll in the background. Without `replace`, an alert asks
    /// before files are replaced.
    fn export_roll(&mut self, export: PendingExport, replace: bool) {
        let options = SaveOptions {
            jpeg_quality: export.quality,
        };
        self.jobs.export_roll(
            &mut self.workbench,
            &export.folder,
            export.format.extension(),
            options,
            replace,
        );
        self.pending_export = Some(export);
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

    pub(crate) fn open_settings(&mut self, pane: SettingsPane) {
        self.settings_open = true;
        self.settings_pane = pane;
        self.agent_setup.check();
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut shown = self.settings_pane;
        let mut chosen = false;
        let closed = sheet::split_window(
            ctx,
            "Settings",
            egui::vec2(640.0, 520.0),
            180.0,
            |ui| chosen = pane_list(ui, &mut shown),
            |ui| self.settings_pane(ui),
        );
        self.settings_open = !closed;
        if chosen {
            self.open_settings(shown);
        }
    }

    fn settings_pane(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(20, 12))
            .show(ui, |ui| ui.heading(self.settings_pane.title()));
        egui::ScrollArea::vertical()
            .id_salt(self.settings_pane.title())
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(20, 4))
                    .show(ui, |ui| match self.settings_pane {
                        SettingsPane::Memory => {
                            if self.settings.memory_section(ui) {
                                self.apply_settings();
                            }
                        }
                        SettingsPane::Stitching => {
                            if self.settings.stitching_section(ui) {
                                self.apply_settings();
                            }
                        }
                        SettingsPane::Agents => {
                            setup_sections(ui, &mut self.agent_setup);
                            if self.settings.agents_section(ui) {
                                self.apply_agent_settings();
                            }
                        }
                        SettingsPane::Advanced => {
                            advanced_section(ui, &mut self.show_stitching_details);
                        }
                    });
            });
    }

    /// Titles the window after the roll. A viewport command asks for another
    /// frame, so it is sent only when the name changes.
    fn follow_roll_name(&mut self, ctx: &egui::Context) {
        if self.window_title != self.workbench.roll_name() {
            self.window_title = self.workbench.roll_name().to_owned();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.window_title.clone()));
        }
    }

    /// Hands changed settings to the services and saves them.
    fn apply_settings(&mut self) {
        let limits = self.settings.limits();
        self.jobs.reconfigure(limits);
        self.jobs
            .configure_stitching(self.settings.config.stitching);
        self.settings.save();
    }

    /// Keeps the window open when it would close with work that is not
    /// exported, and asks first.
    fn guard_quit(&mut self, ctx: &egui::Context) {
        self.update_quit_guard();
        #[cfg(target_os = "macos")]
        let held_back = native::take_quit_request();
        #[cfg(not(target_os = "macos"))]
        let held_back = false;
        let closes = ctx.input(|input| input.viewport().close_requested());
        match quit_step(self.must_ask_to_quit(), closes, held_back) {
            QuitStep::Nothing => {}
            QuitStep::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            QuitStep::Ask => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.quit_alert = true;
            }
        }
    }

    fn must_ask_to_quit(&self) -> bool {
        !self.quit_agreed && self.workbench.unexported_photos() > 0
    }

    /// macOS decides about a quit from the Dock between two frames.
    fn update_quit_guard(&self) {
        #[cfg(target_os = "macos")]
        native::ask_before_quit(self.must_ask_to_quit());
    }

    fn quit_alert(&mut self, ctx: &egui::Context) {
        if !self.quit_alert {
            return;
        }
        let count = self.workbench.unexported_photos();
        if count == 0 {
            // An export ended meanwhile.
            self.quit_alert = false;
            return;
        }
        let text = format!("You lose the changes to {count} photo{}.", plural(count));
        let answer = sheet::destructive_alert(ctx, "Quit without Exporting?", &text, "Quit");
        if let Some(agreed) = answer {
            self.quit_alert = false;
            self.quit_agreed = agreed;
            if agreed {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// Errors that stop the user, shown as an alert.
    fn error_alert(&mut self, ctx: &egui::Context) {
        let WorkbenchStatus::Failed(message) = self.workbench.status().clone() else {
            return;
        };
        let modal = sheet::sheet(ctx, "error-alert", sheet::ALERT_WIDTH, |ui| {
            sheet::title(ui, "Something went wrong");
            ui.label(message);
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(sheet::default_button("OK")).clicked()
            })
            .inner
        });
        let enter = modal.is_top_modal && ctx.input(|input| input.key_pressed(egui::Key::Enter));
        if modal.inner || enter || modal.should_close() {
            self.workbench.acknowledge_error();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quitting_asks_only_when_there_is_something_to_lose() {
        let steps = |must_ask| {
            [(false, false), (true, false), (false, true), (true, true)]
                .map(|(closes, held_back)| quit_step(must_ask, closes, held_back))
        };
        use QuitStep::{Ask, Close, Nothing};
        assert_eq!(steps(true), [Nothing, Ask, Ask, Ask]);
        // A quit that macOS held back does not get lost.
        assert_eq!(steps(false), [Nothing, Nothing, Close, Close]);
    }

    /// Whether a control can move, in a frame with each list of events.
    fn moves(frames: Vec<Vec<egui::Event>>) -> Vec<bool> {
        let ctx = egui::Context::default();
        let mut moves = Vec::new();
        for events in frames {
            let input = egui::RawInput {
                events,
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| moves.push(ui.input(moves_a_control)));
            output.textures_delta.clear();
        }
        moves
    }

    #[test]
    fn a_drag_ends_after_the_frame_of_its_release() {
        let at = |x| egui::pos2(x, 10.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let moved = egui::Event::PointerMoved(at(30.0));
        let frames = vec![
            vec![egui::Event::PointerMoved(at(10.0))],
            vec![button(at(10.0), true)],
            vec![moved, button(at(30.0), false)],
            vec![],
        ];
        assert_eq!(moves(frames), [false, true, true, false]);
    }

    #[test]
    fn a_held_arrow_key_ends_after_the_frame_of_its_release() {
        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let right = egui::Key::ArrowRight;
        let frames = vec![
            vec![key(right, true)],
            vec![key(right, true), key(right, false)],
            vec![key(egui::Key::Backspace, true)],
        ];
        assert_eq!(moves(frames), [true, true, false]);
    }
}
