//! The toolbar: the roll title with its status, the Add and main menus,
//! the stitch pull-down button and the tool buttons.

use eframe::egui;
use stitch_application::orientation;
use stitch_domain::TonePoint;
use stitch_ui_core::{Running, WorkbenchStatus};

use crate::app::{DucttapeApp, MACOS_WINDOW_CONTROLS_WIDTH};
use crate::command::{shortcut_text, Command};
use crate::icons::{self, Icon};
use crate::inspector::Picker;
#[cfg(target_os = "macos")]
use crate::native;
use crate::style;
use crate::widgets::{flip_buttons, plural, prominent, rotate_buttons, secondary};

/// Widest progress bar beside the roll title.
const PROGRESS_WIDTH: f32 = 110.0;
/// A narrower progress bar is only a dot and is left out.
const MIN_PROGRESS_WIDTH: f32 = 48.0;
/// Width kept for the Stop button beside the progress bar.
const STOP_WIDTH: f32 = 48.0;
/// The roll title keeps this width in the smallest window while work runs.
const MIN_TITLE_WIDTH: f32 = 64.0;
/// Width of the center tools, also in crop mode.
const CENTER_WIDTH: f32 = 430.0;
/// Widest field for renaming the roll.
const RENAME_WIDTH: f32 = 400.0;

/// Widths of the roll title and the progress bar in the `free` space left of
/// the center tools. The progress bar shrinks before the title does,
/// and has no width when it does not fit.
fn title_and_progress(free: f32, gap: f32, progress: bool, stop: bool) -> (f32, f32) {
    let free = if stop { free - STOP_WIDTH - gap } else { free };
    let bar = (free - gap - MIN_TITLE_WIDTH).min(PROGRESS_WIDTH);
    if progress && bar >= MIN_PROGRESS_WIDTH {
        (free - gap - bar, bar)
    } else {
        (free.max(MIN_TITLE_WIDTH), 0.0)
    }
}

/// The roll name on one line. It ends in an ellipsis when it does not fit.
fn name_label(name: &str) -> egui::Label {
    let text = egui::RichText::new(name).family(style::bold()).strong();
    egui::Label::new(text)
        .truncate()
        .sense(egui::Sense::click())
}

impl DucttapeApp {
    /// Subtitle under the roll name: status, or batch progress.
    fn subtitle(&self) -> String {
        if let Some((done, total)) = self.jobs.batch_progress() {
            return format!("Stitching {} of {total}", (done + 1).min(total));
        }
        if let Some(work) = self.workbench.running() {
            return match work {
                Running::Stitch { .. } => "Stitching…".to_owned(),
                Running::Import(import) => {
                    let total = import.total;
                    format!("{}/{total}", (import.done() + 1).min(total))
                }
                Running::Export { done, total } => {
                    format!("Exporting {} of {total}", (done + 1).min(*total))
                }
            };
        }
        match self.workbench.status() {
            WorkbenchStatus::Ready(message) => message.clone(),
            WorkbenchStatus::Empty | WorkbenchStatus::Failed(_) => {
                let view = self.workbench.roll_view();
                let frames = self.workbench.roll().len();
                if frames == 0 {
                    "No photos".to_owned()
                } else {
                    format!(
                        "{} panorama{} · {frames} photo{}",
                        view.panoramas.len(),
                        plural(view.panoramas.len()),
                        plural(frames)
                    )
                }
            }
        }
    }

    /// Overall progress for the title bar while work runs.
    pub(crate) fn progress(&self) -> Option<f32> {
        let part = |done: usize, total: usize| done as f32 / total.max(1) as f32;
        let current = match self.workbench.running()? {
            Running::Import(import) => return Some(part(import.done(), import.total)),
            Running::Export { done, total } => return Some(part(*done, *total)),
            Running::Stitch { fraction, .. } => *fraction,
        };
        Some(match self.jobs.batch_progress() {
            Some((done, total)) if total > 0 => (done as f32 + current) / total as f32,
            _ => current,
        })
    }

    /// In full screen macOS shows the title bar toolbar as an opaque bar over
    /// the window content, so the toolbar is hidden while the window fills
    /// the screen.
    pub(crate) fn follow_full_screen(&mut self, ctx: &egui::Context) {
        let full_screen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
        if full_screen == self.full_screen {
            return;
        }
        self.full_screen = full_screen;
        #[cfg(target_os = "macos")]
        native::show_title_bar_toolbar(!full_screen);
    }

