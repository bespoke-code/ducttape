//! Settings that the user can change.
//!
//! The values come in layers: the defaults, then the config file, then the
//! `DUCTTAPE_*` environment variables. Each later layer replaces the values
//! it names. The file has one `key = value` pair on each line; `#` starts a
//! comment.

use std::fmt::Write as _;
use std::thread;

use stitch_domain::CoreResult;

/// Prefix of the environment variables that replace file values.
pub const ENVIRONMENT_PREFIX: &str = "DUCTTAPE_";

const MEBIBYTE: u64 = 1 << 20;

/// All settings of the application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppConfig {
    pub memory: MemoryConfig,
    pub scan: ScanConfig,
    /// Agents on this computer may work on the open roll.
    pub allow_agents: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            memory: MemoryConfig::default(),
            scan: ScanConfig::default(),
            allow_agents: true,
        }
    }
}

/// How much memory the roll may use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryConfig {
    pub limit: MemoryLimit,
    /// Longest side of the preview kept in memory for each frame, in pixels.
    pub preview_size: u32,
    /// Part of the memory limit that the frame previews may fill, in percent.
    pub preview_share: u8,
    /// Most frames decoded at the same time. `None` uses one per CPU core.
    pub parallel_imports: Option<usize>,
}

/// The memory limit as the user sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryLimit {
    /// Half of the physical memory, with an upper limit.
    Automatic,
    /// A fixed number of mebibytes.
    Fixed(u64),
}

/// How scans are read from their files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanConfig {
    /// Scans with a longer side are made smaller when they load. `None` keeps
    /// the full resolution.
    pub max_size: Option<u32>,
    /// Longest side of the frame thumbnail in the sidebar, in pixels.
    pub thumbnail_size: u32,
}

/// The memory settings resolved for this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryLimits {
    /// Bytes that previews and decodes in flight may use together.
    pub total: u64,
    /// Bytes of that total that previews may fill.
    pub previews: u64,
    pub preview_size: u32,
    pub parallel_imports: usize,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            limit: MemoryLimit::Automatic,
            preview_size: 3072,
            preview_share: 25,
            parallel_imports: None,
        }
    }
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            max_size: Some(12_000),
            thumbnail_size: 320,
        }
    }
}

impl MemoryConfig {
    pub const PREVIEW_SIZES: std::ops::RangeInclusive<u32> = 1024..=8192;
    pub const PREVIEW_SHARES: std::ops::RangeInclusive<u8> = 10..=75;
    pub const MIN_LIMIT_MIB: u64 = 512;

    /// The limits for this machine. `automatic` is the memory limit that
    /// [`MemoryLimit::Automatic`] stands for.
    pub fn limits(&self, automatic: u64) -> MemoryLimits {
        let total = match self.limit {
            MemoryLimit::Automatic => automatic,
            MemoryLimit::Fixed(mebibytes) => mebibytes * MEBIBYTE,
        };
        let cores = thread::available_parallelism().map_or(1, |count| count.get());
        MemoryLimits {
            total,
            previews: total / 100 * u64::from(self.preview_share),
            preview_size: self.preview_size,
            parallel_imports: self.parallel_imports.unwrap_or(cores).max(1),
        }
    }
}

impl MemoryLimits {
    /// The limits of the default settings with `total` bytes of memory.
    pub(crate) fn with_total(total: u64) -> Self {
        MemoryConfig::default().limits(total)
    }
}

/// Saves the settings that the user changes in the app.
pub trait ConfigStore: Send + Sync {
    fn save(&self, config: &AppConfig) -> CoreResult<()>;
}

