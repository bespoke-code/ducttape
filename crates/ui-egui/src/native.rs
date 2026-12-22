//! macOS system Open and Save panels.

use std::path::{Path, PathBuf};

use stitch_application::SCAN_EXTENSIONS;
use stitch_domain::SaveFormat;
use stitch_ui_core::{FileChoice, FilePanelMode};

use crate::dialog::title;

/// Runs the system panel for `mode` and returns the user's choice. The panel
/// is application-modal, so the frame resumes after it closes.
pub(crate) fn run(
    mode: FilePanelMode,
    start: Option<PathBuf>,
    filename: String,
) -> Option<FileChoice> {
    let mut panel = rfd::FileDialog::new().set_title(title(mode));
    if let Some(start) = start {
        panel = panel.set_directory(start);
    }
    match mode {
        FilePanelMode::AddImages => panel
            .add_filter("Images", SCAN_EXTENSIONS)
            .pick_files()
            .map(FileChoice::AddImages),
        FilePanelMode::OpenFolder => panel.pick_folder().map(FileChoice::OpenFolder),
        FilePanelMode::SaveFolder => panel
            .set_can_create_directories(true)
            .pick_folder()
            .map(FileChoice::SaveFolder),
        FilePanelMode::SaveImage => {
            // The first filter is the one the Format menu starts on.
            let preferred = SaveFormat::from_path(Path::new(&filename)).unwrap_or(SaveFormat::Png);
            let formats = std::iter::once(preferred).chain(
                SaveFormat::ALL
                    .into_iter()
                    .filter(|format| *format != preferred),
            );
            for format in formats {
                panel = panel.add_filter(format.label(), format.extensions());
            }
            panel
                .set_file_name(filename)
                .set_can_create_directories(true)
                .set_format_label("Format:")
                .save_file()
                .map(FileChoice::SaveImage)
        }
    }
}

/// Gives the window an empty unified toolbar, so the title bar is as tall as
/// the egui toolbar drawn under it and the window controls sit centered.
pub(crate) fn unify_title_bar() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSToolbar, NSWindowTitleVisibility, NSWindowToolbarStyle};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let windows = NSApplication::sharedApplication(mtm).windows();
    let Some(window) = windows.firstObject() else {
        return;
    };
    let toolbar = NSToolbar::new(mtm);
    window.setToolbar(Some(&toolbar));
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
}

/// Shows or hides the empty title bar toolbar.
pub(crate) fn show_title_bar_toolbar(visible: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let windows = NSApplication::sharedApplication(mtm).windows();
    if let Some(toolbar) = windows.firstObject().and_then(|window| window.toolbar()) {
        toolbar.setVisible(visible);
    }
}
