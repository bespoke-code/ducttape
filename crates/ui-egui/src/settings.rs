//! The Memory section of the Settings window. A change applies at once and
//! is saved to the config file, as in macOS settings windows.

use std::sync::Arc;

use eframe::egui;
use stitch_application::{AppConfig, ConfigStore, MemoryLimit, MemoryLimits};
use stitch_ui_core::ConfigSaver;

use crate::widgets::form_row;

const LIMIT_CHOICES_MIB: [u64; 7] = [1024, 2048, 3072, 4096, 6144, 8192, 16_384];
const PREVIEW_SIZE_CHOICES: [u32; 5] = [1024, 2048, 3072, 4096, 6144];
const PARALLEL_IMPORT_CHOICES: [usize; 5] = [1, 2, 4, 8, 16];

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
        form_row(ui, "Preview size", |ui| {
            egui::ComboBox::from_id_salt("preview-size")
                .selected_text(format!("{} px", memory.preview_size))
                .show_ui(ui, |ui| {
                    for choice in with_current(&PREVIEW_SIZE_CHOICES, Some(memory.preview_size)) {
                        ui.selectable_value(
                            &mut memory.preview_size,
                            choice,
                            format!("{choice} px"),
                        );
                    }
                });
        });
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
