//! The configuration of the app, and the part of it that users can change.
//!
//! The values come in layers: `defaults.conf`, which is built into the app,
//! then the config file of the user, then the `DUCTTAPE_*` environment
//! variables. Each later layer replaces the values it names, but only those
//! in [`USER_KEYS`]. A file has one `key = value` pair on each line; `#` starts
//! a comment. A section such as `[agents]` holds keys of one topic; their
//! variables have its name in front, as in `DUCTTAPE_AGENTS_`.

use std::fmt::Write as _;
use std::sync::LazyLock;
use std::thread;
use std::time::Duration;

use stitch_domain::{CoreResult, PreviewSize, JPEG_QUALITIES};

/// Prefix of the environment variables that replace file values.
pub const ENVIRONMENT_PREFIX: &str = "DUCTTAPE_";

const DEFAULTS: &str = include_str!("defaults.conf");

const MEBIBYTE: u64 = 1 << 20;

/// All values that drive the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppConfig {
    pub memory: MemoryConfig,
    pub preview: PreviewSize,
    /// Longest side of the photo in the crop tool, in pixels.
    pub crop_preview_size: u32,
    pub scan: ScanConfig,
    /// Changes that Undo can take back.
    pub history_steps: usize,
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
    pub sheet_columns: usize,
    /// Side of one frame in a contact sheet, in pixels.
    pub sheet_cell_size: u32,
    /// Space between two frames in a contact sheet, in pixels.
    pub sheet_cell_gap: u32,
    /// Steps of the histogram that an agent reads.
    pub histogram_steps: usize,
    /// How long a call waits for the work that it started.
    pub work_time: Duration,
    /// How long the window has to answer a call.
    pub answer_time: Duration,
    /// An agent counts as active for this long after its last call.
    pub active_time: Duration,
    /// Actions of agents that the window lists.
    pub recent_actions: usize,
}

/// How much memory the roll may use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryConfig {
    pub limit: MemoryLimit,
    /// The fixed limits that the user can choose from, in mebibytes.
    pub limit_choices: Vec<u64>,
    /// Part of the physical memory that [`MemoryLimit::Automatic`] takes.
    automatic_percent: u8,
    /// The most that [`MemoryLimit::Automatic`] takes, in mebibytes.
    automatic_max: u64,
    /// What it takes when the physical memory is not known, in mebibytes.
    automatic_unknown: u64,
    /// Part of the memory limit that the frame previews may fill, in percent.
    preview_share: u8,
}

/// The memory limit as the user sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryLimit {
    /// Part of the physical memory, with an upper limit.
    Automatic,
    /// A fixed number of mebibytes.
    Fixed(u64),
}

/// How scans are read from their files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    /// Most scans decoded at the same time.
    pub parallel_imports: usize,
}

impl ScanConfig {
    /// The smallest size to which a user can reduce scans.
    const MIN_MAX_SIZE: u32 = 1024;
}

impl MemoryConfig {
    /// The smallest limit that a user can set.
    const MIN_LIMIT_MIB: u64 = 512;

    /// The bytes that [`MemoryLimit::Automatic`] stands for on a machine with
    /// `physical` bytes of memory. The rest is for the operating system, the
    /// GPU and other programs.
    pub fn automatic(&self, physical: Option<u64>) -> u64 {
        physical
            .filter(|bytes| *bytes > 0)
            .map_or(self.automatic_unknown * MEBIBYTE, |bytes| {
                (bytes / 100 * u64::from(self.automatic_percent)).min(self.automatic_max * MEBIBYTE)
            })
    }

    /// The limits on a machine where [`MemoryLimit::Automatic`] stands for
    /// `automatic` bytes.
    pub fn limits(&self, automatic: u64) -> MemoryLimits {
        let total = match self.limit {
            MemoryLimit::Automatic => automatic,
            MemoryLimit::Fixed(mebibytes) => mebibytes * MEBIBYTE,
        };
        MemoryLimits {
            total,
            previews: total / 100 * u64::from(self.preview_share),
            parallel_imports: thread::available_parallelism().map_or(1, |count| count.get()),
        }
    }
}

/// Saves the settings that the user changes in the app.
pub trait ConfigStore: Send + Sync {
    fn save(&self, config: &AppConfig) -> CoreResult<()>;
}

