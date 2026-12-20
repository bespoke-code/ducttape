//! The config file in the folder that the platform gives to app settings.

use std::fs;
use std::path::{Path, PathBuf};

use stitch_application::{AppConfig, ConfigStore};
use stitch_domain::{CoreError, CoreResult};

/// Bundle identifier of the macOS app, also the settings folder name there.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const BUNDLE_ID: &str = "com.bespoke-code.scan-to-img";
#[cfg_attr(target_os = "macos", allow(dead_code))]
const APP_NAME: &str = "scan-to-img";

pub struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    /// The config file of this user: on macOS in
    /// `~/Library/Application Support/<bundle id>/`, elsewhere in
    /// `$XDG_CONFIG_HOME/scan-to-img/` or `~/.config/scan-to-img/`.
    pub fn locate() -> Option<Self> {
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from);
        let folder = if cfg!(target_os = "macos") {
            home?.join("Library/Application Support").join(BUNDLE_ID)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .or_else(|| home.map(|home| home.join(".config")))?
                .join(APP_NAME)
        };
        Some(Self::at(folder.join("config")))
    }

    pub const fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The defaults, then the file, then the environment variables. Values
    /// that cannot be used are logged and skipped.
    pub fn load(&self) -> AppConfig {
        let mut config = AppConfig::default();
        match fs::read_to_string(&self.path) {
            Ok(text) => {
                for problem in config.read_file(&text) {
                    log::warn!("{}: {problem}", self.path.display());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::warn!("cannot read {}: {error}", self.path.display()),
        }
        for problem in config.read_environment(std::env::vars()) {
            log::warn!("{problem}");
        }
        config
    }
}

impl ConfigStore for ConfigFile {
    /// Writes a temporary file first, so that a failed write keeps the old file.
    fn save(&self, config: &AppConfig) -> CoreResult<()> {
        let io_error = |error: std::io::Error| CoreError::Io {
            path: self.path.display().to_string(),
            message: error.to_string(),
        };
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder).map_err(io_error)?;
        }
        let temporary = self.path.with_extension("new");
        fs::write(&temporary, config.to_file()).map_err(io_error)?;
        fs::rename(&temporary, &self.path).map_err(io_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stitch_application::MemoryLimit;

    #[test]
    fn saved_settings_load_again() {
        let folder =
            std::env::temp_dir().join(format!("scan-to-img-config-{}", std::process::id()));
        let file = ConfigFile::at(folder.join("nested/config"));
        let mut config = AppConfig::default();
        config.memory.limit = MemoryLimit::Fixed(1024);

        file.save(&config).unwrap();
        assert_eq!(file.load().memory.limit, MemoryLimit::Fixed(1024));
        fs::remove_dir_all(folder).unwrap();
    }
}
