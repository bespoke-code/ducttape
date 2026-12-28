//! The window: the services it holds, the sheets and alerts it shows and
//! the panels it lays out every frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use stitch_application::{RollService, StitchService};
use stitch_domain::{ImageId, SaveFormat, SaveOptions, SourceImage};
use stitch_renderer_wgpu::PreviewRenderer;
use stitch_ui_core::{
    Agent, AgentSetup, DropEffect, Jobs, RollItem, Wake, Workbench, WorkbenchStatus,
};

use crate::arrange::{ArrangeAction, ArrangeState};
use crate::canvas::{Canvas, CanvasAction};
use crate::export_sheet::{ExportSheet, ExportSheetAction};
use crate::file_panel::{FileChoice, FilePanel, FilePanelMode};
use crate::inspector::{Inspector, InspectorAction, InspectorView, Picker};
#[cfg(target_os = "macos")]
use crate::menu;
#[cfg(target_os = "macos")]
use crate::native;
use crate::quit_question::QuitQuestion;
use crate::settings::{advanced_section, pane_list, setup_sections, Settings, SettingsPane};
use crate::sheet;
use crate::sidebar::{Sidebar, SidebarAction};
use crate::stage::{show_stage, Stage};
use crate::style::{self, Fonts};
use crate::widgets::texture;

