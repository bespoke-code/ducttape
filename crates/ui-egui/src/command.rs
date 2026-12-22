//! Commands shared by the menu bar, keyboard shortcuts, the toolbar and
//! context menus.

use eframe::egui;

use stitch_ui_core::FilePanelMode;

use crate::app::DucttapeApp;
use crate::inspector::InspectorTab;
use crate::sidebar::Sidebar;

/// A user intent shared by the menu bar, keyboard shortcuts, the toolbar and
/// context menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    NewRoll,
    AddImages,
    OpenFolder,
    Export,
    ExportPhoto,
    Settings,
    Quit,
    NewPanorama,
    Stitch,
    StitchAll,
    RoughArrange,
    RemoveImage,
    LevelsAndCurves,
    Crop,
    ShowOriginal,
    ShowPanorama,
    ToggleSidebar,
    ToggleInspector,
    ZoomIn,
    ZoomOut,
    ZoomToFit,
}

impl Command {
    const ALL: [Self; 21] = [
        Self::NewRoll,
        Self::AddImages,
        Self::OpenFolder,
        Self::Export,
        Self::ExportPhoto,
        Self::Settings,
        Self::Quit,
        Self::NewPanorama,
        Self::Stitch,
        Self::StitchAll,
        Self::RoughArrange,
        Self::RemoveImage,
        Self::LevelsAndCurves,
        Self::Crop,
        Self::ShowOriginal,
        Self::ShowPanorama,
        Self::ToggleSidebar,
        Self::ToggleInspector,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomToFit,
    ];

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::NewRoll => "new-roll",
            Self::AddImages => "add-images",
            Self::OpenFolder => "open-folder",
            Self::Export => "export",
            Self::ExportPhoto => "export-photo",
            Self::Settings => "settings",
            Self::Quit => "quit",
            Self::NewPanorama => "new-panorama",
            Self::Stitch => "stitch",
            Self::StitchAll => "stitch-all",
            Self::RoughArrange => "rough-arrange",
            Self::RemoveImage => "remove-image",
            Self::LevelsAndCurves => "levels-and-curves",
            Self::Crop => "crop",
            Self::ShowOriginal => "show-original",
            Self::ShowPanorama => "show-panorama",
            Self::ToggleSidebar => "toggle-sidebar",
            Self::ToggleInspector => "toggle-inspector",
            Self::ZoomIn => "zoom-in",
            Self::ZoomOut => "zoom-out",
            Self::ZoomToFit => "zoom-to-fit",
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.id() == id)
    }

    /// Title-case labels with an ellipsis when another step follows, as the
    /// macOS Human Interface Guidelines ask for.
    pub(crate) fn menu_title(self) -> &'static str {
        match self {
            Self::NewRoll => "New Roll",
            Self::AddImages => "Add Images…",
            Self::OpenFolder => "Open Folder…",
            Self::Export => "Export Roll…",
            Self::ExportPhoto => "Export Photo…",
            Self::Settings => "Settings…",
            Self::Quit => "Quit ducttape",
            Self::NewPanorama => "New Panorama from Selection",
            Self::Stitch => "Stitch Panorama",
            Self::StitchAll => "Stitch All Panoramas",
            Self::RoughArrange => "Rough Arrange…",
            Self::RemoveImage => "Remove from Roll",
            Self::LevelsAndCurves => "Levels & Curves",
            Self::Crop => "Crop",
            Self::ShowOriginal => "Show Original",
            Self::ShowPanorama => "Show Panorama",
            Self::ToggleSidebar => "Show or Hide Sidebar",
            Self::ToggleInspector => "Show or Hide Inspector",
            Self::ZoomIn => "Zoom In",
            Self::ZoomOut => "Zoom Out",
            Self::ZoomToFit => "Zoom to Fit",
        }
    }

    /// Command-key shortcut (Control on Linux) plus any Shift or Option.
    pub(crate) fn shortcut(self) -> Option<(egui::Modifiers, egui::Key)> {
        use egui::{Key, Modifiers};
        let plain = Modifiers::NONE;
        let shift = Modifiers::SHIFT;
        let alt = Modifiers::ALT;
        Some(match self {
            Self::NewRoll => (plain, Key::N),
            Self::AddImages => (plain, Key::O),
            Self::OpenFolder => (shift, Key::O),
            Self::Export => (plain, Key::E),
            Self::ExportPhoto => (shift, Key::E),
            Self::Settings => (plain, Key::Comma),
            Self::Quit => (plain, Key::Q),
            Self::NewPanorama => (alt, Key::G),
            Self::Stitch => (plain, Key::R),
            Self::StitchAll => (alt, Key::R),
            Self::RoughArrange => (shift, Key::R),
            Self::RemoveImage => (plain, Key::Backspace),
            Self::LevelsAndCurves => (plain, Key::L),
            Self::Crop => (plain, Key::K),
            Self::ToggleSidebar => (alt, Key::S),
            Self::ToggleInspector => (alt, Key::I),
            Self::ZoomIn => (plain, Key::Equals),
            Self::ZoomOut => (plain, Key::Minus),
            Self::ZoomToFit => (plain, Key::Num9),
            Self::ShowOriginal | Self::ShowPanorama => return None,
        })
    }

    /// Commands that act on the sidebar must not fire while a text field
    /// is being edited, where the same keys edit text.
    fn conflicts_with_text(self) -> bool {
        matches!(self, Self::RemoveImage)
    }
}

