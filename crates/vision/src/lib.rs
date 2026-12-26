//! Computer-vision adapters: SIFT, Lowe ratio matching, RANSAC homography and
//! film patch alignment.

pub mod homography;
pub mod matcher;
pub mod patches;
pub mod sift;

pub use homography::RansacHomographyEstimator;
pub use matcher::RatioMatcher;
pub use patches::PatchAligner;
pub use sift::{SiftConfig, SiftExtractor};
