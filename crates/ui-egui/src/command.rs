//! Commands shared by the menu bar, keyboard shortcuts, the toolbar and
//! context menus.

use eframe::egui;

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
    Undo,
    Redo,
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
    ReportProblem,
}

impl Command {
    pub(crate) const ALL: [Self; 24] = [
        Self::NewRoll,
        Self::AddImages,
        Self::OpenFolder,
        Self::Export,
        Self::ExportPhoto,
        Self::Settings,
        Self::Quit,
        Self::Undo,
        Self::Redo,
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
        Self::ReportProblem,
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
            Self::Undo => "undo",
            Self::Redo => "redo",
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
            Self::ReportProblem => "report-problem",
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
            Self::Undo => "Undo",
            Self::Redo => "Redo",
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
            Self::ReportProblem => "Report a Problem…",
        }
    }

    /// `title` with the shortcut behind it.
    pub(crate) fn tooltip(self, title: &str) -> String {
        match self.shortcut() {
            Some((modifiers, key)) => {
                let shortcut =
                    egui::KeyboardShortcut::new(modifiers | egui::Modifiers::COMMAND, key);
                let mac = cfg!(target_os = "macos");
                let names = if mac {
                    &egui::ModifierNames::SYMBOLS
                } else {
                    &egui::ModifierNames::NAMES
                };
                format!("{title}  {}", shortcut.format(names, mac))
            }
            None => title.to_owned(),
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
            Self::Undo => (plain, Key::Z),
            Self::Redo => (shift, Key::Z),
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
            Self::ShowOriginal | Self::ShowPanorama | Self::ReportProblem => return None,
        })
    }

    /// Commands that act on the sidebar must not fire while a text field
    /// is being edited, where the same keys edit text.
    pub(crate) fn conflicts_with_text(self) -> bool {
        matches!(self, Self::RemoveImage)
    }

    /// Commands that a focused text field runs on its own text.
    pub(crate) fn belongs_to_text(self) -> bool {
        matches!(self, Self::Undo | Self::Redo)
    }

    /// The key press of the shortcut, for a text field that did not get it
    /// because the menu bar or the shortcuts took it.
    pub(crate) fn key_press(self) -> Option<egui::Event> {
        let (modifiers, key) = self.shortcut()?;
        let mac = cfg!(target_os = "macos");
        Some(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                command: true,
                mac_cmd: mac,
                ctrl: !mac,
                ..modifiers
            },
        })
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

/// Presses of Backspace or Delete without a modifier. The menu bar cannot own
/// these keys, because text fields need them. A held key counts once, so
/// that it does not empty the roll.
pub(crate) fn delete_presses(events: &[egui::Event]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Backspace | egui::Key::Delete,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if modifiers.is_none()
            )
        })
        .count()
}

/// Takes the shortcuts of this frame out of the input. A focused text field
/// keeps the keys that edit text.
pub(crate) fn pressed_shortcuts(ctx: &egui::Context) -> Vec<Command> {
    let typing = ctx.text_edit_focused();
    // Shortcuts with Shift or Option first, so Command-O does not also
    // match Shift-Command-O.
    let mut shortcuts: Vec<(Command, egui::KeyboardShortcut)> = Command::ALL
        .into_iter()
        .filter(|command| !(typing && command.conflicts_with_text()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    fn press(key: Key, modifiers: Modifiers, repeat: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        }
    }

    /// Presses Control-Backspace after "Roll 12" with the text field or a
    /// button focused, and returns the text and the commands.
    fn control_backspace(in_text: bool) -> (String, Vec<Command>) {
        let ctx = egui::Context::default();
        let mut text = "Roll 12".to_owned();
        let mut commands = Vec::new();
        let modifiers = Modifiers::CTRL | Modifiers::COMMAND;
        for events in [Vec::new(), vec![press(Key::Backspace, modifiers, false)]] {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                commands.extend(pressed_shortcuts(ui.ctx()));
                let field = ui.text_edit_singleline(&mut text);
                let button = ui.button("Export");
                if in_text { field } else { button }.request_focus();
            });
            output.textures_delta.clear();
        }
        (text, commands)
    }

    #[test]
    fn only_a_focused_text_field_keeps_the_keys_that_edit_text() {
        assert_eq!(control_backspace(true), ("Roll ".to_owned(), Vec::new()));
        assert_eq!(
            control_backspace(false),
            ("Roll 12".to_owned(), vec![Command::RemoveImage])
        );
    }

    #[test]
    fn a_text_field_gets_undo_and_redo_as_different_keys() {
        for command in Command::ALL {
            if !command.belongs_to_text() {
                continue;
            }
            let Some(egui::Event::Key { key, modifiers, .. }) = command.key_press() else {
                panic!("{command:?} has no key");
            };
            assert_eq!(key, Key::Z);
            assert!(modifiers.matches_logically(Modifiers::COMMAND));
            assert_eq!(modifiers.shift, command == Command::Redo);
        }
    }

    #[test]
    fn both_delete_keys_remove_once_per_press() {
        let plain = Modifiers::NONE;
        assert_eq!(delete_presses(&[press(Key::Backspace, plain, false)]), 1);
        assert_eq!(delete_presses(&[press(Key::Delete, plain, false)]), 1);
        let others = [
            press(Key::Backspace, plain, true),
            press(Key::Backspace, Modifiers::COMMAND, false),
            press(Key::Delete, Modifiers::SHIFT, false),
            press(Key::Enter, plain, false),
        ];
        assert_eq!(delete_presses(&others), 0);
    }
}
