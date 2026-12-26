//! The categories and settings of the Settings window. A change applies at once and
//! is saved to the config file, as in macOS settings windows.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32};
use stitch_application::{
    AppConfig, CommandChange, ConfigStore, MemoryLimit, MemoryLimits, Registration,
};
use stitch_ui_core::{AgentSetup, CommandSetup, CommandState, ConfigSaver};

use crate::icons::{self, Icon};
use crate::style;
use crate::widgets::{plural, setting_group, setting_row, switch};

const LIMIT_CHOICES_MIB: [u64; 7] = [1024, 2048, 3072, 4096, 6144, 8192, 16_384];
const PREVIEW_SIZE_CHOICES: [u32; 5] = [1024, 2048, 3072, 4096, 6144];
const PARALLEL_IMPORT_CHOICES: [usize; 5] = [1, 2, 4, 8, 16];
const PICTURE_SIZE_CHOICES: [u32; 5] = [768, 1024, 1280, 1600, 2048];
const PICTURE_QUALITY_CHOICES: [u8; 4] = [60, 75, 85, 95];
const SHEET_FRAMES_CHOICES: [usize; 4] = [12, 24, 48, 96];
const HISTOGRAM_CHOICES: [usize; 5] = [16, 32, 64, 128, 256];
const WORK_TIME_CHOICES: [Duration; 5] = [
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(45),
    Duration::from_secs(120),
    Duration::from_secs(300),
];
const ANSWER_TIME_CHOICES: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
];

/// The panes of the Settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsPane {
    Memory,
    Stitching,
    Agents,
    Advanced,
}

impl SettingsPane {
    const ALL: [Self; 4] = [Self::Memory, Self::Stitching, Self::Agents, Self::Advanced];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Memory => "Memory",
            Self::Stitching => "Stitching",
            Self::Agents => "Agents",
            Self::Advanced => "Advanced",
        }
    }

    fn icon(self) -> (Icon, Color32) {
        match self {
            Self::Memory => (Icon::Memory, Color32::from_rgb(52, 168, 83)),
            Self::Stitching => (Icon::Stitch, Color32::from_rgb(10, 132, 255)),
            Self::Agents => (Icon::Agent, Color32::from_rgb(175, 82, 222)),
            Self::Advanced => (Icon::Gear, Color32::from_rgb(142, 142, 147)),
        }
    }
}

/// The categories in the sidebar. True when the user chose another one.
pub(crate) fn pane_list(ui: &mut egui::Ui, shown: &mut SettingsPane) -> bool {
    let before = *shown;
    ui.spacing_mut().item_spacing.y = 2.0;
    for pane in SettingsPane::ALL {
        let size = egui::vec2(ui.available_width(), 32.0);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        if response.clicked() {
            *shown = pane;
        }
        let selected = *shown == pane;
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, pane.title())
        });
        let palette = style::palette(ui.visuals());
        let (fill, text) = if selected {
            (style::ACCENT, Color32::WHITE)
        } else if response.hovered() || response.has_focus() {
            (palette.control, palette.text)
        } else {
            (Color32::TRANSPARENT, palette.text)
        };
        let painter = ui.painter();
        painter.rect_filled(rect, 8, fill);
        let center = rect.left_center() + egui::vec2(18.0, 0.0);
        let tile = egui::Rect::from_center_size(center, egui::Vec2::splat(20.0));
        let (icon, color) = pane.icon();
        painter.rect_filled(tile, 5, color);
        icons::paint(painter, tile.shrink(3.0), icon, Color32::WHITE);
        painter.text(
            rect.left_center() + egui::vec2(36.0, 0.0),
            egui::Align2::LEFT_CENTER,
            pane.title(),
            egui::TextStyle::Body.resolve(ui.style()),
            text,
        );
    }
    *shown != before
}

const FILM: &str = "Align on the film";
const ABOUT_FILM: &str =
    "Line up scans by their film grain and correct the lens. Turn it off for digital photos.";
const ALLOW: &str = "Allow agents";
const ABOUT_ALLOW: &str = "Agents on this computer can work on the open roll";
const FOLLOW: &str = "Follow agent";
const ABOUT_FOLLOW: &str = "Show each photo that an agent works on. If off, your photo stays.";

/// The settings that the Settings window edits, and where they are saved.
pub struct Settings {
    pub config: AppConfig,
    /// Memory limit that `Automatic` stands for on this machine, in bytes.
    pub automatic_memory: u64,
    saver: ConfigSaver,
}

impl Settings {
    pub fn new(
        config: AppConfig,
        automatic_memory: u64,
        store: Option<Arc<dyn ConfigStore>>,
    ) -> Self {
        Self {
            config,
            automatic_memory,
            saver: ConfigSaver::new(store),
        }
    }

    pub(crate) fn save(&mut self) {
        self.saver.save(self.config.clone());
    }

    /// Waits for the last save.
    pub(crate) fn finish_saving(&mut self) {
        self.saver.finish();
    }

    pub fn limits(&self) -> MemoryLimits {
        self.config.memory.limits(self.automatic_memory)
    }

