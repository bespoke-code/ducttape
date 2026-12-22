//! The config file in the folder that the platform gives to app settings.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use stitch_application::{AppConfig, ConfigStore};
use stitch_domain::{CoreError, CoreResult};

/// Bundle identifier of the macOS app, also the settings folder name there.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const BUNDLE_ID: &str = "com.bespoke-code.ducttape";
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) const APP_NAME: &str = "ducttape";

/// The folder that the platform gives to the settings of this app.
pub(crate) fn settings_folder(
    home: Option<OsString>,
    config_home: Option<OsString>,
) -> Option<PathBuf> {
    let set = |path: Option<OsString>| path.filter(|path| !path.is_empty()).map(PathBuf::from);
    let home = set(home);
    Some(if cfg!(target_os = "macos") {
        home?.join("Library/Application Support").join(BUNDLE_ID)
    } else {
        set(config_home)
            .or_else(|| home.map(|home| home.join(".config")))?
            .join(APP_NAME)
    })
}

pub struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    /// The config file of this user: on macOS in
    /// `~/Library/Application Support/<bundle id>/`, elsewhere in
    /// `$XDG_CONFIG_HOME/ducttape/` or `~/.config/ducttape/`.
    pub fn locate() -> Option<Self> {
        Self::locate_in(
            std::env::var_os("HOME"),
            std::env::var_os("XDG_CONFIG_HOME"),
        )
    }

    fn locate_in(home: Option<OsString>, config_home: Option<OsString>) -> Option<Self> {
        Some(Self::at(settings_folder(home, config_home)?.join("config")))
    }

    pub const fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The defaults, then the file, then the environment variables, with a
    /// warning for each value that cannot be used and is skipped. A missing
    /// file is no problem: the defaults apply.
    pub fn load(
        &self,
        environment: impl IntoIterator<Item = (String, String)>,
    ) -> (AppConfig, Vec<String>) {
        let mut config = AppConfig::default();
        let mut warnings = Vec::new();
        match fs::read_to_string(&self.path) {
            Ok(text) => warnings.extend(
                config
                    .read_file(&text)
                    .into_iter()
                    .map(|problem| format!("{}: {problem}", self.path.display())),
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => warnings.push(format!("cannot read {}: {error}", self.path.display())),
        }
        warnings.extend(
            config
                .read_environment(environment)
                .into_iter()
                .map(|problem| problem.to_string()),
        );
        (config, warnings)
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

    fn located(home: &str, config_home: &str) -> Option<PathBuf> {
        ConfigFile::locate_in(Some(home.into()), Some(config_home.into()))
            .map(|file| file.path().to_path_buf())
    }

    #[test]
    fn the_file_sits_in_the_settings_folder_of_the_platform() {
        if cfg!(target_os = "macos") {
            let expected =
                "/Users/ana/Library/Application Support/com.bespoke-code.ducttape/config";
            assert_eq!(located("/Users/ana", "/elsewhere"), Some(expected.into()));
        } else {
            let expected = "/home/ana/.config/ducttape/config";
            assert_eq!(located("/home/ana", ""), Some(expected.into()));
            let configured = "/settings/ducttape/config";
            assert_eq!(located("", "/settings"), Some(configured.into()));
        }
        assert_eq!(located("", ""), None);
    }

    #[test]
    fn saved_settings_load_again() {
        let folder = tempfile::tempdir().unwrap();
        let file = ConfigFile::at(folder.path().join("nested/config"));
        let mut config = AppConfig::default();
        config.memory.limit = MemoryLimit::Fixed(1024);

        file.save(&config).unwrap();
        let (loaded, warnings) = file.load([]);
        assert_eq!(loaded.memory.limit, MemoryLimit::Fixed(1024));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(folder.path().join("nested").read_dir().unwrap().count(), 1);
    }

    #[test]
    fn a_missing_file_gives_the_defaults_and_an_unreadable_one_a_warning() {
        let folder = tempfile::tempdir().unwrap();
        let (config, warnings) = ConfigFile::at(folder.path().join("config")).load([]);
        assert_eq!(config, AppConfig::default());
        assert!(warnings.is_empty(), "{warnings:?}");

        let (config, warnings) = ConfigFile::at(folder.path().to_path_buf()).load([]);
        assert_eq!(config, AppConfig::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn a_folder_in_the_way_fails_the_save() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("taken"), b"").unwrap();
        let file = ConfigFile::at(folder.path().join("taken/config"));
        assert!(matches!(
            file.save(&AppConfig::default()),
            Err(CoreError::Io { .. })
        ));
    }
}