    /// A unified toolbar: on macOS it shares the title bar with the window
    /// controls and drags the window like a title bar does. Leading: sidebar
    /// and the roll. Center: adding, stitching and the photo tools. Trailing:
    /// Original, the inspector and the prominent Export.
    pub(crate) fn toolbar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let background = ui.interact(
            ui.max_rect(),
            ui.scope_id().with("toolbar-background"),
            egui::Sense::click_and_drag(),
        );
        if cfg!(target_os = "macos") {
            if background.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if background.double_clicked() {
                let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            }
        }

        let mut chosen = None;
        let full = ui.max_rect();
        let center =
            egui::Rect::from_center_size(full.center(), egui::vec2(CENTER_WIDTH, full.height()));
        ui.horizontal_centered(|ui| {
            if cfg!(target_os = "macos") && !self.full_screen {
                ui.add_space(MACOS_WINDOW_CONTROLS_WIDTH);
            }
            if icons::toolbar_button(
                ui,
                Icon::Sidebar,
                false,
                true,
                &self.tooltip(Command::ToggleSidebar),
            )
            .clicked()
            {
                chosen = Some(Command::ToggleSidebar);
            }
            ui.add_space(4.0);
            let progress = self.progress();
            let gap = ui.spacing().item_spacing.x;
            let (title_width, progress_width) = title_and_progress(
                center.left() - gap - ui.cursor().left(),
                gap,
                progress.is_some(),
                self.jobs.is_importing(),
            );
            self.roll_title(ui, title_width);
            #[cfg(target_os = "macos")]
            native::let_title_bar_move_window(self.roll_title.is_none());
            if let Some(progress) = progress.filter(|_| progress_width > 0.0) {
                ui.add(egui::ProgressBar::new(progress).desired_width(progress_width));
            }
            if self.jobs.is_importing() && ui.small_button("Stop").clicked() {
                self.jobs.stop_import();
            }
        });

        if self.workbench.is_cropping() {
            ui.put(center, |ui: &mut egui::Ui| self.crop_toolbar(ui));
        } else {
            ui.put(center, |ui: &mut egui::Ui| {
                ui.horizontal_centered(|ui| {
                    chosen = chosen.or(self.add_menu(ui));
                    chosen = chosen.or(self.stitch_menu(ui));
                    ui.add_space(6.0);
                    icons::toolbar_group(ui, |ui| {
                        chosen = chosen.or(self.tool_buttons(ui));
                    });
                    ui.add_space(6.0);
                    self.orientation_buttons(ui);
                })
                .response
            });
        }

