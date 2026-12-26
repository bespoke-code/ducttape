//! Settings that the user can change.
//!
//! The values come in layers: the defaults, then the config file, then the
//! `DUCTTAPE_*` environment variables. Each later layer replaces the values
//! it names. The file has one `key = value` pair on each line; `#` starts a
//! comment. A section such as `[agents]` holds keys of one topic; their variables
//! have its name in front, as in `DUCTTAPE_AGENTS_`.

use std::fmt::Write as _;
use std::ops::RangeInclusive;
use std::thread;
use std::time::Duration;

use stitch_domain::{CoreResult, JPEG_QUALITIES};

/// Prefix of the environment variables that replace file values.
pub const ENVIRONMENT_PREFIX: &str = "DUCTTAPE_";

const MEBIBYTE: u64 = 1 << 20;

/// All settings of the application.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppConfig {
    pub memory: MemoryConfig,
    pub scan: ScanConfig,
    pub stitching: StitchingConfig,
    pub agents: AgentConfig,
}

/// How the frames of a panorama line up on their film.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StitchingConfig {
    /// The film in the overlaps moves the frames to their exact places, and
    /// shows how the lens bends them. Without it, only the matches or the hand
    /// of the user place the frames, which is enough for digital photos.
    pub film_alignment: bool,
}

impl Default for StitchingConfig {
    fn default() -> Self {
        Self {
            film_alignment: true,
        }
    }
}

/// What agents on this computer may do, and what they get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentConfig {
    /// Agents may work on the open roll.
    pub allowed: bool,
    /// The canvas shows each photo that an agent works on.
    pub follow: bool,
    /// Longest side of a picture for an agent, in pixels.
    pub picture_size: u32,
    /// JPEG quality of the pictures for an agent.
    pub picture_quality: u8,
    /// Most frames in one contact sheet.
    pub sheet_frames: usize,
    /// Steps of the histogram that an agent reads.
    pub histogram_steps: usize,
    /// How long a call waits for the work that it started. Agents give up on
    /// a call after about a minute.
    pub work_time: Duration,
    /// How long the window has to answer a call.
    pub answer_time: Duration,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            allowed: true,
            follow: false,
            picture_size: 1280,
            picture_quality: 85,
            sheet_frames: 48,
            histogram_steps: 32,
            work_time: Duration::from_secs(45),
            answer_time: Duration::from_secs(10),
        }
    }
}

impl AgentConfig {
    pub const PICTURE_SIZES: RangeInclusive<u32> = 256..=4096;
    pub const SHEET_FRAMES: RangeInclusive<usize> = 1..=200;
    pub const HISTOGRAM_STEPS: RangeInclusive<usize> = 4..=256;
    pub const WORK_SECONDS: RangeInclusive<u64> = 1..=3600;
    pub const ANSWER_SECONDS: RangeInclusive<u64> = 1..=60;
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
    pub const PREVIEW_SIZES: RangeInclusive<u32> = 1024..=8192;
    pub const PREVIEW_SHARES: RangeInclusive<u8> = 10..=75;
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
        let mut section = String::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let header = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'));
            let result = if let Some(name) = header {
                section = name.trim().to_owned();
                if KEYS.iter().any(|(known, _)| *known == section) {
                    Ok(())
                } else {
                    Err(format!("unknown section {section}"))
                }
            } else {
                line.split_once('=')
                    .ok_or_else(|| "expected key = value".to_owned())
                    .and_then(|(key, value)| {
                        self.set(&full_key(&section, key.trim()), value.trim())
                    })
            };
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
            let known = |(section, keys): &(&str, &[&str])| {
                keys.iter().any(|name| full_key(section, name) == key)
            };
            if !KEYS.iter().any(known) {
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
        for (section, keys) in KEYS {
            if !section.is_empty() {
                let _ = writeln!(text, "\n[{section}]");
            }
            for key in keys {
                let _ = writeln!(text, "{key} = {}", self.get(&full_key(section, key)));
            }
        }
        text
    }

