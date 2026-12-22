//! Use case: browse folders to choose scans or a place to export to.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use stitch_domain::{
    compare_names, CoreError, CoreResult, FileRepository, FolderItem, Places, SaveFormat,
};

use crate::import::{is_raw_scan, is_supported_scan};

/// Which files can be chosen. Folders can always be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choosable {
    Scans,
    AllFiles,
    FoldersOnly,
}

/// A file or folder as a file panel lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderEntry {
    pub item: FolderItem,
    pub name: String,
    pub choosable: bool,
    pub kind: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Modified,
    Size,
    Kind,
}

/// Application service around the folders of the computer.
#[derive(Clone)]
pub struct FileService {
    files: Arc<dyn FileRepository>,
}

impl FileService {
    pub fn new(files: Arc<dyn FileRepository>) -> Self {
        Self { files }
    }

    /// The entries of `folder`. Names that start with a dot are hidden.
    pub fn entries(
        &self,
        folder: &Path,
        choosable: Choosable,
        show_hidden: bool,
    ) -> CoreResult<Vec<FolderEntry>> {
        let items = self.files.items_in(folder)?;
        Ok(items
            .into_iter()
            .map(|item| FolderEntry {
                choosable: item.is_folder
                    || match choosable {
                        Choosable::Scans => is_supported_scan(&item.path),
                        Choosable::AllFiles => true,
                        Choosable::FoldersOnly => false,
                    },
                kind: kind(&item),
                name: path_name(&item.path),
                item,
            })
            .filter(|entry| show_hidden || !entry.name.starts_with('.'))
            .collect())
    }

