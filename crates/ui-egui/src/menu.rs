//! The macOS menu bar. Each item maps to a [`Command`]; standard items use the
//! system implementations.

use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;

use eframe::egui;
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{AboutMetadata, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};

use crate::command::Command;

/// Text editing from the Edit menu. AppKit sends the standard items to a native
/// text view and swallows their key equivalents when there is none, so egui
/// text fields need items of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextEditing {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl TextEditing {
    const ALL: [Self; 4] = [Self::Cut, Self::Copy, Self::Paste, Self::SelectAll];

    fn id(self) -> &'static str {
        match self {
            Self::Cut => "cut",
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::SelectAll => "select-all",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|editing| editing.id() == id)
    }

    fn menu_item(self) -> MenuItem {
        let (title, code) = match self {
            Self::Cut => ("Cut", Code::KeyX),
            Self::Copy => ("Copy", Code::KeyC),
            Self::Paste => ("Paste", Code::KeyV),
            Self::SelectAll => ("Select All", Code::KeyA),
        };
        let accelerator = Accelerator::new(Modifiers::META, code);
        MenuItem::with_id(self.id(), title, true, Some(accelerator))
    }

    fn system_item(self) -> PredefinedMenuItem {
        match self {
            Self::Cut => PredefinedMenuItem::cut(None),
            Self::Copy => PredefinedMenuItem::copy(None),
            Self::Paste => PredefinedMenuItem::paste(None),
            Self::SelectAll => PredefinedMenuItem::select_all(None),
        }
    }

    /// Hands the edit to the focused text field. Call it before the fields of
    /// the frame are drawn.
    fn apply(self, ctx: &egui::Context) {
        let event = match self {
            Self::Cut => egui::Event::Cut,
            Self::Copy => egui::Event::Copy,
            // Only the window integration can read the clipboard.
            Self::Paste => {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                return;
            }
            Self::SelectAll => egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::MAC_CMD | egui::Modifiers::COMMAND,
            },
        };
        ctx.input_mut(|input| input.events.push(event));
    }
}

enum Choice {
    Command(Command),
    Editing(TextEditing),
}

impl Choice {
    fn from_id(id: &str) -> Option<Self> {
        Command::from_id(id)
            .map(Self::Command)
            .or_else(|| TextEditing::from_id(id).map(Self::Editing))
    }
}

pub(crate) struct MenuBar {
    _menu: Menu,
    items: Vec<(Command, MenuItem, bool)>,
    edit: Submenu,
    editing: Vec<MenuItem>,
    system_editing: Vec<PredefinedMenuItem>,
    events: Receiver<Choice>,
}