impl Default for AppConfig {
    fn default() -> Self {
        static BUILT_IN: LazyLock<AppConfig> = LazyLock::new(|| {
            let mut config = AppConfig::EMPTY;
            let problems = config.read(DEFAULTS, |_| true);
            assert!(problems.is_empty(), "defaults.conf: {problems:?}");
            config
        });
        BUILT_IN.clone()
    }
}

impl Default for StitchingConfig {
    fn default() -> Self {
        AppConfig::default().stitching
    }
}

impl Default for AgentConfig {
    fn default() -> Self {
        AppConfig::default().agents
    }
}

impl AppConfig {
    /// No value is set. `defaults.conf` sets them all.
    const EMPTY: Self = Self {
        memory: MemoryConfig {
            limit: MemoryLimit::Automatic,
            limit_choices: Vec::new(),
            automatic_percent: 0,
            automatic_max: 0,
            automatic_unknown: 0,
            preview_share: 0,
        },
        preview: PreviewSize {
            percent: 0,
            min: 0,
            max: 0,
        },
        crop_preview_size: 0,
        scan: ScanConfig {
            max_size: None,
            thumbnail_size: 0,
        },
        history_steps: 0,
        stitching: StitchingConfig {
            film_alignment: false,
        },
        agents: AgentConfig {
            allowed: false,
            follow: false,
            picture_size: 0,
            picture_quality: 0,
            sheet_frames: 0,
            sheet_columns: 0,
            sheet_cell_size: 0,
            sheet_cell_gap: 0,
            histogram_steps: 0,
            work_time: Duration::ZERO,
            answer_time: Duration::ZERO,
            active_time: Duration::ZERO,
            recent_actions: 0,
        },
    };

    /// Applies the user settings in the `key = value` lines of `text` over
    /// `self`. Returns one message for each line that cannot be used; those
    /// lines change nothing.
    pub fn read_file(&mut self, text: &str) -> Vec<String> {
        self.read(text, is_user_key)
    }

    fn read(&mut self, text: &str, allowed: impl Fn(&str) -> bool) -> Vec<String> {
        let mut problems = Vec::new();
        let mut section = "";
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let header = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'));
            if let Some(name) = header {
                section = name.trim();
                continue;
            }
            let result = line
                .split_once('=')
                .ok_or_else(|| "expected key = value".to_owned())
                .and_then(|(key, value)| {
                    let key = full_key(section, key.trim());
                    if allowed(&key) {
                        self.set(&key, value.trim())
                    } else {
                        Err(format!("{key} is not a setting"))
                    }
                });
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
            if !is_user_key(&key) {
                continue;
            }
            if let Err(problem) = self.set(&key, value.trim()) {
                problems.push(format!("{name}: {problem}"));
            }
        }
        problems
    }

    /// The user settings as the text of a config file.
    pub fn to_file(&self) -> String {
        let mut text = String::new();
        for (section, keys) in USER_KEYS {
            let _ = writeln!(text, "[{section}]");
            for key in keys {
                let _ = writeln!(text, "{key} = {}", self.get(&full_key(section, key)));
            }
            text.push('\n');
        }
        text
    }

    fn get(&self, key: &str) -> String {
        match key {
            "memory_limit_mb" => match self.memory.limit {
                MemoryLimit::Automatic => AUTOMATIC.to_owned(),
                MemoryLimit::Fixed(mebibytes) => mebibytes.to_string(),
            },
            "scan_max_size" => self
                .scan
                .max_size
                .map_or_else(|| NONE.to_owned(), |size| size.to_string()),
            "stitching_film_alignment" => self.stitching.film_alignment.to_string(),
            "agents_allowed" => self.agents.allowed.to_string(),
            "agents_follow" => self.agents.follow.to_string(),
            _ => unreachable!("{key} is not a setting"),
        }
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let Self {
            memory,
            preview,
            crop_preview_size,
            scan,
            history_steps,
            stitching,
            agents,
        } = self;
        match key {
            "memory_limit_mb" => {
                memory.limit = if value.eq_ignore_ascii_case(AUTOMATIC) {
                    MemoryLimit::Automatic
                } else {
                    MemoryLimit::Fixed(number(value, MemoryConfig::MIN_LIMIT_MIB..)?)
                };
            }
            "memory_limit_choices_mb" => {
                memory.limit_choices = value
                    .split(',')
                    .map(|choice| number(choice.trim(), MemoryConfig::MIN_LIMIT_MIB..))
                    .collect::<Result<_, _>>()?;
            }
            "memory_automatic_percent" => memory.automatic_percent = number(value, 1..=100)?,
            "memory_automatic_max_mb" => memory.automatic_max = number(value, 1..)?,
            "memory_automatic_unknown_mb" => memory.automatic_unknown = number(value, 1..)?,
            "memory_preview_share_percent" => memory.preview_share = number(value, 1..=100)?,
            "preview_size_percent" => preview.percent = number(value, 1..=100)?,
            "preview_min_size" => preview.min = number(value, 1..)?,
            "preview_max_size" => preview.max = number(value, 1..)?,
            "preview_crop_size" => *crop_preview_size = number(value, 1..)?,
            "scan_max_size" => {
                scan.max_size = if value.eq_ignore_ascii_case(NONE) {
                    None
                } else {
                    Some(number(value, ScanConfig::MIN_MAX_SIZE..)?)
                };
            }
            "scan_thumbnail_size" => scan.thumbnail_size = number(value, 1..)?,
            "history_steps" => *history_steps = number(value, 1..)?,
            "stitching_film_alignment" => stitching.film_alignment = truth(value)?,
            "agents_allowed" => agents.allowed = truth(value)?,
            "agents_follow" => agents.follow = truth(value)?,
            "agents_picture_size" => agents.picture_size = number(value, 1..)?,
            "agents_picture_quality" => agents.picture_quality = number(value, JPEG_QUALITIES)?,
            "agents_sheet_frames" => agents.sheet_frames = number(value, 1..)?,
            "agents_sheet_columns" => agents.sheet_columns = number(value, 1..)?,
            "agents_sheet_cell_size" => agents.sheet_cell_size = number(value, 1..)?,
            "agents_sheet_cell_gap" => agents.sheet_cell_gap = number(value, 0..)?,
            "agents_histogram_steps" => agents.histogram_steps = number(value, 1..)?,
            "agents_work_seconds" => agents.work_time = seconds(value)?,
            "agents_answer_seconds" => agents.answer_time = seconds(value)?,
            "agents_active_seconds" => agents.active_time = seconds(value)?,
            "agents_recent_actions" => agents.recent_actions = number(value, 1..)?,
            _ => return Err(format!("{key} is not a setting")),
        }
        Ok(())
    }
}

