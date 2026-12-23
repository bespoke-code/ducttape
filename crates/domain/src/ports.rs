//! Ports implemented by infrastructure adapters.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::features::{FeatureMatch, FeatureSet};
use crate::image::{GrayImage, RgbaImage};
use crate::metadata::PhotoMetadata;
use crate::roll::ImageLocator;
use crate::stitch::{HomographyEstimate, StitchOptions, StitchProgress, WarpLayer, WarpOptions};
use crate::CoreResult;

/// An image and its preview, independent of where it came from.
#[derive(Clone, Debug)]
pub struct LoadedImage {
    pub locator: ImageLocator,
    pub name: String,
    pub image: RgbaImage,
    pub thumbnail: RgbaImage,
    pub metadata: PhotoMetadata,
    /// Encoder quality of the source when it is a JPEG.
    pub jpeg_quality: Option<u8>,
}

/// JPEG quality of an export unless the user picks another.
pub const DEFAULT_JPEG_QUALITY: u8 = 95;

/// The JPEG qualities, from the smallest file to the best picture.
pub const JPEG_QUALITIES: std::ops::RangeInclusive<u8> = 1..=100;

/// Encoder settings for an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveOptions {
    /// JPEG quality in [`JPEG_QUALITIES`]. Ignored by other formats.
    pub jpeg_quality: u8,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self {
            jpeg_quality: DEFAULT_JPEG_QUALITY,
        }
    }
}

/// Memory needed to load one image, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadEstimate {
    /// Memory the loaded image keeps afterwards.
    pub retained: u64,
    /// Highest memory use while the image loads, including `retained`.
    pub peak: u64,
}

/// Durable storage for source images and exported results.
///
/// Native adapters use the filesystem, browser adapters use fetch/object URLs
/// and tests use memory.
pub trait ImageRepository: Send + Sync {
    fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage>;

    /// Decodes only the pixels, for a frame that was loaded before.
    fn load_pixels(&self, locator: &ImageLocator) -> CoreResult<RgbaImage> {
        self.load(locator).map(|loaded| loaded.image)
    }

    /// Estimates the memory a load needs without decoding the pixels.
    /// `None` means the adapter cannot tell, for example because the image is
    /// already in memory.
    fn estimate_load(&self, locator: &ImageLocator) -> Option<LoadEstimate> {
        let _ = locator;
        None
    }
    fn save(&self, locator: &ImageLocator, image: &RgbaImage) -> CoreResult<()>;

    /// Saves an image using the given encoder settings.
    fn save_with_options(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        let _ = options;
        self.save(locator, image)
    }

    /// Saves an image and embeds descriptive metadata when the format supports it.
    fn save_with_metadata(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
    ) -> CoreResult<()> {
        let _ = metadata;
        self.save(locator, image)
    }

    /// Saves an image with metadata and explicit encoder settings.
    fn save_with_metadata_and_options(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        let _ = options;
        self.save_with_metadata(locator, image, metadata)
    }

    /// True when `locator` names a folder.
    fn is_folder(&self, locator: &ImageLocator) -> bool {
        let _ = locator;
        false
    }

    /// The files directly in `folder`, in no particular order. Empty when
    /// the folder cannot be read.
    fn files_in(&self, folder: &ImageLocator) -> Vec<ImageLocator> {
        let _ = folder;
        Vec::new()
    }

    /// True when something is stored at `locator`.
    fn exists(&self, locator: &ImageLocator) -> bool {
        let _ = locator;
        false
    }

    /// Creates `folder` and the folders above it that are missing.
    fn create_folder(&self, folder: &ImageLocator) -> CoreResult<()> {
        let _ = folder;
        Ok(())
    }
}

/// Turns a picture into the bytes of a JPEG file, without a file.
pub trait PhotoEncoder: Send + Sync {
    /// `quality` is one of [`JPEG_QUALITIES`].
    fn encode(&self, picture: &RgbaImage, quality: u8) -> CoreResult<Vec<u8>>;
}

/// Keeps full-size panoramas out of memory.
pub trait PanoramaStore: Send + Sync {
    /// Stores `panorama` and returns where to load it from. It is deleted
    /// when the last copy of the returned repository is dropped.
    fn store(&self, panorama: &RgbaImage) -> CoreResult<(ImageLocator, SharedRepository)>;
}