    /// Typed text as a path: `~` is the home folder and a relative path
    /// starts at the `current` folder.
    pub fn typed_path(&self, current: &Path, text: &str) -> PathBuf {
        let text = text.trim();
        let in_home = text
            .strip_prefix('~')
            .filter(|rest| rest.is_empty() || rest.starts_with('/'));
        match (in_home, self.files.home()) {
            (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
            _ => current.join(text),
        }
    }

    /// The folder that a typed path opens, and the file in it to highlight
    /// when the path names a file. `None` when there is no such folder.
    pub fn typed_folder(&self, path: PathBuf) -> Option<(PathBuf, Option<PathBuf>)> {
        if self.files.is_folder(&path) {
            return Some((path, None));
        }
        let folder = path.parent()?.to_path_buf();
        self.files
            .is_folder(&folder)
            .then_some((folder, Some(path)))
    }

    /// Creates the folder `name` in `parent` and returns its path.
    pub fn create_folder(&self, parent: &Path, name: &str) -> CoreResult<PathBuf> {
        let name = name.trim();
        if Path::new(name).file_name().is_none() {
            return Err(CoreError::InvalidName(name.to_owned()));
        }
        let folder = parent.join(name);
        self.files.create_folder(&folder)?;
        Ok(folder)
    }

    /// The file in `folder` that an export under the typed `name` writes.
    pub fn file_to_save(
        &self,
        folder: &Path,
        name: &str,
        format: SaveFormat,
    ) -> CoreResult<PathBuf> {
        let name = name.trim();
        match Path::new(name).file_name() {
            Some(file) => Ok(format.path(folder.join(file))),
            None => Err(CoreError::InvalidName(name.to_owned())),
        }
    }

    pub fn places(&self) -> Places {
        self.files.places()
    }

    pub fn home(&self) -> Option<PathBuf> {
        self.files.home()
    }

    pub fn start_folder(&self) -> PathBuf {
        self.files.start_folder()
    }

    /// Seconds to add to UTC for the local time.
    pub fn utc_offset(&self) -> i64 {
        self.files.utc_offset()
    }
}

/// Orders entries by `column`; equal ones follow their names.
pub fn sort_entries(entries: &mut [FolderEntry], column: SortColumn, ascending: bool) {
    entries.sort_by(|a, b| {
        let order = match column {
            SortColumn::Name => compare_names(&a.name, &b.name),
            SortColumn::Modified => a.item.modified.cmp(&b.item.modified),
            SortColumn::Size => {
                (!a.item.is_folder, a.item.size).cmp(&(!b.item.is_folder, b.item.size))
            }
            SortColumn::Kind => a.kind.cmp(&b.kind),
        };
        let order = if ascending { order } else { order.reverse() };
        order.then_with(|| compare_names(&a.name, &b.name))
    });
}

/// The last part of `path`, or all of it for the root folder.
pub fn path_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn kind(item: &FolderItem) -> String {
    if item.is_folder {
        return "Folder".to_owned();
    }
    match item
        .path
        .extension()
        .and_then(|extension| extension.to_str())
    {
        Some(extension) => {
            let upper = extension.to_ascii_uppercase();
            if is_supported_scan(&item.path) || is_raw_scan(&item.path) {
                format!("{upper} image")
            } else {
                format!("{upper} file")
            }
        }
        None => "Document".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The folder `/roll`, and `/home/ada` as home when it is true.
    struct OneFolder(bool);

    impl FileRepository for OneFolder {
        fn items_in(&self, _: &Path) -> CoreResult<Vec<FolderItem>> {
            let file = |path: &str| FolderItem {
                path: path.into(),
                ..FolderItem::default()
            };
            Ok(vec![
                FolderItem {
                    is_folder: true,
                    ..file("/roll/prints")
                },
                file("/roll/a.png"),
                file("/roll/b.NEF"),
                file("/roll/notes.txt"),
                file("/roll/README"),
                file("/roll/.hidden.png"),
            ])
        }
        fn is_folder(&self, path: &Path) -> bool {
            path == Path::new("/roll")
        }
        fn create_folder(&self, folder: &Path) -> CoreResult<()> {
            assert_eq!(folder, Path::new("/roll/new"));
            Ok(())
        }
        fn places(&self) -> Places {
            Places::default()
        }
        fn home(&self) -> Option<PathBuf> {
            self.0.then(|| "/home/ada".into())
        }
        fn start_folder(&self) -> PathBuf {
            "/".into()
        }
        fn utc_offset(&self) -> i64 {
            0
        }
    }

    fn service(has_home: bool) -> FileService {
        FileService::new(Arc::new(OneFolder(has_home)))
    }

    fn choosable(choosable: Choosable, show_hidden: bool) -> Vec<String> {
        service(true)
            .entries(Path::new("/roll"), choosable, show_hidden)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.choosable)
            .map(|entry| entry.name)
            .collect()
    }

    #[test]
    fn a_panel_offers_only_what_it_can_use() {
        assert_eq!(choosable(Choosable::Scans, false), ["prints", "a.png"]);
        assert_eq!(
            choosable(Choosable::Scans, true),
            ["prints", "a.png", ".hidden.png"]
        );
        assert_eq!(choosable(Choosable::FoldersOnly, true), ["prints"]);
        assert_eq!(choosable(Choosable::AllFiles, false).len(), 5);
    }

    #[test]
    fn entries_name_their_kind() {
        let entries = service(true)
            .entries(Path::new("/roll"), Choosable::AllFiles, false)
            .unwrap();
        let kinds: Vec<&str> = entries.iter().map(|entry| entry.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["Folder", "PNG image", "NEF image", "TXT file", "Document"]
        );
        assert_eq!(path_name(Path::new("/")), "/");
    }

    #[test]
    fn a_typed_file_opens_its_folder() {
        let typed = |path: &str| service(true).typed_folder(path.into());
        assert_eq!(typed("/roll"), Some(("/roll".into(), None)));
        assert_eq!(
            typed("/roll/a.png"),
            Some(("/roll".into(), Some("/roll/a.png".into())))
        );
        assert_eq!(typed("/none/a.png"), None);
        assert_eq!(typed("/"), None);
    }

    #[test]
    fn typed_paths_expand_home_and_relative_paths() {
        let current = Path::new("/scans/roll-12");
        for (text, path) in [
            ("/media/film", "/media/film"),
            (" frames ", "/scans/roll-12/frames"),
            ("~", "/home/ada"),
            ("~/Pictures", "/home/ada/Pictures"),
            ("~roll", "/scans/roll-12/~roll"),
        ] {
            assert_eq!(
                service(true).typed_path(current, text),
                Path::new(path),
                "{text}"
            );
        }
        assert_eq!(
            service(false).typed_path(current, "~"),
            Path::new("/scans/roll-12/~")
        );
    }

    #[test]
    fn typed_names_must_name_something() {
        let files = service(true);
        let roll = Path::new("/roll");
        assert_eq!(
            files.create_folder(roll, " new ").unwrap(),
            roll.join("new")
        );
        let save = |name| files.file_to_save(roll, name, SaveFormat::Tiff);
        assert_eq!(save(" lake ").unwrap(), roll.join("lake.tiff"));
        assert_eq!(save("../lake.tif").unwrap(), roll.join("lake.tif"));
        for name in ["", "  ", ".."] {
            assert!(matches!(
                files.create_folder(roll, name),
                Err(CoreError::InvalidName(_))
            ));
            assert!(matches!(save(name), Err(CoreError::InvalidName(_))));
        }
    }
}