/// The keys that users can change, by section.
const USER_KEYS: [(&str, &[&str]); 4] = [
    ("memory", &["limit_mb"]),
    ("scan", &["max_size"]),
    ("stitching", &["film_alignment"]),
    ("agents", &["allowed", "follow"]),
];

fn is_user_key(key: &str) -> bool {
    USER_KEYS
        .iter()
        .any(|(section, keys)| keys.iter().any(|name| full_key(section, name) == key))
}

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

fn seconds(value: &str) -> Result<Duration, String> {
    number(value, 1..).map(Duration::from_secs)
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
        config.scan.max_size = None;
        config.stitching.film_alignment = false;
        config.agents.allowed = false;
        config.agents.follow = true;

        let mut read = AppConfig::default();
        assert_eq!(read.read_file(&config.to_file()), [""; 0]);
        assert_eq!(read, config);
    }

    #[test]
    fn the_built_in_values_fit_together() {
        let config = AppConfig::default();
        assert!(config.preview.min <= config.preview.max);
        assert!(config.agents.sheet_cell_gap < config.agents.sheet_cell_size);
        assert!(config.memory.limit_choices.is_sorted());
    }

    /// A value that is not in the file stays zero. The patterns name every
    /// field, so a new one does not compile until this test covers it.
    #[test]
    fn the_file_sets_every_value() {
        let AppConfig {
            memory:
                MemoryConfig {
                    limit: _,
                    limit_choices,
                    automatic_percent,
                    automatic_max,
                    automatic_unknown,
                    preview_share,
                },
            preview: PreviewSize { percent, min, max },
            crop_preview_size,
            scan:
                ScanConfig {
                    max_size,
                    thumbnail_size,
                },
            history_steps,
            stitching: StitchingConfig { film_alignment },
            agents:
                AgentConfig {
                    allowed,
                    follow: _,
                    picture_size,
                    picture_quality,
                    sheet_frames,
                    sheet_columns,
                    sheet_cell_size,
                    sheet_cell_gap,
                    histogram_steps,
                    work_time,
                    answer_time,
                    active_time,
                    recent_actions,
                },
        } = AppConfig::default();
        assert!(film_alignment && allowed);
        assert!(max_size.is_some());
        assert!(!limit_choices.is_empty());
        for size in [
            min,
            max,
            crop_preview_size,
            thumbnail_size,
            picture_size,
            sheet_cell_size,
            sheet_cell_gap,
        ] {
            assert_ne!(size, 0);
        }
        for share in [automatic_percent, preview_share, percent, picture_quality] {
            assert_ne!(share, 0);
        }
        for count in [
            history_steps,
            sheet_frames,
            sheet_columns,
            histogram_steps,
            recent_actions,
        ] {
            assert_ne!(count, 0);
        }
        assert_ne!(automatic_max, 0);
        assert_ne!(automatic_unknown, 0);
        for time in [work_time, answer_time, active_time] {
            assert!(!time.is_zero());
        }
    }

    #[test]
    fn users_change_only_the_user_settings() {
        let mut config = AppConfig::default();
        let problems = config.read_file("[preview]\nmin_size = 64\n[agents]\npicture_size = 64\n");
        assert_eq!(problems.len(), 2);
        let variable = ("DUCTTAPE_PREVIEW_MIN_SIZE".to_owned(), "64".to_owned());
        assert!(config.read_environment([variable]).is_empty());
        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn bad_lines_are_reported_and_change_nothing() {
        let mut config = AppConfig::default();
        let problems = config.read_file(
            "# scans\nscan_max_size = 2048  # smaller\nscan_max_size = 50\ncolour = red\nnonsense\n",
        );
        assert_eq!(config.scan.max_size, Some(2048));
        assert_eq!(problems.len(), 3);
        assert!(problems[0].starts_with("line 3:"));
    }

    #[test]
    fn a_key_counts_only_in_its_section() {
        let mut config = AppConfig::default();
        let problems = config
            .read_file("[agents]\nallowed = false\nmax_size = 4096\n[agent]\nallowed = true\n");
        assert!(!config.agents.allowed);
        assert_eq!(config.scan, AppConfig::default().scan);
        assert_eq!(problems.len(), 2);

        let variable = ("DUCTTAPE_AGENTS_ALLOWED".to_owned(), "true".to_owned());
        assert!(config.read_environment([variable]).is_empty());
        assert!(config.agents.allowed);
    }

    #[test]
    fn the_environment_replaces_file_values() {
        let mut config = AppConfig::default();
        config.read_file("memory_limit_mb = 2048\n");
        assert_eq!(config.memory.limit, MemoryLimit::Fixed(2048));
        let problems = config.read_environment([
            ("DUCTTAPE_MEMORY_LIMIT_MB".to_owned(), "auto".to_owned()),
            ("DUCTTAPE_SCAN_MAX_SIZE".to_owned(), "x".to_owned()),
            ("DUCTTAPE_BUILTIN_PANELS".to_owned(), "1".to_owned()),
            ("HOME".to_owned(), "/home/me".to_owned()),
        ]);
        assert_eq!(config.memory.limit, MemoryLimit::Automatic);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn limits_split_the_memory_between_previews_and_decodes() {
        let mut memory = AppConfig::default().memory;
        memory.limit = MemoryLimit::Fixed(4096);
        memory.preview_share = 25;
        let limits = memory.limits(1 << 30);
        assert_eq!(limits.total, 4 << 30);
        assert_eq!(limits.previews, (4 << 30) / 100 * 25);
        memory.limit = MemoryLimit::Automatic;
        assert_eq!(memory.limits(1 << 30).total, 1 << 30);
    }

    #[test]
    fn the_automatic_limit_is_a_part_of_the_memory_up_to_a_maximum() {
        let memory = MemoryConfig {
            automatic_percent: 50,
            automatic_max: 4096,
            automatic_unknown: 2048,
            ..AppConfig::default().memory
        };
        assert_eq!(memory.automatic(Some(32 << 30)), 4 << 30);
        assert_eq!(memory.automatic(Some(100 << 20)), 50 << 20);
        assert_eq!(memory.automatic(None), 2 << 30);
        assert_eq!(memory.automatic(Some(0)), 2 << 30);
    }
}