    /// Shows the Memory section. Returns true when a value changed.
    pub(crate) fn memory_section(&mut self, ui: &mut egui::Ui) -> bool {
        let automatic_memory = self.automatic_memory;
        let memory = &mut self.config.memory;
        let before = memory.clone();
        setting_group(ui, None, |ui| {
            setting_row(ui, "Memory limit", |ui| {
                egui::ComboBox::from_id_salt("memory-limit")
                    .selected_text(limit_label(memory.limit, automatic_memory))
                    .show_ui(ui, |ui| {
                        let automatic = MemoryLimit::Automatic;
                        ui.selectable_value(
                            &mut memory.limit,
                            automatic,
                            limit_label(automatic, automatic_memory),
                        );
                        for choice in with_current(&LIMIT_CHOICES_MIB, fixed_limit(memory.limit)) {
                            let fixed = MemoryLimit::Fixed(choice);
                            ui.selectable_value(&mut memory.limit, fixed, limit_label(fixed, 0));
                        }
                    });
            });
            choice_row(
                ui,
                "Preview size",
                "Longest side of the previews in memory",
                &mut memory.preview_size,
                &PREVIEW_SIZE_CHOICES,
                |size| format!("{size} px"),
            );
            setting_row(ui, "Imports", |ui| {
                egui::ComboBox::from_id_salt("parallel-imports")
                    .selected_text(imports_label(memory.parallel_imports))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut memory.parallel_imports,
                            None,
                            imports_label(None),
                        );
                        for choice in
                            with_current(&PARALLEL_IMPORT_CHOICES, memory.parallel_imports)
                        {
                            ui.selectable_value(
                                &mut memory.parallel_imports,
                                Some(choice),
                                imports_label(Some(choice)),
                            );
                        }
                    });
            });
        });
        *memory != before
    }

    /// Shows the Stitching section. Returns true when a value changed.
    pub(crate) fn stitching_section(&mut self, ui: &mut egui::Ui) -> bool {
        let stitching = &mut self.config.stitching;
        let before = *stitching;
        setting_group(ui, None, |ui| {
            setting_row(ui, FILM, |ui| {
                switch(ui, &mut stitching.film_alignment, FILM).on_hover_text(ABOUT_FILM);
            });
        });
        ui.weak("Changes apply to the next stitch.");
        *stitching != before
    }

    /// Shows the Agents section. Returns true when a value changed.
    pub(crate) fn agents_section(&mut self, ui: &mut egui::Ui) -> bool {
        let agents = &mut self.config.agents;
        let before = *agents;
        setting_group(ui, Some("All Agents"), |ui| {
            setting_row(ui, ALLOW, |ui| {
                switch(ui, &mut agents.allowed, ALLOW).on_hover_text(ABOUT_ALLOW);
            });
            if !agents.allowed {
                ui.disable();
            }
            setting_row(ui, FOLLOW, |ui| {
                switch(ui, &mut agents.follow, FOLLOW).on_hover_text(ABOUT_FOLLOW);
            });
            choice_row(
                ui,
                "Picture size",
                "Longest side of the pictures that an agent sees",
                &mut agents.picture_size,
                &PICTURE_SIZE_CHOICES,
                |size| format!("{size} px"),
            );
            choice_row(
                ui,
                "JPEG quality",
                "Quality of the pictures that an agent sees",
                &mut agents.picture_quality,
                &PICTURE_QUALITY_CHOICES,
                |quality| quality.to_string(),
            );
            choice_row(
                ui,
                "Contact sheet",
                "Most frames in one contact sheet",
                &mut agents.sheet_frames,
                &SHEET_FRAMES_CHOICES,
                |frames| format!("{frames} frame{}", plural(frames)),
            );
            choice_row(
                ui,
                "Histogram",
                "Steps of the histogram that an agent reads",
                &mut agents.histogram_steps,
                &HISTOGRAM_CHOICES,
                |steps| format!("{steps} steps"),
            );
            choice_row(
                ui,
                "Work time",
                "How long an agent waits for an import, a stitch or an export before it asks again",
                &mut agents.work_time,
                &WORK_TIME_CHOICES,
                seconds_label,
            );
            choice_row(
                ui,
                "Answer time",
                "How long an agent waits for the window to answer",
                &mut agents.answer_time,
                &ANSWER_TIME_CHOICES,
                seconds_label,
            );
        });
        *agents != before
    }
}

/// A section for each agent, with a button if it cannot start the MCP server.
pub(crate) fn setup_sections(ui: &mut egui::Ui, setup: &mut AgentSetup) {
    let busy = setup.is_busy();
    if setup.agents().is_empty() && busy {
        ui.spinner();
    }
    let mut chosen = None;
    for agent in setup.agents() {
        setting_group(ui, Some(agent.name), |ui| {
            setting_row(ui, "MCP server", |ui| {
                let (action, about) = match &agent.registration {
                    Ok(Registration::NotInstalled) => {
                        ui.weak("Not installed");
                        return;
                    }
                    Ok(Registration::UpToDate) => {
                        ui.label("Ready")
                            .on_hover_text("New sessions of this agent can work on the open roll");
                        return;
                    }
                    Ok(Registration::Outdated(old)) => {
                        ("Update", format!("Replaces {}", old.join(" ")))
                    }
                    Ok(Registration::Missing) => {
                        ("Set Up", format!("Adds ducttape to {}", agent.name))
                    }
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, "Failed")
                            .on_hover_text(error);
                        ("Try Again", error.clone())
                    }
                };
                let button = ui.add_enabled(!busy, egui::Button::new(action));
                if button.on_hover_text(about).clicked() {
                    chosen = Some(agent.name);
                }
            })
        });
    }
    if let Some(name) = chosen {
        setup.set_up(name);
    }
}

