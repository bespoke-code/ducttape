//! The Open and Save panels of the system: AppKit on macOS, and the desktop
//! portal on Linux, which shows the file dialog of the desktop.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use stitch_application::SCAN_EXTENSIONS;
use stitch_domain::SaveFormat;
use stitch_ui_core::Wake;

/// What a panel is opened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FilePanelMode {
    AddImages,
    OpenFolder,
    SaveImage,
    SaveFolder,
}

/// What the user chose in a panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileChoice {
    AddImages(Vec<PathBuf>),
    OpenFolder(PathBuf),
    SaveImage(PathBuf),
    SaveFolder(PathBuf),
}

/// The panel that is open, if there is one.
pub(crate) struct FilePanel {
    wake: Wake,
    answer: Option<Receiver<Option<FileChoice>>>,
}

impl FilePanel {
    pub(crate) fn new(wake: Wake) -> Self {
        Self { wake, answer: None }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.answer.is_some()
    }

    /// Opens the panel over the window. macOS wants it on this thread and
    /// waits for the user; elsewhere the window goes on.
    pub(crate) fn open(
        &mut self,
        mode: FilePanelMode,
        folder: Option<PathBuf>,
        file_name: &str,
        window: &eframe::Frame,
    ) {
        let (sender, answer) = mpsc::channel();
        self.answer = Some(answer);
        let panel = panel(mode, folder, file_name).set_parent(window);
        let wake = self.wake.clone();
        let ask = move || {
            let _ = sender.send(choose(mode, panel));
            wake();
        };
        if cfg!(target_os = "macos") {
            ask();
        } else {
            std::thread::spawn(ask);
        }
    }

    /// The choice, once the user made one.
    pub(crate) fn poll(&mut self) -> Option<FileChoice> {
        match self.answer.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => None,
            answer => {
                self.answer = None;
                answer.ok().flatten()
            }
        }
    }
}

fn panel(mode: FilePanelMode, folder: Option<PathBuf>, file_name: &str) -> rfd::FileDialog {
    let mut panel = rfd::FileDialog::new().set_title(match mode {
        FilePanelMode::AddImages => "Add Images",
        FilePanelMode::OpenFolder => "Open Folder",
        FilePanelMode::SaveImage => "Export Image",
        FilePanelMode::SaveFolder => "Export All Images",
    });
    if let Some(folder) = folder {
        panel = panel.set_directory(folder);
    }
    match mode {
        FilePanelMode::AddImages => panel.add_filter("Images", SCAN_EXTENSIONS),
        FilePanelMode::OpenFolder => panel,
        FilePanelMode::SaveFolder => panel.set_can_create_directories(true),
        FilePanelMode::SaveImage => {
            // The first filter is the one the Format menu starts on.
            let preferred = SaveFormat::from_path(Path::new(file_name)).unwrap_or(SaveFormat::Png);
            let others = SaveFormat::ALL.into_iter().filter(|f| *f != preferred);
            for format in std::iter::once(preferred).chain(others) {
                panel = panel.add_filter(format.label(), format.extensions());
            }
            panel
                .set_file_name(file_name)
                .set_can_create_directories(true)
                .set_format_label("Format:")
        }
    }
}

/// Shows the panel and waits for the user.
fn choose(mode: FilePanelMode, panel: rfd::FileDialog) -> Option<FileChoice> {
    match mode {
        FilePanelMode::AddImages => panel.pick_files().map(FileChoice::AddImages),
        FilePanelMode::OpenFolder => panel.pick_folder().map(FileChoice::OpenFolder),
        FilePanelMode::SaveFolder => panel.pick_folder().map(FileChoice::SaveFolder),
        FilePanelMode::SaveImage => panel.save_file().map(FileChoice::SaveImage),
    }
}