impl AppConfig {
    /// Applies the `key = value` lines of `text` over `self`. Returns one
    /// message for each line that cannot be used; those lines change nothing.
    pub fn read_file(&mut self, text: &str) -> Vec<String> {
        let mut problems = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let result = line
                .split_once('=')
                .ok_or_else(|| "expected key = value".to_owned())
                .and_then(|(key, value)| self.set(key.trim(), value.trim()));
            if let Err(problem) = result {
                problems.push(format!("line {}: {problem}", number + 1));
            }
        }
        problems
    }

    /// Applies the `DUCTTAPE_<KEY>` variables of `variables` over `self`.
    pub fn read_environment(
        &mut self,
        variables: impl IntoIterator<Item = (String, String)>,
    ) -> Vec<String> {
        let mut problems = Vec::new();
        for (name, value) in variables {
            let Some(key) = name.strip_prefix(ENVIRONMENT_PREFIX) else {
                continue;
            };
            let key = key.to_ascii_lowercase();
            if !KEYS.contains(&key.as_str()) {
                continue;
            }
            if let Err(problem) = self.set(&key, value.trim()) {
                problems.push(format!("{name}: {problem}"));
            }
        }
        problems
    }

    /// The settings as the text of a config file.
    pub fn to_file(&self) -> String {
        let mut text = String::new();
        for key in KEYS {
            let _ = writeln!(text, "{key} = {}", self.get(key));
        }
        text
    }

    fn get(&self, key: &str) -> String {
        let memory = &self.memory;
        match key {
            "memory_limit_mb" => match memory.limit {
                MemoryLimit::Automatic => AUTOMATIC.to_owned(),
                MemoryLimit::Fixed(mebibytes) => mebibytes.to_string(),
            },
            "preview_size" => memory.preview_size.to_string(),
            "preview_share_percent" => memory.preview_share.to_string(),
            "parallel_imports" => memory
                .parallel_imports
                .map_or_else(|| AUTOMATIC.to_owned(), |count| count.to_string()),
            "scan_max_size" => self
                .scan
                .max_size
                .map_or_else(|| NONE.to_owned(), |size| size.to_string()),
            "thumbnail_size" => self.scan.thumbnail_size.to_string(),
            "allow_agents" => self.allow_agents.to_string(),
            _ => unreachable!("unknown key {key}"),
        }
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "memory_limit_mb" => {
                self.memory.limit = if automatic(value) {
                    MemoryLimit::Automatic
                } else {
                    MemoryLimit::Fixed(number(value, MemoryConfig::MIN_LIMIT_MIB..)?)
                };
            }
            "preview_size" => {
                self.memory.preview_size = number(value, MemoryConfig::PREVIEW_SIZES)?
            }
            "preview_share_percent" => {
                self.memory.preview_share = number(value, MemoryConfig::PREVIEW_SHARES)?;
            }
            "parallel_imports" => {
                self.memory.parallel_imports = if automatic(value) {
                    None
                } else {
                    Some(number(value, 1..=64)?)
                };
            }
            "scan_max_size" => {
                self.scan.max_size = if value.eq_ignore_ascii_case(NONE) {
                    None
                } else {
                    Some(number(value, 1024..)?)
                };
            }
            "thumbnail_size" => self.scan.thumbnail_size = number(value, 64..=1024)?,
            "allow_agents" => {
                self.allow_agents = value
                    .to_ascii_lowercase()
                    .parse()
                    .map_err(|_| format!("{value:?} is not true or false"))?;
            }
            _ => return Err(format!("unknown key {key}")),
        }
        Ok(())
    }
}

const KEYS: [&str; 7] = [
    "memory_limit_mb",
    "preview_size",
    "preview_share_percent",
    "parallel_imports",
    "scan_max_size",
    "thumbnail_size",
    "allow_agents",
];
const AUTOMATIC: &str = "auto";
const NONE: &str = "none";

fn automatic(value: &str) -> bool {
    value.eq_ignore_ascii_case(AUTOMATIC)
}

fn number<T>(
    value: &str,
    range: impl std::ops::RangeBounds<T> + std::fmt::Debug,
) -> Result<T, String>
where
    T: std::str::FromStr + PartialOrd,
{
    let parsed: T = value
        .parse()
        .map_err(|_| format!("{value:?} is not a number"))?;
    if range.contains(&parsed) {
        Ok(parsed)
    } else {
        Err(format!("{value} is outside {range:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_file_reads_back_the_same_settings() {
        let mut config = AppConfig::default();
        config.memory.limit = MemoryLimit::Fixed(2048);
        config.memory.parallel_imports = Some(3);
        config.scan.max_size = None;

        let mut read = AppConfig::default();
        assert!(read.read_file(&config.to_file()).is_empty());
        assert_eq!(read, config);
    }

    #[test]
    fn bad_lines_are_reported_and_change_nothing() {
        let mut config = AppConfig::default();
        let problems = config.read_file(
            "# memory\npreview_size = 2048  # smaller\npreview_size = 50\ncolour = red\nnonsense\n",
        );
        assert_eq!(config.memory.preview_size, 2048);
        assert_eq!(problems.len(), 3);
        assert!(problems[0].starts_with("line 3:"));
    }

    #[test]
    fn the_environment_replaces_file_values() {
        let mut config = AppConfig::default();
        config.read_file("memory_limit_mb = 2048\n");
        let problems = config.read_environment([
            ("DUCTTAPE_MEMORY_LIMIT_MB".to_owned(), "auto".to_owned()),
            ("DUCTTAPE_PREVIEW_SIZE".to_owned(), "x".to_owned()),
            ("DUCTTAPE_BUILTIN_PANELS".to_owned(), "1".to_owned()),
            ("HOME".to_owned(), "/home/me".to_owned()),
        ]);
        assert_eq!(config.memory.limit, MemoryLimit::Automatic);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn limits_split_the_memory_between_previews_and_decodes() {
        let config = MemoryConfig {
            limit: MemoryLimit::Fixed(4096),
            parallel_imports: Some(2),
            ..MemoryConfig::default()
        };
        let limits = config.limits(1 << 30);
        assert_eq!(limits.total, 4 << 30);
        assert_eq!(limits.previews, (4 << 30) / 100 * 25);
        assert_eq!(limits.parallel_imports, 2);
        assert_eq!(MemoryConfig::default().limits(1 << 30).total, 1 << 30);
    }
}
