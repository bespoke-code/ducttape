//! Pure domain model for ducttape.
//!
//! This crate has no dependency on a GUI, a GPU API, a filesystem layout or any
//! computer-vision library. It describes images, features, homographies,
//! film rolls, panoramas, stitching plans and the ports (traits) that adapters implement.
//!
//! The dependency direction is always:
//!
//! ```text
//! UI adapter ──> UI core ──> application ──> domain <── adapters
//! ```
//!
//! Nothing in this crate may depend on an adapter.

pub mod change;
pub mod edit;
pub mod error;
pub mod features;
pub mod format;
pub mod geometry;
pub mod ids;
pub mod image;
pub mod levels;
pub mod metadata;
pub mod naming;
pub mod ports;
pub mod quality;
pub mod roll;
pub mod roll_list;
pub mod scan;
pub mod stitch;

pub use change::{ChannelLevelsChange, CropChange, CurvesChange, EditChange, MetadataChange};
pub use edit::{
    normalized_rotation, rotation_is_identity, sample_color, suggest_film_base, CropDrag,
    CropHandle, CropRect, CropSelection, EditSettings, Histogram, CONTRAST_RANGE, EXPOSURE_RANGE,
    MIN_CROP_SIZE,
};
pub use error::{CoreError, CoreResult};
pub use features::{Descriptor, Feature, FeatureMatch, FeatureSet, Keypoint};
pub use format::SaveFormat;
pub use geometry::{Homography, LensDistortion, Point};
pub use ids::{ImageId, PanoramaId};
pub use image::{GrayImage, RgbaImage};
pub use levels::{
    ChannelLevels, CurvePoint, Curves, Levels, ToneChannel, ToneCurve, TonePoint, BLACK_RANGE,
    GAMMA_RANGE, MAX_TONE, WHITE_RANGE,
};
pub use metadata::PhotoMetadata;
pub use naming::{compare_names, file_stem, FILE_PREFIX, UNTITLED_ROLL};
pub use ports::{
    Clock, CommandStatus, Compositor, FeatureExtractor, FeatureMatcher, FileRepository, FolderItem,
    HomographyEstimator, ImageRepository, LoadEstimate, LoadedImage, OverlapAligner, PanoramaStore,
    PhotoEncoder, Places, ProgressSink, SaveOptions, SharedRepository, TerminalCommand,
    DEFAULT_JPEG_QUALITY, JPEG_QUALITIES,
};
pub use quality::{laplacian_variance, FocusMap};
pub use roll::{ImageLocator, LoadedFrame, Roll, SourceImage};
pub use roll_list::{Panorama, RollItem, RollList, MAX_PANORAMA_FRAMES};
pub use scan::{fit_preview, PreviewCache, PreviewSize, Scan};
pub use stitch::{
    ColorCurve, HomographyEstimate, ImagePlacement, OverlapFit, PairDiagnostics, Reach,
    RoughPlacement, StitchDiagnostics, StitchOptions, StitchProgress, StitchResult, StitchStage,
    WarpLayer, WarpOptions,
};
