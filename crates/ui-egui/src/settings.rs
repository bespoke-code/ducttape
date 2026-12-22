//! The Memory and Agents sections of the Settings window. A change applies at once and
//! is saved to the config file, as in macOS settings windows.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use stitch_application::{AppConfig, ConfigStore, MemoryLimit, MemoryLimits, Registration};
use stitch_ui_core::{AgentSetup, ConfigSaver};

use crate::widgets::{form_row, plural};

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
    General,
    Agents,
}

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
        ui.strong("Memory");
        form_row(ui, "Memory limit", |ui| {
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
        form_row(ui, "Imports", |ui| {
            egui::ComboBox::from_id_salt("parallel-imports")
                .selected_text(imports_label(memory.parallel_imports))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut memory.parallel_imports, None, imports_label(None));
                    for choice in with_current(&PARALLEL_IMPORT_CHOICES, memory.parallel_imports) {
                        ui.selectable_value(
                            &mut memory.parallel_imports,
                            Some(choice),
                            imports_label(Some(choice)),
                        );
                    }
                });
        });
        *memory != before
    }

    /// Shows the Agents section. Returns true when a value changed.
    pub(crate) fn agents_section(&mut self, ui: &mut egui::Ui) -> bool {
        let agents = &mut self.config.agents;
        let before = *agents;
        ui.strong("All Agents");
        allow_checkbox(ui, &mut agents.allowed);
        ui.add_enabled_ui(agents.allowed, |ui| {
            follow_checkbox(ui, &mut agents.follow);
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
        ui.strong(agent.name);
        form_row(ui, "MCP server", |ui| {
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
                Ok(Registration::Missing) => ("Set Up", format!("Adds ducttape to {}", agent.name)),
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
        });
        ui.add_space(8.0);
    }
    if let Some(name) = chosen {
        setup.set_up(name);
    }
}

/// The same option in Settings and in the agent menu of the toolbar.
pub(crate) fn allow_checkbox(ui: &mut egui::Ui, allowed: &mut bool) -> egui::Response {
    ui.checkbox(allowed, "Allow agents")
        .on_hover_text("Agents on this computer can work on the open roll")
}

fn follow_checkbox(ui: &mut egui::Ui, follow: &mut bool) -> egui::Response {
    ui.checkbox(follow, "Follow agent")
        .on_hover_text("Show each photo that an agent works on. If off, your photo stays.")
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
    form_row(ui, label, |ui| {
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