impl MenuBar {
    pub(crate) fn install(ctx: &egui::Context) -> Option<Self> {
        let (sender, events) = mpsc::channel();
        let sender = Mutex::new(sender);
        let repaint = ctx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(choice) = Choice::from_id(event.id().as_ref()) {
                if let Ok(sender) = sender.lock() {
                    let _ = sender.send(choice);
                }
                repaint.request_repaint();
            }
        }));

        let mut items = Vec::new();
        let mut item = |command: Command| {
            let accelerator = shortcut(command);
            let entry = MenuItem::with_id(command.id(), command.menu_title(), true, accelerator);
            items.push((command, entry.clone(), true));
            entry
        };
        let separator = PredefinedMenuItem::separator;

        let app = Submenu::with_items(
            "ducttape",
            true,
            &[
                &PredefinedMenuItem::about(
                    Some("About ducttape"),
                    Some(AboutMetadata {
                        name: Some("ducttape".to_owned()),
                        version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                        // Otherwise macOS repeats the version as a build number.
                        short_version: Some(String::new()),
                        ..Default::default()
                    }),
                ),
                &separator(),
                &item(Command::Settings),
                &separator(),
                &PredefinedMenuItem::services(None),
                &separator(),
                &PredefinedMenuItem::hide(Some("Hide ducttape")),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &separator(),
                &item(Command::Quit),
            ],
        )
        .ok()?;
        let file = Submenu::with_items(
            "File",
            true,
            &[
                &item(Command::NewRoll),
                &item(Command::AddImages),
                &item(Command::OpenFolder),
                &separator(),
                &PredefinedMenuItem::close_window(None),
                &separator(),
                &item(Command::Export),
                &item(Command::ExportPhoto),
            ],
        )
        .ok()?;
        let editing: Vec<_> = TextEditing::ALL.map(TextEditing::menu_item).into();
        let system_editing = TextEditing::ALL.map(TextEditing::system_item).into();
        let edit = Submenu::with_items(
            "Edit",
            true,
            &[&item(Command::Undo), &item(Command::Redo), &separator()],
        )
        .ok()?;
        edit.append_items(&as_items(&editing)).ok()?;
        let image = Submenu::with_items(
            "Image",
            true,
            &[
                &item(Command::NewPanorama),
                &item(Command::Stitch),
                &item(Command::StitchAll),
                &item(Command::RoughArrange),
                &separator(),
                &item(Command::RemoveImage),
                &separator(),
                &item(Command::LevelsAndCurves),
                &item(Command::Crop),
            ],
        )
        .ok()?;
        let view = Submenu::with_items(
            "View",
            true,
            &[
                &item(Command::ShowOriginal),
                &item(Command::ShowPanorama),
                &separator(),
                &item(Command::ToggleSidebar),
                &item(Command::ToggleInspector),
                &separator(),
                &item(Command::ZoomIn),
                &item(Command::ZoomOut),
                &item(Command::ZoomToFit),
                &separator(),
                &PredefinedMenuItem::fullscreen(None),
            ],
        )
        .ok()?;
        let window = Submenu::with_items(
            "Window",
            true,
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::maximize(Some("Zoom")),
                &separator(),
                &PredefinedMenuItem::bring_all_to_front(None),
            ],
        )
        .ok()?;

        let help = Submenu::with_items("Help", true, &[&item(Command::ReportProblem)]).ok()?;

        let menu = Menu::with_items(&[&app, &file, &edit, &image, &view, &window, &help]).ok()?;
        menu.init_for_nsapp();
        window.set_as_windows_menu_for_nsapp();
        help.set_as_help_menu_for_nsapp();
        Some(Self {
            _menu: menu,
            items,
            edit,
            editing,
            system_editing,
            events,
        })
    }

    /// Commands chosen since the last frame, by mouse or key equivalent. Text
    /// editing goes straight to the focused text field.
    pub(crate) fn take_commands(&self, ctx: &egui::Context) -> Vec<Command> {
        self.events
            .try_iter()
            .filter_map(|choice| match choice {
                Choice::Command(command) => Some(command),
                Choice::Editing(editing) => {
                    editing.apply(ctx);
                    None
                }
            })
            .collect()
    }

    /// Runs a system panel with the standard Edit items, which reach the
    /// panel's native text fields.
    pub(crate) fn with_system_editing<T>(&self, panel: impl FnOnce() -> T) -> T {
        let own = as_items(&self.editing);
        let system = as_items(&self.system_editing);
        self.swap_editing(&own, &system);
        let result = panel();
        self.swap_editing(&system, &own);
        result
    }

    fn swap_editing(&self, from: &[&dyn IsMenuItem], to: &[&dyn IsMenuItem]) {
        // They are the last items, below Undo and Redo.
        let position = self.edit.items().len().saturating_sub(from.len());
        let swapped = from
            .iter()
            .try_for_each(|item| self.edit.remove(*item))
            .and_then(|()| self.edit.insert_items(to, position));
        if let Err(error) = swapped {
            log::warn!("cannot change the Edit menu: {error}");
        }
    }

    /// Greys out items that cannot run now and renames toggles. Only changed
    /// items reach AppKit.
    pub(crate) fn update(
        &mut self,
        enabled: impl Fn(Command) -> bool,
        title: impl Fn(Command) -> &'static str,
    ) {
        for (command, item, current) in &mut self.items {
            let next = enabled(*command);
            if next != *current {
                item.set_enabled(next);
                *current = next;
            }
            if matches!(command, Command::ToggleSidebar | Command::ToggleInspector) {
                let text = title(*command);
                if item.text() != text {
                    item.set_text(text);
                }
            }
        }
    }
}