/// What the app needs from the outside.
pub struct Services {
    pub roll: RollService,
    pub stitch: StitchService,
    /// The home folder of the user.
    pub home: Option<PathBuf>,
    /// Opens the form for a report of a problem.
    pub report_problem: Wake,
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
    pub(crate) report_problem: Wake,
    pub(crate) file_panel: FilePanel,
    requested_panel: Option<FilePanelMode>,
    /// The photo that the save panel is open for.
    photo_to_export: Option<RollItem>,
    pub(crate) thumbnails: HashMap<ImageId, egui::TextureHandle>,
    pub(crate) canvas: Canvas,
    pub(crate) gpu_available: bool,
    pub(crate) picker: Option<Picker>,
    pub(crate) arrange: Option<ArrangeState>,
    pub(crate) sidebar: Sidebar,
    pub(crate) show_sidebar: bool,
    pub(crate) inspector: Inspector,
    pub(crate) export_sheet: ExportSheet,
    pub(crate) quit: QuitQuestion,
    pub(crate) photo_format: SaveFormat,
    pub(crate) roll_title: Option<String>,
    window_title: String,
    pub(crate) settings: Settings,
    #[cfg(target_os = "macos")]
    pub(crate) menu: Option<menu::MenuBar>,
    /// The window fills the screen; it has no window controls then.
    pub(crate) full_screen: bool,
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
        self.quit.guard(ctx, self.workbench.unexported_photos());
        if polled.import_started && !self.workbench.holds_canvas() {
            self.close_arrange();
        }
        if !polled.files_to_replace.is_empty() {
            let folder_name = self.workbench.roll_folder_name();
            self.export_sheet
                .ask_to_replace(folder_name, polled.files_to_replace);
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
        self.quit.show(&ctx, self.workbench.unexported_photos());

        match self.export_sheet.show(&ctx, &self.workbench) {
            Some(ExportSheetAction::ChooseFolder) => self.request_file(FilePanelMode::SaveFolder),
            Some(ExportSheetAction::Export(export)) => self.jobs.export_roll(
                &mut self.workbench,
                &export.folder,
                export.format.extension(),
                SaveOptions {
                    jpeg_quality: export.quality,
                },
                export.replace,
            ),
            None => {}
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
                    let shown = self.workbench.shown_photo();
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
                    let actions = self.sidebar.show(ui, &view, shown, busy, &mut thumbnail);
                    self.thumbnails = thumbnails;
                    self.handle_sidebar(&ctx, actions);
                });
        }
        if self.inspector.visible {
            egui::Panel::right("inspector")
                .frame(egui::Frame::new().fill(palette.inspector))
                .resizable(true)
                .default_size(300.0)
                .size_range(260.0..=420.0)
                .show(ui, |ui| {
                    let enabled = self.enabled_commands();
                    let view = InspectorView {
                        workbench: &self.workbench,
                        picker: self.picker,
                        enabled: &enabled,
                    };
                    let actions = self.inspector.show(ui, &view);
                    self.handle_inspector(&ctx, actions);
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.canvas))
            .show(ui, |ui| {
                if self.workbench.follow_crop() {
                    // The toolbar is already drawn for the photo before.
                    ctx.request_repaint();
                }
                if self.stage(&ctx, ui) {
                    return;
                }
                if self.gpu_available {
                    let actions = self.canvas.show(ui, &self.workbench, self.picker);
                    self.handle_canvas(&ctx, actions);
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
        self.quit.tell_system(self.workbench.unexported_photos());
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
    texture(ctx, format!("thumbnail-{}", image.id.0), &image.thumbnail)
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
            report_problem,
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
            report_problem,
            file_panel: FilePanel::new(wake),
            requested_panel: None,
            photo_to_export: None,
            thumbnails: HashMap::new(),
            canvas: Canvas::default(),
            gpu_available,
            picker: None,
            arrange: None,
            sidebar: Sidebar::new(),
            show_sidebar: true,
            inspector: Inspector::new(),
            export_sheet,
            quit: QuitQuestion::default(),
            photo_format: SaveFormat::Jpeg,
            roll_title: None,
            window_title: String::new(),
            settings,
            #[cfg(target_os = "macos")]
            menu: menu::MenuBar::install(&cc.egui_ctx),
            full_screen: false,
        }
    }

    /// Frames a Remove command acts on: what the sidebar highlights, or the
    /// photo on the canvas while the sidebar is hidden.
    pub(crate) fn removal_targets(&self) -> Vec<ImageId> {
        let selection: &[ImageId] = if self.show_sidebar {
            &self.sidebar.selection
        } else {
            &[]
        };
        self.workbench.removal_targets(selection)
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
            self.workbench.report_error(error.to_string());
        }
        self.follow_roll();
    }

    /// Drops what the window holds of the roll before a removal, undo or
    /// redo, and marks the photo that is on the canvas now.
    pub(crate) fn follow_roll(&mut self) {
        let roll = self.workbench.roll();
        self.thumbnails.retain(|id, _| roll.get(*id).is_some());
        self.sidebar.select(self.workbench.shown_frame());
        self.picker = None;
        self.close_arrange();
    }

    /// Drops what the user selected and typed for a roll that a new one
    /// replaces. An open name field would give the old name to the new roll.
    pub(crate) fn forget_roll(&mut self) {
        self.sidebar = Sidebar::new();
        self.roll_title = None;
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

    /// Opens crop mode, or closes it without its selection.
    pub(crate) fn toggle_crop(&mut self) {
        if self.workbench.is_cropping() {
            self.workbench.leave_crop();
        } else {
            self.workbench.begin_crop();
        }
        self.picker = None;
    }

    pub(crate) fn group(&mut self, frames: Vec<ImageId>) {
        match self.workbench.group_frames(&frames) {
            Ok(_) => {
                self.sidebar.selection.clear();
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

    fn handle_inspector(&mut self, ctx: &egui::Context, actions: Vec<InspectorAction>) {
        for action in actions {
            match action {
                InspectorAction::Edit(edits) => self.workbench.update_current_edits(edits),
                InspectorAction::EditAll(edits) => self.workbench.apply_edits_to_all(edits),
                InspectorAction::Describe(metadata) => {
                    self.workbench.update_current_metadata(metadata);
                }
                InspectorAction::DescribeAll(metadata) => {
                    self.workbench.apply_metadata_to_all(metadata);
                }
                InspectorAction::Pick(picker) => {
                    if picker.is_some() && self.workbench.is_cropping() {
                        self.toggle_crop();
                    }
                    self.picker = picker;
                }
                InspectorAction::Rename(id, name) => self.workbench.rename_panorama(id, &name),
                InspectorAction::SetOptions(options) => self.workbench.update_options(options),
                InspectorAction::Run(command) => self.run_command(ctx, command),
            }
        }
    }

    fn handle_canvas(&mut self, ctx: &egui::Context, actions: Vec<CanvasAction>) {
        for action in actions {
            match action {
                CanvasAction::BeginCropDrag(handle, anchor) => {
                    self.workbench.begin_crop_drag(handle, anchor);
                }
                CanvasAction::DragCrop(pointer, smallest) => {
                    self.workbench.drag_crop(pointer, smallest);
                }
                CanvasAction::EndCropDrag => self.workbench.end_crop_drag(),
                CanvasAction::Edit(edits) => self.workbench.update_current_edits(edits),
                CanvasAction::Pick(x, y) => {
                    let picked = match self.picker {
                        Some(Picker::FilmBase) => self.workbench.pick_film_base(x, y),
                        Some(Picker::Tone(point)) => self.workbench.pick_tone_point(point, x, y),
                        None => false,
                    };
                    if picked {
                        self.picker = None;
                    }
                }
                CanvasAction::Run(command) => self.run_command(ctx, command),
            }
        }
    }

    /// Shows the frames of an unstitched panorama, or several selected ones.
    /// Returns false when the canvas has a photo to show instead.
    fn stage(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) -> bool {
        let shown = match self.workbench.shown_photo() {
            Some(RollItem::Panorama(id)) if self.workbench.result().is_none() => Some(id),
            _ => None,
        };
        let selected = self.sidebar.selection.len();
        if selected < 2 && shown.is_none() {
            return false;
        }
        let view = self.workbench.roll_view();
        let (stage, frames) = match shown.and_then(|id| view.panorama(id)) {
            Some(row) if selected < 2 => {
                let frames = row.frames.iter().map(|frame| frame.id).collect();
                (Stage::Panorama(row), frames)
            }
            _ => (Stage::Selection(selected), self.sidebar.selection.clone()),
        };
        let textures: Vec<egui::TextureHandle> = frames
            .into_iter()
            .filter_map(|id| self.thumbnail_of(ctx, id))
            .collect();
        let enabled = self.enabled_commands();
        if let Some(command) = show_stage(ui, &stage, &textures, self.progress(), &enabled) {
            self.run_command(ctx, command);
        }
        true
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
                .report_error("The file dialog stopped unexpectedly."),
        }
    }

    pub(crate) fn open_arrange(&mut self, ctx: &egui::Context) {
        let thumbnails = &mut self.thumbnails;
        self.arrange = Some(ArrangeState::new(ctx, &self.workbench, |image| {
            let load = || load_thumbnail(ctx, image);
            thumbnails.entry(image.id).or_insert_with(load).clone()
        }));
    }

    pub(crate) fn close_arrange(&mut self) {
        self.arrange = None;
    }

    fn arrange_window(&mut self, ctx: &egui::Context) {
        let action = self.arrange.as_mut().and_then(|window| window.show(ctx));
        if action.is_some() {
            self.close_arrange();
        }
        if let Some(ArrangeAction::Stitch(placements)) = action {
            self.workbench.set_rough_placements(&placements);
            self.jobs.stitch(&mut self.workbench);
        }
    }

    fn thumbnail_of(&mut self, ctx: &egui::Context, id: ImageId) -> Option<egui::TextureHandle> {
        let image = self.workbench.roll().get(id)?;
        let load = || load_thumbnail(ctx, image);
        Some(self.thumbnails.entry(id).or_insert_with(load).clone())
    }

    pub(crate) fn open_settings(&mut self, pane: SettingsPane) {
        self.settings.open = true;
        self.settings.pane = pane;
        self.agent_setup.check();
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings.open {
            return;
        }
        let mut shown = self.settings.pane;
        let mut chosen = false;
        let closed = sheet::split_window(
            ctx,
            "Settings",
            egui::vec2(640.0, 520.0),
            180.0,
            |ui| chosen = pane_list(ui, &mut shown),
            |ui| self.settings_pane(ui),
        );
        self.settings.open = !closed;
        if chosen {
            self.open_settings(shown);
        }
    }

    fn settings_pane(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(20, 12))
            .show(ui, |ui| ui.heading(self.settings.pane.title()));
        egui::ScrollArea::vertical()
            .id_salt(self.settings.pane.title())
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(20, 4))
                    .show(ui, |ui| match self.settings.pane {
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
                            advanced_section(ui, &mut self.inspector.stitching_details);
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