    fn get(&self, key: &str) -> String {
        let memory = &self.memory;
        let stitching = &self.stitching;
        let agents = &self.agents;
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
            "stitching_film_alignment" => stitching.film_alignment.to_string(),
            "agents_allowed" => agents.allowed.to_string(),
            "agents_follow" => agents.follow.to_string(),
            "agents_picture_size" => agents.picture_size.to_string(),
            "agents_picture_quality" => agents.picture_quality.to_string(),
            "agents_sheet_frames" => agents.sheet_frames.to_string(),
            "agents_histogram_steps" => agents.histogram_steps.to_string(),
            "agents_work_seconds" => agents.work_time.as_secs().to_string(),
            "agents_answer_seconds" => agents.answer_time.as_secs().to_string(),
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
            "stitching_film_alignment" => self.stitching.film_alignment = truth(value)?,
            "agents_allowed" => self.agents.allowed = truth(value)?,
            "agents_follow" => self.agents.follow = truth(value)?,
            "agents_picture_size" => {
                self.agents.picture_size = number(value, AgentConfig::PICTURE_SIZES)?;
            }
            "agents_picture_quality" => {
                self.agents.picture_quality = number(value, JPEG_QUALITIES)?
            }
            "agents_sheet_frames" => {
                self.agents.sheet_frames = number(value, AgentConfig::SHEET_FRAMES)?;
            }
            "agents_histogram_steps" => {
                self.agents.histogram_steps = number(value, AgentConfig::HISTOGRAM_STEPS)?;
            }
            "agents_work_seconds" => {
                let seconds = number(value, AgentConfig::WORK_SECONDS)?;
                self.agents.work_time = Duration::from_secs(seconds);
            }
            "agents_answer_seconds" => {
                let seconds = number(value, AgentConfig::ANSWER_SECONDS)?;
                self.agents.answer_time = Duration::from_secs(seconds);
            }
            _ => return Err(format!("unknown key {key}")),
        }
        Ok(())
    }
}

/// The keys of each section. Those without a section come first in the file.
const KEYS: [(&str, &[&str]); 3] = [
    (
        "",
        &[
            "memory_limit_mb",
            "preview_size",
            "preview_share_percent",
            "parallel_imports",
            "scan_max_size",
            "thumbnail_size",
        ],
    ),
    ("stitching", &["film_alignment"]),
    (
        "agents",
        &[
            "allowed",
            "follow",
            "picture_size",
            "picture_quality",
            "sheet_frames",
            "histogram_steps",
            "work_seconds",
            "answer_seconds",
        ],
    ),
];

/// The key with its section, as in the environment variables.
fn full_key(section: &str, key: &str) -> String {
    if section.is_empty() {
        key.to_owned()
    } else {
        format!("{section}_{key}")
    }
}

const AUTOMATIC: &str = "auto";
const NONE: &str = "none";

fn automatic(value: &str) -> bool {
    value.eq_ignore_ascii_case(AUTOMATIC)
}

fn truth(value: &str) -> Result<bool, String> {
    value
        .to_ascii_lowercase()
        .parse()
        .map_err(|_| format!("{value:?} is not true or false"))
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
        config.stitching = StitchingConfig {
            film_alignment: false,
        };
        config.agents = AgentConfig {
            allowed: false,
            follow: true,
            picture_size: 2048,
            picture_quality: 70,
            sheet_frames: 12,
            histogram_steps: 64,
            work_time: Duration::from_secs(20),
            answer_time: Duration::from_secs(3),
        };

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
    fn agents_have_their_own_section() {
        let mut config = AppConfig::default();
        let problems = config.read_file(
            "preview_size = 2048\n[agents]\nallowed = false\npicture_size = 512\n\
             preview_size = 4096\n[agent]\nallowed = true\n",
        );
        assert_eq!(config.memory.preview_size, 2048);
        assert!(!config.agents.allowed);
        assert_eq!(config.agents.picture_size, 512);
        // A key of another section, an unknown section and its key.
        assert_eq!(problems.len(), 3);

        let variable = ("DUCTTAPE_AGENTS_PICTURE_SIZE".to_owned(), "640".to_owned());
        assert!(config.read_environment([variable]).is_empty());
        assert_eq!(config.agents.picture_size, 640);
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
