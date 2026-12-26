//! The categories and settings of the Settings window. A change applies at once and
//! is saved to the config file, as in macOS settings windows.

use std::sync::Arc;

use eframe::egui::{self, Color32};
use stitch_application::{
    AppConfig, CommandChange, ConfigStore, MemoryLimit, MemoryLimits, Registration,
};
use stitch_ui_core::{AgentSetup, CommandSetup, CommandState, ConfigSaver};

use crate::icons::{self, Icon};
use crate::style;
use crate::widgets::{setting_group, setting_row, switch};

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
        physical_memory: Option<u64>,
        store: Option<Arc<dyn ConfigStore>>,
    ) -> Self {
        Self {
            automatic_memory: config.memory.automatic(physical_memory),
            config,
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
        let before = memory.limit;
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
                        for choice in with_current(&memory.limit_choices, fixed_limit(memory.limit))
                        {
                            let fixed = MemoryLimit::Fixed(choice);
                            ui.selectable_value(&mut memory.limit, fixed, limit_label(fixed, 0));
                        }
                    });
            });
        });
        memory.limit != before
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
