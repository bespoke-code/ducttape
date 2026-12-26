//! The one error type that all layers share.

use thiserror::Error;

pub type CoreResult<T> = Result<T, CoreError>;

/// Errors produced by domain rules or by ports.
///
/// Adapters translate their native errors into this type so that the
/// application and UI layers never see a filesystem, codec or GPU error.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CoreError {
    #[error("image not found: {0}")]
    NotFound(String),

    #[error("could not decode image '{name}': {message}")]
    Decode { name: String, message: String },

    #[error("could not encode image '{name}': {message}")]
    Encode { name: String, message: String },

    #[error("unsupported image format for '{0}'")]
    UnsupportedFormat(String),

    #[error("I/O error for '{path}': {message}")]
    Io { path: String, message: String },

    #[error("the name '{0}' is not valid")]
    InvalidName(String),

    #[error("{0}")]
    InvalidValue(String),

    #[error("invalid image: {0}")]
    InvalidImage(String),

    #[error("feature extraction failed: {0}")]
    FeatureExtraction(String),

    #[error("homography estimation failed: {0}")]
    Homography(String),

    #[error("compositing failed: {0}")]
    Compositing(String),

    #[error("rendering failed: {0}")]
    Rendering(String),

    #[error("a panorama holds at most {max} frames")]
    TooManyImages { max: usize },

    #[error("the roll contains no frames")]
    EmptyRoll,

    #[error("no stitched result is available yet; run the stitch operation first")]
    NoStitchResult,

    #[error("frame {0} is not part of the roll")]
    UnknownImage(u64),

    #[error("panorama {0} is not part of the roll")]
    UnknownPanorama(u64),

    #[error("a panorama needs between 2 and {max} frames")]
    PanoramaSize { max: usize },

    #[error("'{0}' does not overlap the other frames")]
    NotEnoughOverlap(String),

    #[error("a stitch operation is running; wait until it finishes")]
    Busy,

    #[error("'{0}' is a source image; choose another name so the original stays unmodified")]
    WouldOverwriteSource(String),
}
