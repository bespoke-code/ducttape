//! The Open and Save panels of the system: AppKit on macOS, and the desktop
//! portal on Linux, which shows the file dialog of the desktop.

use std::path::{Path, PathBuf};

use stitch_application::SCAN_EXTENSIONS;
use stitch_domain::SaveFormat;
use stitch_ui_core::{Background, News, Wake};

const MACOS: bool = cfg!(target_os = "macos");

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
    /// The panel crashed.
    Failed,
}

/// The panel that is open, if there is one.
pub(crate) struct FilePanel {
    wake: Wake,
    answer: Option<Background<Option<FileChoice>>>,
    /// A photo to save that waits for other work to end.
    waiting: Option<FileChoice>,
}

impl FilePanel {
    pub(crate) fn new(wake: Wake) -> Self {
        Self {
            wake,
            answer: None,
            waiting: None,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.answer.is_some() || self.waiting.is_some()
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
        let mut panel = panel(mode, folder, file_name);
        if !MACOS {
            panel = panel.set_parent(window);
        }
        if MACOS {
            self.waiting = choose(mode, panel);
            (self.wake)();
        } else {
            let ask = move |_: &(dyn Fn(()) + Send + Sync)| choose(mode, panel);
            self.answer = Some(Background::start("the file dialog", &self.wake, ask));
        }
    }

    /// The choice, once the user made one. A photo to save and a crash, whose
    /// message the end of other work would replace, come only when no work
    /// runs: then it `can_export`. Until then the panel counts as open.
    pub(crate) fn poll(&mut self, can_export: bool) -> Option<FileChoice> {
        match Background::poll(&mut self.answer) {
            Some(News::Done(choice)) => self.waiting = choice,
            Some(News::Crashed) => self.waiting = Some(FileChoice::Failed),
            Some(News::Progress(())) | None => {}
        }
        self.waiting.take_if(|choice| {
            can_export || !matches!(choice, FileChoice::SaveImage(_) | FileChoice::Failed)
        })
    }
}

/// The extensions as they are and in capitals: patterns on Linux tell them
/// apart, and many cameras write `.JPG`.
fn in_any_case<'a>(extensions: impl IntoIterator<Item = &'a &'a str>) -> Vec<String> {
    extensions
        .into_iter()
        .flat_map(|extension| [(*extension).to_owned(), extension.to_uppercase()])
        .collect()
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
        FilePanelMode::AddImages => panel.add_filter("Images", &in_any_case(SCAN_EXTENSIONS)),
        FilePanelMode::OpenFolder => panel,
        FilePanelMode::SaveFolder => panel.set_can_create_directories(true),
        // The portal does not tell which filter the user chose, so there the
        // typed extension is the format.
        FilePanelMode::SaveImage if !MACOS => {
            let extensions = SaveFormat::ALL
                .iter()
                .flat_map(|format| format.extensions());
            panel
                .add_filter("Images", &in_any_case(extensions))
                .set_file_name(file_name)
        }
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

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Arc};

    use super::*;

    #[test]
    fn a_panel_is_open_until_its_answer_is_taken() {
        let mut panel = FilePanel::new(Arc::new(|| {}));
        let wake: Wake = Arc::new(|| {});
        // `None` is a dialog that crashes.
        let answer = |panel: &mut FilePanel, answer: Option<Option<FileChoice>>, can_export| {
            let (user, dialog) = mpsc::channel::<()>();
            panel.answer = Some(Background::start("a test", &wake, move |_| {
                let _ = dialog.recv();
                answer.expect("a crash in a test")
            }));
            assert_eq!(panel.poll(can_export), None);
            assert!(panel.is_open());
            drop(user);
            while panel.answer.is_some() && panel.waiting.is_none() {
                if let Some(choice) = panel.poll(can_export) {
                    return (Some(choice), panel.is_open());
                }
                std::thread::yield_now();
            }
            (None, panel.is_open())
        };
        let folder = FileChoice::OpenFolder("/roll".into());
        let photo = FileChoice::SaveImage("/scan.jpg".into());
        assert_eq!(
            answer(&mut panel, Some(Some(folder.clone())), false),
            (Some(folder), false)
        );
        assert_eq!(
            answer(&mut panel, Some(None), true),
            (None, false),
            "canceled"
        );
        assert_eq!(
            answer(&mut panel, None, true),
            (Some(FileChoice::Failed), false)
        );
        for (crashes, late) in [(false, photo), (true, FileChoice::Failed)] {
            let given = (!crashes).then(|| Some(late.clone()));
            assert_eq!(
                answer(&mut panel, given, false),
                (None, true),
                "other work runs"
            );
            assert_eq!(panel.poll(true), Some(late));
            assert!(!panel.is_open());
        }
    }

    #[test]
    fn capital_extensions_show_too() {
        let extensions = in_any_case(SCAN_EXTENSIONS);
        assert!(extensions.contains(&"jpg".to_owned()));
        assert!(extensions.contains(&"JPG".to_owned()));
    }
}
