//! The folders and files of this computer.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use stitch_domain::{CoreError, CoreResult, FileRepository, FolderItem, Places};

#[derive(Default)]
pub struct LocalFileRepository {
    home: Option<PathBuf>,
    /// Folders that hold the mounted drives, cards and network volumes.
    mounts: Vec<PathBuf>,
    utc_offset: OnceLock<i64>,
}

impl LocalFileRepository {
    pub fn of_this_user() -> Self {
        let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let user = set("USER").unwrap_or_default();
        Self {
            home: set("HOME").map(PathBuf::from),
            mounts: vec![
                Path::new("/media").join(&user),
                Path::new("/run/media").join(&user),
                PathBuf::from("/mnt"),
                PathBuf::from("/Volumes"),
            ],
            utc_offset: OnceLock::new(),
        }
    }
}

impl FileRepository for LocalFileRepository {
    fn items_in(&self, folder: &Path) -> CoreResult<Vec<FolderItem>> {
        let entries = fs::read_dir(folder).map_err(|error| io_error(folder, &error))?;
        Ok(entries
            .flatten()
            .map(|entry| {
                let path = entry.path();
                // Follows links, so a linked folder opens like a folder.
                let metadata = fs::metadata(&path).ok();
                FolderItem {
                    is_folder: metadata.as_ref().is_some_and(fs::Metadata::is_dir),
                    modified: metadata.as_ref().and_then(|data| data.modified().ok()),
                    size: metadata.as_ref().map_or(0, fs::Metadata::len),
                    path,
                }
            })
            .collect())
    }

    fn is_folder(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn create_folder(&self, folder: &Path) -> CoreResult<()> {
        fs::create_dir(folder).map_err(|error| io_error(folder, &error))
    }

    fn places(&self) -> Places {
        let mut favorites = Vec::new();
        if let Some(home) = &self.home {
            favorites.push(home.clone());
            favorites.extend(
                ["Desktop", "Documents", "Downloads", "Pictures"]
                    .map(|name| home.join(name))
                    .into_iter()
                    .filter(|folder| folder.is_dir()),
            );
        }
        let mut locations = vec![PathBuf::from("/")];
        for folder in &self.mounts {
            let Ok(entries) = fs::read_dir(folder) else {
                continue;
            };
            let volumes = entries.flatten().map(|entry| entry.path());
            locations.extend(volumes.filter(|volume| volume.is_dir()));
        }
        Places {
            favorites,
            locations,
        }
    }

    fn home(&self) -> Option<PathBuf> {
        self.home.clone()
    }

    fn start_folder(&self) -> PathBuf {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    }

    /// Asks `date` once: the standard library has no time zones.
    fn utc_offset(&self) -> i64 {
        *self.utc_offset.get_or_init(|| {
            Command::new("date")
                .arg("+%z")
                .output()
                .ok()
                .and_then(|output| parse_utc_offset(String::from_utf8_lossy(&output.stdout).trim()))
                .unwrap_or(0)
        })
    }
}

fn io_error(path: &Path, error: &std::io::Error) -> CoreError {
    CoreError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    }
}

/// Seconds in an offset such as `+0130`.
fn parse_utc_offset(text: &str) -> Option<i64> {
    let (sign, digits) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    if digits.len() != 4 {
        return None;
    }
    let hours: i64 = digits.get(..2)?.parse().ok()?;
    let minutes: i64 = digits.get(2..)?.parse().ok()?;
    Some(sign * (hours * 3600 + minutes * 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_lists_its_files_and_folders() {
        let root = tempfile::tempdir().unwrap();
        let files = LocalFileRepository::default();
        let prints = root.path().join("prints");
        files.create_folder(&prints).unwrap();
        fs::write(root.path().join("scan.png"), "12345").unwrap();

        let mut items = files.items_in(root.path()).unwrap();
        items.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(items.len(), 2);
        assert!(items[0].is_folder && files.is_folder(&prints));
        assert_eq!(items[0].path, prints);
        assert!(!items[1].is_folder);
        assert_eq!(items[1].size, 5);
        assert!(items[1].modified.is_some());

        assert!(matches!(
            files.create_folder(&prints),
            Err(CoreError::Io { .. })
        ));
        assert!(matches!(
            files.items_in(&root.path().join("none")),
            Err(CoreError::Io { .. })
        ));
    }

    #[test]
    fn places_are_the_folders_that_exist() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("ada");
        let mounts = root.path().join("media");
        fs::create_dir_all(home.join("Pictures")).unwrap();
        fs::create_dir_all(mounts.join("SD card")).unwrap();
        fs::write(mounts.join("file"), "").unwrap();
        let files = LocalFileRepository {
            home: Some(home.clone()),
            mounts: vec![mounts.clone(), root.path().join("none")],
            ..LocalFileRepository::default()
        };
        assert_eq!(
            files.places(),
            Places {
                favorites: vec![home.clone(), home.join("Pictures")],
                locations: vec![PathBuf::from("/"), mounts.join("SD card")],
            }
        );
        assert_eq!(files.home(), Some(home));
        assert!(LocalFileRepository::default().places().favorites.is_empty());
    }

    #[test]
    fn utc_offsets_have_a_sign_and_four_digits() {
        assert_eq!(parse_utc_offset("+0130"), Some(5400));
        assert_eq!(parse_utc_offset("-0800"), Some(-28_800));
        for text in ["UTC", "", "+1", "+01:3"] {
            assert_eq!(parse_utc_offset(text), None, "{text}");
        }
    }
}