/// The folders and files of the computer.
pub trait FileRepository: Send + Sync {
    /// Everything in `folder`, in no particular order.
    fn items_in(&self, folder: &Path) -> CoreResult<Vec<FolderItem>>;
    fn is_folder(&self, path: &Path) -> bool;
    /// Creates `folder`. An existing one is an error.
    fn create_folder(&self, folder: &Path) -> CoreResult<()>;
    fn places(&self) -> Places;
    fn home(&self) -> Option<PathBuf>;
    /// The folder to show before any other was chosen.
    fn start_folder(&self) -> PathBuf;
    /// Seconds to add to UTC for the local time.
    fn utc_offset(&self) -> i64;
}

/// A file or folder as the file system describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderItem {
    pub path: PathBuf,
    pub is_folder: bool,
    pub modified: Option<SystemTime>,
    pub size: u64,
}

/// Folders to start from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    pub favorites: Vec<PathBuf>,
    /// Drives, cards and network volumes.
    pub locations: Vec<PathBuf>,
}

/// The `ducttape` command of the terminals on this computer.
pub trait TerminalCommand: Send + Sync {
    fn status(&self) -> CoreResult<CommandStatus>;

    /// False while the system runs the program from a place that goes away,
    /// such as a disk image.
    fn program_stays(&self) -> bool;

    /// Links the command to this program. Replaces a link to another copy of
    /// the program and nothing else. The system can ask the user, who can
    /// cancel: then nothing changes, and that is not an error.
    fn link(&self) -> CoreResult<()>;

    /// Removes the link, never the program. The user can cancel as well.
    fn unlink(&self) -> CoreResult<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandStatus {
    Missing,
    /// A link to this program.
    Linked,
    /// The program itself is the command. It belongs to a package.
    Packaged,
    /// Something else is where the link would be.
    Occupied(PathBuf),
}

/// Detects scale-space features. Production: SIFT. Tests: deterministic fakes.
pub trait FeatureExtractor: Send + Sync {
    fn extract(&self, image: &GrayImage) -> CoreResult<FeatureSet>;
}

/// Finds tentative correspondences between two feature sets.
pub trait FeatureMatcher: Send + Sync {
    /// `ratio` is the Lowe ratio test threshold.
    fn match_features(
        &self,
        query: &FeatureSet,
        train: &FeatureSet,
        ratio: f32,
    ) -> Vec<FeatureMatch>;

    /// Returns one match list per ratio. An implementation can search the
    /// neighbours once and apply every ratio to the same result.
    fn match_features_with_ratios(
        &self,
        query: &FeatureSet,
        train: &FeatureSet,
        ratios: &[f32],
    ) -> Vec<Vec<FeatureMatch>> {
        ratios
            .iter()
            .map(|ratio| self.match_features(query, train, *ratio))
            .collect()
    }
}

/// Robustly estimates the transform that maps query points onto train points.
pub trait HomographyEstimator: Send + Sync {
    fn estimate(
        &self,
        query: &FeatureSet,
        train: &FeatureSet,
        matches: &[FeatureMatch],
        options: &StitchOptions,
    ) -> CoreResult<HomographyEstimate>;
}

/// Warps layers into a common canvas and blends overlapping pixels.
pub trait Compositor: Send + Sync {
    fn composite(&self, layers: &[WarpLayer], options: &WarpOptions) -> CoreResult<RgbaImage>;
}

/// Monotonic clock used for diagnostics. Injected so tests are deterministic.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// Receives progress updates from long-running application use cases.
pub trait ProgressSink: Send + Sync {
    fn report(&self, progress: StitchProgress);
}

/// A sink that discards progress updates.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn report(&self, _progress: StitchProgress) {}
}

impl<F> ProgressSink for F
where
    F: Fn(StitchProgress) + Send + Sync,
{
    fn report(&self, progress: StitchProgress) {
        self(progress);
    }
}

/// Shared handle to an image repository.
pub type SharedRepository = Arc<dyn ImageRepository>;
/// Shared handle to a feature extractor.
pub type SharedExtractor = Arc<dyn FeatureExtractor>;
/// Shared handle to a feature matcher.
pub type SharedMatcher = Arc<dyn FeatureMatcher>;
/// Shared handle to a homography estimator.
pub type SharedEstimator = Arc<dyn HomographyEstimator>;
/// Shared handle to a compositor.
pub type SharedCompositor = Arc<dyn Compositor>;
