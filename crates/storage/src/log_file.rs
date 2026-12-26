//! The log file in the folder that the platform gives to logs.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::config_file::APP_NAME;

/// Writes the log to a file, and to the terminal if there is one.
pub struct LogFile {
    file: File,
}

impl LogFile {
    /// Starts a new log file of this user: on macOS in
    /// `~/Library/Logs/ducttape/`, elsewhere in `$XDG_STATE_HOME/ducttape/`
    /// or `~/.local/state/ducttape/`. The last one stays as the old one, so
    /// it survives when the user opens the app again after a crash.
    pub fn create() -> io::Result<Self> {
        let folder = log_folder(std::env::var_os("HOME"), std::env::var_os("XDG_STATE_HOME"));
        Self::create_in(&folder.ok_or(io::ErrorKind::NotFound)?)
    }

    fn create_in(folder: &Path) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let path = folder.join("ducttape.log");
        // There is none at the first start.
        let _ = fs::rename(&path, folder.join("ducttape.old.log"));
        Ok(Self {
            file: File::create(path)?,
        })
    }
}

impl Write for LogFile {
    /// The terminal can be gone, and the disk can be full: each of them gets
    /// what it can take.
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(text);
        self.file.write_all(text)?;
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn log_folder(home: Option<OsString>, state_home: Option<OsString>) -> Option<PathBuf> {
    let set = |path: Option<OsString>| path.filter(|path| !path.is_empty()).map(PathBuf::from);
    let home = set(home);
    let logs = if cfg!(target_os = "macos") {
        home?.join("Library/Logs")
    } else {
        set(state_home).or_else(|| home.map(|home| home.join(".local/state")))?
    };
    Some(logs.join(APP_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn located(home: &str, state_home: &str) -> Option<PathBuf> {
        log_folder(Some(home.into()), Some(state_home.into()))
    }

    #[test]
    fn the_file_sits_in_the_log_folder_of_the_platform() {
        if cfg!(target_os = "macos") {
            let expected = "/Users/ana/Library/Logs/ducttape";
            assert_eq!(located("/Users/ana", "/elsewhere"), Some(expected.into()));
        } else {
            let expected = "/home/ana/.local/state/ducttape";
            assert_eq!(located("/home/ana", ""), Some(expected.into()));
            assert_eq!(located("", "/state"), Some("/state/ducttape".into()));
        }
        assert_eq!(located("", ""), None);
    }

    #[test]
    fn a_new_log_keeps_the_last_one() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("nested");
        for text in ["first", "second", "third"] {
            LogFile::create_in(&folder)
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        let read = |name| fs::read_to_string(folder.join(name)).unwrap();
        assert_eq!(read("ducttape.log"), "third");
        assert_eq!(read("ducttape.old.log"), "second");
        assert_eq!(folder.read_dir().unwrap().count(), 2);
    }
}