fn as_items<T: IsMenuItem>(items: &[T]) -> Vec<&dyn IsMenuItem> {
    items.iter().map(|item| item as &dyn IsMenuItem).collect()
}

fn shortcut(command: Command) -> Option<Accelerator> {
    let (modifiers, code) = command.shortcut()?;
    let mut mods = Modifiers::META;
    if modifiers.shift {
        mods |= Modifiers::SHIFT;
    }
    if modifiers.alt {
        mods |= Modifiers::ALT;
    }
    let code = match code {
        egui::Key::O => Code::KeyO,
        egui::Key::E => Code::KeyE,
        egui::Key::Q => Code::KeyQ,
        egui::Key::R => Code::KeyR,
        egui::Key::L => Code::KeyL,
        egui::Key::K => Code::KeyK,
        egui::Key::P => Code::KeyP,
        egui::Key::N => Code::KeyN,
        egui::Key::G => Code::KeyG,
        egui::Key::S => Code::KeyS,
        egui::Key::Z => Code::KeyZ,
        egui::Key::I => Code::KeyI,
        egui::Key::Comma => Code::Comma,
        egui::Key::Backspace => Code::Backspace,
        egui::Key::Equals => Code::Equal,
        egui::Key::Minus => Code::Minus,
        egui::Key::Num9 => Code::Digit9,
        _ => return None,
    };
    Some(Accelerator::new(mods, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws a focused text field, applies `editing` in the next frame, and
    /// returns the selected characters and the output of that frame.
    fn edit(text: &mut String, editing: TextEditing) -> (std::ops::Range<usize>, egui::FullOutput) {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("field");
        let mut frame = |editing: Option<TextEditing>| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                if let Some(editing) = editing {
                    editing.apply(ui.ctx());
                }
                ui.add(egui::TextEdit::singleline(text).id(id))
                    .request_focus();
            });
            output.textures_delta.clear();
            output
        };
        frame(None);
        frame(Some(TextEditing::SelectAll));
        let output = frame(Some(editing));
        let selection = egui::text_edit::TextEditState::load(&ctx, id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| range.as_sorted_char_range())
            .unwrap();
        (selection.start.into()..selection.end.into(), output)
    }

    fn copied(output: &egui::FullOutput) -> Option<&str> {
        output
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.as_str()),
                _ => None,
            })
    }

    #[test]
    fn select_all_selects_the_focused_text() {
        let mut text = "Roll 12".to_owned();
        assert_eq!(edit(&mut text, TextEditing::SelectAll).0, 0..7);
    }

    #[test]
    fn copy_and_cut_take_the_selected_text() {
        let mut text = "Roll 12".to_owned();
        let (_, output) = edit(&mut text, TextEditing::Copy);
        assert_eq!(copied(&output), Some("Roll 12"));
        assert_eq!(text, "Roll 12");

        let (_, output) = edit(&mut text, TextEditing::Cut);
        assert_eq!(copied(&output), Some("Roll 12"));
        assert!(text.is_empty());
    }

    #[test]
    fn paste_asks_the_window_for_the_clipboard() {
        let (_, output) = edit(&mut String::new(), TextEditing::Paste);
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(commands.contains(&egui::ViewportCommand::RequestPaste));
    }

    #[test]
    fn menu_ids_are_unambiguous() {
        for editing in TextEditing::ALL {
            assert_eq!(TextEditing::from_id(editing.id()), Some(editing));
            assert_eq!(Command::from_id(editing.id()), None);
        }
    }
}