pub(crate) fn shortcut_text(ctx: &egui::Context, command: Command) -> String {
    command
        .shortcut()
        .map(|(modifiers, key)| {
            ctx.format_shortcut(&egui::KeyboardShortcut::new(
                modifiers | egui::Modifiers::COMMAND,
                key,
            ))
        })
        .unwrap_or_default()
}

impl DucttapeApp {
    pub(crate) fn can_run(&self, command: Command) -> bool {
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
            | Command::ToggleInspector => true,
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

    pub(crate) fn menu_title(&self, command: Command) -> &'static str {
        match command {
            Command::ToggleSidebar if self.show_sidebar => "Hide Sidebar",
            Command::ToggleSidebar => "Show Sidebar",
            Command::ToggleInspector if self.show_inspector => "Hide Inspector",
            Command::ToggleInspector => "Show Inspector",
            other => other.menu_title(),
        }
    }

    pub(crate) fn run_command(&mut self, ctx: &egui::Context, command: Command) {
        if !self.can_run(command)
            || (command.conflicts_with_text() && ctx.egui_wants_keyboard_input())
        {
            return;
        }
        match command {
            Command::NewRoll => {
                self.workbench.clear();
                self.thumbnails.clear();
                self.sidebar = Sidebar::new();
                self.close_arrange();
                self.jobs.cancel_batch();
            }
            Command::AddImages => self.request_file(FilePanelMode::AddImages),
            Command::OpenFolder => self.request_file(FilePanelMode::OpenFolder),
            Command::Export => self.export_sheet.open(),
            Command::ExportPhoto => self.request_file(FilePanelMode::SaveImage),
            Command::Settings => self.open_settings(self.settings_pane),
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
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
                self.show_inspector = true;
                self.inspector_tab = InspectorTab::Adjust;
                self.levels_open = true;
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
            Command::ToggleInspector => self.show_inspector = !self.show_inspector,
            Command::ZoomIn => self.preview.zoom = (self.preview.zoom * 1.25).min(20.0),
            Command::ZoomOut => self.preview.zoom = (self.preview.zoom / 1.25).max(0.1),
            Command::ZoomToFit => {
                self.preview.zoom = 1.0;
                self.preview.pan = egui::Vec2::ZERO;
            }
        }
    }

    /// Commands chosen this frame. macOS delivers them through the menu bar,
    /// which owns the key equivalents; elsewhere they come from shortcuts.
    pub(crate) fn pending_commands(&mut self, ctx: &egui::Context) -> Vec<Command> {
        #[cfg(target_os = "macos")]
        if let Some(menu) = &self.menu {
            return menu.take_commands();
        }
        if self.dialog_open() {
            return Vec::new();
        }
        // Shortcuts with Shift or Option first, so Command-O does not also
        // match Shift-Command-O.
        let mut shortcuts: Vec<(Command, egui::KeyboardShortcut)> = Command::ALL
            .into_iter()
            .filter_map(|command| {
                let (modifiers, key) = command.shortcut()?;
                Some((
                    command,
                    egui::KeyboardShortcut::new(modifiers | egui::Modifiers::COMMAND, key),
                ))
            })
            .collect();
        shortcuts.sort_by_key(|(_, shortcut)| {
            std::cmp::Reverse(shortcut.modifiers.shift as u8 + shortcut.modifiers.alt as u8)
        });
        ctx.input_mut(|input| {
            shortcuts
                .into_iter()
                .filter(|(_, shortcut)| input.consume_shortcut(shortcut))
                .map(|(command, _)| command)
                .collect()
        })
    }

    fn dialog_open(&self) -> bool {
        self.dialog.is_open() || self.export_sheet.is_open() || self.replace_alert.is_some()
    }
}
