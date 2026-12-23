//! The `ducttape` command for terminals.

/// Puts the command where terminals find it.
pub trait CommandInstaller: Send + Sync {
    /// True when the command starts this program.
    fn is_installed(&self) -> bool;

    /// Can wait for the user, who can also cancel. Then nothing changes, and
    /// that is not an error.
    fn install(&self) -> Result<(), String>;
}