/// The `ducttape` command, with a button for the change that is offered.
pub(crate) fn command_section(ui: &mut egui::Ui, setup: &mut CommandSetup) {
    let mut accepted = false;
    setting_group(ui, Some("Command Line"), |ui| {
        setting_row(ui, "ducttape command", |ui| {
            if let Some(change) = setup.offer() {
                let (title, about) = match change {
                    CommandChange::Install => ("Install", "Lets you run ducttape in a terminal"),
                    CommandChange::Uninstall => {
                        ("Uninstall", "Removes the command. The app stays.")
                    }
                };
                accepted = ui
                    .add_enabled(!setup.is_busy(), egui::Button::new(title))
                    .on_hover_text(about)
                    .clicked();
            }
            match setup.state() {
                CommandState::Unknown | CommandState::Missing => {}
                CommandState::Installed => {
                    ui.label("Installed");
                    let size = egui::Vec2::splat(16.0);
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    icons::paint(ui.painter(), rect, Icon::Check, style::ACCENT);
                }
                CommandState::Failed(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, "Failed")
                        .on_hover_text(error);
                }
            }
        });
    });
    if accepted {
        setup.accept();
    }
}

/// The Advanced pane.
pub(crate) fn advanced_section(ui: &mut egui::Ui, stitching_details: &mut bool) {
    const DETAILS: &str = "Show stitching details";
    setting_group(ui, None, |ui| {
        setting_row(ui, DETAILS, |ui| {
            switch(ui, stitching_details, DETAILS)
                .on_hover_text("Show diagnostics and tuning in the Stitch inspector");
        });
    });
}

/// The option of the Agents pane in the agent menu of the toolbar.
pub(crate) fn allow_checkbox(ui: &mut egui::Ui, allowed: &mut bool) -> egui::Response {
    ui.checkbox(allowed, ALLOW).on_hover_text(ABOUT_ALLOW)
}

/// A pull-down menu with `choices` and the current value.
fn choice_row<T: Copy + Ord>(
    ui: &mut egui::Ui,
    label: &str,
    about: &str,
    value: &mut T,
    choices: &[T],
    text: impl Fn(T) -> String,
) {
    setting_row(ui, label, |ui| {
        egui::ComboBox::from_id_salt(label)
            .selected_text(text(*value))
            .show_ui(ui, |ui| {
                for choice in with_current(choices, Some(*value)) {
                    ui.selectable_value(value, choice, text(choice));
                }
            })
            .response
            .on_hover_text(about);
    });
}

fn seconds_label(time: Duration) -> String {
    let seconds = time.as_secs();
    format!("{seconds} second{}", plural(seconds as usize))
}

const fn fixed_limit(limit: MemoryLimit) -> Option<u64> {
    match limit {
        MemoryLimit::Automatic => None,
        MemoryLimit::Fixed(mebibytes) => Some(mebibytes),
    }
}

/// The choices in order, with a value from the config file that is not
/// one of them.
fn with_current<T: Copy + Ord>(choices: &[T], current: Option<T>) -> Vec<T> {
    let mut all = choices.to_vec();
    if let Some(current) = current.filter(|value| !choices.contains(value)) {
        all.push(current);
        all.sort_unstable();
    }
    all
}

fn limit_label(limit: MemoryLimit, automatic: u64) -> String {
    match limit {
        MemoryLimit::Automatic => format!("Automatic ({})", gigabytes(automatic >> 20)),
        MemoryLimit::Fixed(mebibytes) => gigabytes(mebibytes),
    }
}

fn gigabytes(mebibytes: u64) -> String {
    if mebibytes.is_multiple_of(1024) {
        format!("{} GB", mebibytes / 1024)
    } else {
        format!("{:.1} GB", mebibytes as f64 / 1024.0)
    }
}

fn imports_label(parallel: Option<usize>) -> String {
    match parallel {
        None => "Automatic".to_owned(),
        Some(1) => "One at a time".to_owned(),
        Some(count) => format!("{count} at a time"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_from_the_file_is_one_of_the_choices() {
        assert_eq!(with_current(&[1, 4, 8], Some(6)), [1, 4, 6, 8]);
        assert_eq!(with_current(&[1, 4, 8], Some(4)), [1, 4, 8]);
        assert_eq!(limit_label(MemoryLimit::Fixed(3000), 0), "2.9 GB");
        assert_eq!(
            limit_label(MemoryLimit::Automatic, 4 << 30),
            "Automatic (4 GB)"
        );
    }
}
