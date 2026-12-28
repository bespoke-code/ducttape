//! Runs the commands of the app and tells which of them can run now.

use eframe::egui;

use crate::app::DucttapeApp;
use crate::command::{delete_presses, pressed_shortcuts, Command};
use crate::file_panel::FilePanelMode;
use crate::inspector::InspectorTab;

impl DucttapeApp {
    pub(crate) fn can_run(&self, command: Command) -> bool {
        if self.file_panel.is_open() && command != Command::Quit {
            return false;
        }
        let workbench = &self.workbench;
        match command {
            Command::NewRoll => workbench.can_start_new_roll(),
            Command::AddImages | Command::OpenFolder => workbench.can_add_scans(),
            Command::Export => workbench.can_export_roll(),
            Command::ExportPhoto => workbench.can_export_photo(),
            Command::Settings
            | Command::Quit
            | Command::ZoomIn
            | Command::ZoomOut
            | Command::ZoomToFit
            | Command::ToggleSidebar
            | Command::ToggleInspector
            | Command::ReportProblem => true,
            Command::Undo => self.history_is_free() && workbench.can_undo(),
            Command::Redo => self.history_is_free() && workbench.can_redo(),
            Command::NewPanorama => workbench.can_group(&self.sidebar.selection),
            Command::Stitch => workbench.can_stitch(),
            Command::StitchAll => workbench.can_stitch_all(),
            Command::RoughArrange => workbench.can_arrange(),
            Command::RemoveImage => workbench.can_remove(&self.removal_targets()),
            Command::LevelsAndCurves | Command::Crop | Command::ShowOriginal => {
                workbench.can_edit()
            }
            Command::ShowPanorama => workbench.can_show_panorama(),
        }
    }

    /// The commands that can run now.
    pub(crate) fn enabled_commands(&self) -> Vec<Command> {
        let mut commands = Command::ALL.to_vec();
        commands.retain(|command| self.can_run(*command));
        commands
    }

    pub(crate) fn menu_title(&self, command: Command) -> &'static str {
        match command {
            Command::ToggleSidebar if self.show_sidebar => "Hide Sidebar",
            Command::ToggleSidebar => "Show Sidebar",
            Command::ToggleInspector if self.inspector.visible => "Hide Inspector",
            Command::ToggleInspector => "Show Inspector",
            other => other.menu_title(),
        }
    }

    pub(crate) fn run_command(&mut self, ctx: &egui::Context, command: Command) {
        if command.belongs_to_text() && ctx.text_edit_focused() {
            ctx.input_mut(|input| input.events.extend(command.key_press()));
            return;
        }
        self.settle(ctx);
        if !self.can_run(command) || (command.conflicts_with_text() && ctx.text_edit_focused()) {
            return;
        }
        match command {
            Command::NewRoll => {
                self.workbench.clear();
                self.thumbnails.clear();
                self.forget_roll();
                self.close_arrange();
                self.jobs.cancel_batch();
            }
            Command::AddImages => self.request_file(FilePanelMode::AddImages),
            Command::OpenFolder => self.request_file(FilePanelMode::OpenFolder),
            Command::Export => self.export_sheet.open(),
            Command::ExportPhoto => self.request_file(FilePanelMode::SaveImage),
            Command::Settings => self.open_settings(self.settings.pane),
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::Undo => {
                self.workbench.undo();
                self.follow_roll();
            }
            Command::Redo => {
                self.workbench.redo();
                self.follow_roll();
            }
            Command::NewPanorama => {
                let frames = self.sidebar.selection.clone();
                self.group(frames);
            }
            Command::Stitch => self.jobs.stitch(&mut self.workbench),
            Command::StitchAll => self.jobs.stitch_all(&mut self.workbench),
            Command::RoughArrange => self.open_arrange(ctx),
            Command::RemoveImage => {
                let frames = self.removal_targets();
                self.remove(frames);
            }
            Command::LevelsAndCurves => {
                self.inspector.visible = true;
                self.inspector.tab = InspectorTab::Adjust;
                self.inspector.levels_open = true;
            }
            Command::Crop => self.toggle_crop(),
            Command::ShowOriginal => {
                let show = self.workbench.show_edits();
                self.workbench.set_show_edits(!show);
            }
            Command::ShowPanorama => {
                let _ = self.workbench.show_stitched();
                self.picker = None;
            }
            Command::ToggleSidebar => self.show_sidebar = !self.show_sidebar,
            Command::ToggleInspector => self.inspector.visible = !self.inspector.visible,
            Command::ZoomIn => self.preview.zoom = (self.preview.zoom * 1.25).min(20.0),
            Command::ZoomOut => self.preview.zoom = (self.preview.zoom / 1.25).max(0.1),
            Command::ZoomToFit => {
                self.preview.zoom = 1.0;
                self.preview.pan = egui::Vec2::ZERO;
            }
            Command::ReportProblem => (self.report_problem)(),
        }
    }

    /// Commands chosen this frame. macOS delivers them through the menu bar,
    /// which owns the key equivalents; elsewhere they come from shortcuts.
    pub(crate) fn pending_commands(&mut self, ctx: &egui::Context) -> Vec<Command> {
        let mut commands = self.shortcut_commands(ctx);
        if !self.holds_delete_key(ctx) {
            let presses = ctx.input(|input| delete_presses(&input.events));
            commands.extend(std::iter::repeat_n(Command::RemoveImage, presses));
        }
        commands
    }

    fn shortcut_commands(&self, ctx: &egui::Context) -> Vec<Command> {
        #[cfg(target_os = "macos")]
        if let Some(menu) = &self.menu {
            return menu.take_commands(ctx);
        }
        if self.dialog_open() {
            return Vec::new();
        }
        pressed_shortcuts(ctx)
    }

    /// Rough Arrange, the sheets and the question of an agent are about the
    /// roll as it is now, and a batch about the panoramas it started with.
    fn history_is_free(&self) -> bool {
        self.jobs.is_idle(&self.workbench)
            && !self.dialog_open()
            && self.arrange.is_none()
            && self.agent.question().is_none()
    }

    /// True while the user works in something other than the roll, where
    /// Delete must not remove photos.
    fn holds_delete_key(&self, ctx: &egui::Context) -> bool {
        self.dialog_open()
            || self.settings.open
            || self.arrange.is_some()
            || self.workbench.is_cropping()
            || egui::Popup::is_any_open(ctx)
            || ctx.memory(|memory| memory.top_modal_layer().is_some())
    }

    pub(crate) fn dialog_open(&self) -> bool {
        self.file_panel.is_open() || self.export_sheet.is_open() || self.quit.is_open()
    }
}