        let trailing_width = if cfg!(target_os = "macos") {
            260.0
        } else {
            300.0
        };
        let trailing = egui::Rect::from_min_max(
            egui::pos2(full.right() - trailing_width, full.top()),
            full.right_bottom(),
        );
        ui.put(trailing, |ui: &mut egui::Ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                if !cfg!(target_os = "macos") {
                    chosen = chosen.or(self.main_menu(ui));
                    ui.add_space(6.0);
                }
                let export = prominent("Export");
                if ui
                    .add_enabled(self.can_run(Command::Export), export)
                    .on_hover_text(self.tooltip(Command::Export))
                    .clicked()
                {
                    chosen = Some(Command::Export);
                }
                ui.add_space(6.0);
                icons::toolbar_group(ui, |ui| {
                    if icons::toolbar_button(
                        ui,
                        Icon::Inspector,
                        self.inspector.visible,
                        true,
                        &self.tooltip(Command::ToggleInspector),
                    )
                    .clicked()
                    {
                        chosen = Some(Command::ToggleInspector);
                    }
                    let original = !self.workbench.show_edits();
                    if icons::toolbar_button(
                        ui,
                        Icon::Compare,
                        original,
                        self.can_run(Command::ShowOriginal),
                        "Show Original",
                    )
                    .clicked()
                    {
                        chosen = Some(Command::ShowOriginal);
                    }
                });
                ui.add_space(6.0);
                self.agent_button(ui);
            })
            .response
        });
        if let Some(command) = chosen {
            self.run_command(ctx, command);
        }
    }

    pub(crate) fn tooltip(&self, command: Command) -> String {
        let title = self.menu_title(command);
        match command.shortcut() {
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

    /// The roll name, renamed in place like a document title.
    fn roll_title(&mut self, ui: &mut egui::Ui, width: f32) {
        let subtitle = self.subtitle();
        let full = ui.max_rect();
        let rect = egui::Rect::from_min_size(
            egui::pos2(ui.cursor().left(), full.center().y - 16.0),
            egui::vec2(width, 32.0),
        );
        let builder = egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min));
        ui.scope_builder(builder, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            match self.roll_title.as_mut() {
                Some(draft) => {
                    let response = ui.add(
                        egui::TextEdit::singleline(draft)
                            .desired_width(RENAME_WIDTH)
                            .font(egui::TextStyle::Body),
                    );
                    // Only when it opens: a click elsewhere takes the focus and
                    // ends the editing.
                    if !response.has_focus() && !response.lost_focus() {
                        response.request_focus();
                    }
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
                    if escape || enter || response.lost_focus() {
                        // The title takes the place and the id of the field;
                        // with the focus it would be underlined.
                        response.surrender_focus();
                        if !escape {
                            self.workbench.rename_roll(draft);
                        }
                        self.roll_title = None;
                    }
                }
                None => {
                    if ui
                        .add(name_label(self.workbench.roll_name()))
                        .on_hover_text("Rename Roll")
                        .on_hover_cursor(egui::CursorIcon::Text)
                        .clicked()
                    {
                        self.roll_title = Some(self.workbench.roll_name().to_owned());
                    }
                }
            }
            ui.add(egui::Label::new(egui::RichText::new(subtitle).small().weak()).truncate());
        });
    }

    fn add_menu(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut chosen = None;
        let response = icons::pull_down_button(
            ui,
            Icon::AddPhoto,
            self.can_run(Command::OpenFolder),
            "Add Images or Open Folder",
        );
        egui::Popup::menu(&response).style(style::menu).show(|ui| {
            for command in [Command::AddImages, Command::OpenFolder] {
                if ui
                    .add_enabled(
                        self.can_run(command),
                        egui::Button::new(command.menu_title()),
                    )
                    .clicked()
                {
                    chosen = Some(command);
                }
            }
        });
        chosen
    }

    /// The primary menu of a Linux header bar. macOS has these commands in
    /// the app menu.
    fn main_menu(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut chosen = None;
        let response = icons::toolbar_button(ui, Icon::Menu, false, true, "Main Menu");
        egui::Popup::menu(&response).style(style::menu).show(|ui| {
            let mut item = |ui: &mut egui::Ui, command: Command| {
                let button = egui::Button::new(command.menu_title())
                    .shortcut_text(shortcut_text(ui.ctx(), command));
                if ui.add_enabled(self.can_run(command), button).clicked() {
                    chosen = Some(command);
                    ui.close();
                }
            };
            ui.menu_button("Edit", |ui| {
                item(ui, Command::Undo);
                item(ui, Command::Redo);
            });
            ui.separator();
            item(ui, Command::Settings);
            item(ui, Command::ReportProblem);
            ui.separator();
            item(ui, Command::Quit);
        });
        chosen
    }

    fn stitch_menu(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut chosen = None;
        let response = icons::pull_down_button(
            ui,
            Icon::Stitch,
            !self.workbench.roll().is_empty(),
            "Stitch",
        );
        egui::Popup::menu(&response).style(style::menu).show(|ui| {
            for (index, command) in [
                Command::Stitch,
                Command::StitchAll,
                Command::RoughArrange,
                Command::NewPanorama,
            ]
            .into_iter()
            .enumerate()
            {
                if index == 2 || index == 3 {
                    ui.separator();
                }
                let button = egui::Button::new(command.menu_title())
                    .shortcut_text(shortcut_text(ui.ctx(), command));
                if ui.add_enabled(self.can_run(command), button).clicked() {
                    chosen = Some(command);
                }
            }
        });
        chosen
    }

    /// Move, the three pickers and Crop. One tool is active at a time.
    fn tool_buttons(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let enabled = self.workbench.has_preview();
        if icons::toolbar_button(
            ui,
            Icon::Hand,
            self.picker.is_none(),
            enabled,
            "Move and Zoom",
        )
        .clicked()
        {
            self.picker = None;
        }
        for (icon, picker, tip) in [
            (Icon::Eyedropper, Picker::FilmBase, "Pick Film Base"),
            (
                Icon::EyedropperBlack,
                Picker::Tone(TonePoint::Black),
                "Pick Black Point",
            ),
            (
                Icon::EyedropperWhite,
                Picker::Tone(TonePoint::White),
                "Pick White Point",
            ),
        ] {
            let active = self.picker == Some(picker);
            if icons::toolbar_button(ui, icon, active, enabled, tip).clicked() {
                self.picker = (!active).then_some(picker);
            }
        }
        icons::toolbar_button(ui, Icon::Crop, false, enabled, &self.tooltip(Command::Crop))
            .clicked()
            .then_some(Command::Crop)
    }

    /// Crop is a temporary editing state: the toolbar shows only its
    /// controls, with Cancel and Done. The straighten slider is below the
    /// photo.
    fn crop_toolbar(&mut self, ui: &mut egui::Ui) -> egui::Response {
        ui.horizontal_centered(|ui| {
            self.orientation_buttons(ui);
            ui.add_space(8.0);
            if ui.add(secondary("Select All")).clicked() {
                self.workbench.select_whole_photo();
            }
            ui.add_space(8.0);
            if ui.add(secondary("Cancel")).clicked() {
                self.workbench.cancel_crop();
            }
            if ui.add(prominent("Done")).clicked() {
                self.workbench.finish_crop();
            }
        })
        .response
    }

    /// Rotate and flip the shown photo, also in crop mode. The original does
    /// not show a turn, so they are off then.
    fn orientation_buttons(&mut self, ui: &mut egui::Ui) {
        let shows_turns = self.workbench.show_edits() || self.workbench.is_cropping();
        let enabled = self.workbench.has_preview() && shows_turns;
        icons::toolbar_group(ui, |ui| {
            if let Some(turn) = rotate_buttons(ui, enabled) {
                let edits = self.workbench.current_edits();
                self.workbench
                    .update_current_edits(orientation::turned(edits, turn));
            }
            if let Some(flip) = flip_buttons(ui, enabled) {
                let mut edits = self.workbench.current_edits();
                edits.toggle_flip(flip);
                self.workbench.update_current_edits(edits);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_roll_name_stays_on_one_line_and_is_cut_only_when_it_does_not_fit() {
        let name = "20261202-christmas-market-schloss-charlottenburg-foma-400-medium-format";
        let ctx = egui::Context::default();
        style::apply(&ctx, style::Fonts::default());
        for (width, elided) in [(200.0, true), (2000.0, false)] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_max_width(width);
                let (_, galley, response) = name_label(name).layout_in_ui(ui);
                assert_eq!(galley.rows.len(), 1);
                assert_eq!(galley.elided, elided);
                assert_eq!(galley.text(), name);
                assert!(response.rect.width() <= width);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn the_title_the_progress_bar_and_stop_fit_beside_the_center_tools() {
        let gap = 8.0;
        // What macOS has left of the title: window controls and the sidebar
        // button.
        let before = 134.0;
        // The free space in the smallest and in the default window.
        let [small, large] =
            [960.0, 1440.0].map(|window| (window - CENTER_WIDTH) / 2.0 - gap - before);
        for free in [small, large] {
            for stop in [false, true] {
                let (title, bar) = title_and_progress(free, gap, true, stop);
                let stop_width = if stop { gap + STOP_WIDTH } else { 0.0 };
                assert!(title >= MIN_TITLE_WIDTH);
                assert!(bar == 0.0 || (MIN_PROGRESS_WIDTH..=PROGRESS_WIDTH).contains(&bar));
                let bar_width = if bar > 0.0 { gap + bar } else { 0.0 };
                assert!(title + bar_width + stop_width <= free);
            }
        }
        assert_eq!(title_and_progress(large, gap, false, false), (large, 0.0));
        assert_eq!(title_and_progress(large, gap, true, true).1, PROGRESS_WIDTH);
        assert!(title_and_progress(small, gap, true, false).1 > 0.0);
        assert_eq!(title_and_progress(small, gap, true, true).1, 0.0);
    }
}
