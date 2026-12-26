//! What the tests and examples with the real adapters share.
#![allow(dead_code, reason = "each test uses its own part")]

use std::path::Path;
use std::sync::Arc;

use stitch_application::{
    FeatureService, FilmService, RegistrationService, StitchService, SystemClock,
};
use stitch_domain::{
    FeatureMatcher, ImageId, ImageLocator, ImagePlacement, ImageRepository, Point, Scan,
    SourceImage,
};
use stitch_imaging::{BilinearCompositor, FileImageRepository};
use stitch_vision::{PatchAligner, RansacHomographyEstimator, RatioMatcher, SiftExtractor};

/// The stitcher with the adapters of the app.
pub fn stitcher() -> StitchService {
    stitcher_with(RatioMatcher)
}

pub fn stitcher_with(matcher: impl FeatureMatcher + 'static) -> StitchService {
    StitchService::new(
        RegistrationService::new(
            FeatureService::new(
                Arc::new(SiftExtractor::default()),
                Arc::new(matcher),
                Arc::new(RansacHomographyEstimator::default()),
            ),
            FilmService::new(Arc::new(PatchAligner)),
        ),
        Arc::new(BilinearCompositor),
        Arc::new(SystemClock),
    )
}

pub fn load(paths: &[impl AsRef<Path>]) -> Vec<SourceImage> {
    let repository = FileImageRepository::default();
    paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let loaded = repository.load(&ImageLocator::from(path.as_ref())).unwrap();
            SourceImage {
                id: ImageId(index as u64 + 1),
                name: loaded.name,
                locator: loaded.locator,
                scan: Scan::decoded(loaded.image),
                thumbnail: Arc::new(loaded.thumbnail),
                jpeg_quality: loaded.jpeg_quality,
            }
        })
        .collect()
}

/// Where the panorama shows a point of a scan of `size`.
pub fn to_canvas(placement: &ImagePlacement, point: Point, size: (u32, u32)) -> Option<Point> {
    let straight = placement.lens.straighten(point, size.0, size.1)?;
    placement.homography.transform(straight)
}

/// The point of a scan of `size` that the panorama shows at `point`.
pub fn from_canvas(placement: &ImagePlacement, point: Point, size: (u32, u32)) -> Option<Point> {
    let straight = placement.homography.inverse()?.transform(point)?;
    placement.lens.bend(straight, size.0, size.1)
}
