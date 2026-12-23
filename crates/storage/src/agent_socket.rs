//! The socket through which agents on this computer reach the open window.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use crate::config_file::{settings_folder, APP_NAME};

const SOCKET_FILE: &str = "agent.sock";
/// Permissions for the user alone.
const PRIVATE_FOLDER: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;

/// Only the user who runs the window can connect.
#[derive(Clone, Debug)]
pub struct AgentSocket {
    path: PathBuf,
}

/// An open socket. Its file is deleted when this drops.
#[derive(Debug)]
pub struct OpenSocket {
    pub listener: UnixListener,
    path: PathBuf,
}

impl AgentSocket {
    /// The socket of this user: on macOS next to the settings, on Linux in
    /// `$XDG_RUNTIME_DIR/ducttape/`.
    pub fn locate() -> Option<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|path| !path.is_empty());
        Self::locate_in(
            runtime,
            settings_folder(
                std::env::var_os("HOME"),
                std::env::var_os("XDG_CONFIG_HOME"),
            ),
        )
    }

    fn locate_in(runtime: Option<OsString>, settings: Option<PathBuf>) -> Option<Self> {
        let folder = match runtime {
            Some(runtime) if !cfg!(target_os = "macos") => PathBuf::from(runtime).join(APP_NAME),
            _ => settings?,
        };
        Some(Self::at(folder.join(SOCKET_FILE)))
    }

    pub const fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn connect(&self) -> io::Result<UnixStream> {
        UnixStream::connect(&self.path)
    }

    /// Opens the socket. A file left by a window that crashed is replaced; a
    /// window that still answers keeps the socket.
    pub fn open(&self) -> io::Result<OpenSocket> {
        if let Some(folder) = self.path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(PRIVATE_FOLDER)
                .create(folder)?;
        }
        if self.connect().is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another window answers agents",
            ));
        }
        if fs::symlink_metadata(&self.path).is_ok_and(|file| file.file_type().is_socket()) {
            fs::remove_file(&self.path)?;
        }
        let listener = UnixListener::bind(&self.path)?;
        fs::set_permissions(&self.path, Permissions::from_mode(PRIVATE_FILE))?;
        Ok(OpenSocket {
            listener,
            path: self.path.clone(),
        })
    }
}

impl Drop for OpenSocket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixDatagram;

    use super::*;

    #[test]
    fn the_socket_is_private_and_goes_away_with_the_window() {
        let folder = tempfile::tempdir().unwrap();
        let socket = AgentSocket::at(folder.path().join("run/agent.sock"));
        assert!(socket.connect().is_err());
        let open = socket.open().unwrap();
        assert!(socket.connect().is_ok());
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(socket.path()), 0o600);
        assert_eq!(mode(socket.path().parent().unwrap()), 0o700);
        drop(open);
        assert!(!socket.path().exists());
    }

    #[test]
    fn a_second_window_leaves_the_socket_to_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let socket = AgentSocket::at(folder.path().join("agent.sock"));
        let _open = socket.open().unwrap();
        assert_eq!(socket.open().unwrap_err().kind(), io::ErrorKind::AddrInUse);
        assert!(socket.connect().is_ok());
    }

    #[test]
    fn a_stale_socket_is_replaced_but_another_file_is_not() {
        let folder = tempfile::tempdir().unwrap();
        let socket = AgentSocket::at(folder.path().join("agent.sock"));
        // Not a listener: a child process that another test starts inherits it
        // until exec, and it would still answer.
        drop(UnixDatagram::bind(socket.path()).unwrap());
        assert!(socket.path().exists());
        drop(socket.open().unwrap());

        fs::write(socket.path(), "notes").unwrap();
        assert!(socket.open().is_err());
        assert_eq!(fs::read_to_string(socket.path()).unwrap(), "notes");
    }
}
