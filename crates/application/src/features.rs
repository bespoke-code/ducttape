//! Says how two frames lie on each other by the features they share.

use std::sync::Arc;

use stitch_domain::{
    CoreError, CoreResult, FeatureExtractor, FeatureMatch, FeatureMatcher, FeatureSet, Homography,
    HomographyEstimate, HomographyEstimator, PairDiagnostics, Point, ProgressSink, StitchOptions,
    StitchProgress, StitchStage,
};

use crate::bundle::PairLink;
use crate::frames::StitchFrame;

/// How much the match ratio gives way for frames with few matches, and its
/// limit.
const RATIO_SLACK: f32 = 0.1;
const MAX_MATCH_RATIO: f32 = 0.95;
/// A pair with fewer inliers than this many times the minimum is weak.
const WEAK_FACTOR: usize = 2;
/// Matches this close to each other, as a share of the longer side of the
/// frame, speak for the same position. The film search reaches further.
const GUESS_RADIUS: f64 = 0.03;

/// Matches the features of frames. A clone is cheap.
#[derive(Clone)]
pub struct FeatureService {
    extractor: Arc<dyn FeatureExtractor>,
    matcher: Arc<dyn FeatureMatcher>,
    estimator: Arc<dyn HomographyEstimator>,
}

impl FeatureService {
    pub fn new(
        extractor: Arc<dyn FeatureExtractor>,
        matcher: Arc<dyn FeatureMatcher>,
        estimator: Arc<dyn HomographyEstimator>,
    ) -> Self {
        Self {
            extractor,
            matcher,
            estimator,
        }
    }

    pub(crate) fn extract(
        &self,
        images: &[StitchFrame],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<Vec<FrameFeatures>> {
        let mut analyses = Vec::with_capacity(images.len());
        for (index, image) in images.iter().enumerate() {
            progress.report(StitchProgress::new(
                StitchStage::ExtractingFeatures,
                index,
                images.len(),
                format!("Detecting features in {}", image.name),
            ));

            let source = &image.image;
            let resized = source.resized_to_fit(options.max_analysis_dimension);
            let scale_x = resized.width() as f64 / source.width() as f64;
            let scale_y = resized.height() as f64 / source.height() as f64;
            let gray = resized.to_gray();
            drop(resized);
            let mut features = self.extractor.extract(&gray).map_err(|error| {
                CoreError::FeatureExtraction(format!("{}: {error}", image.name))
            })?;

            features
                .features
                .sort_by(|a, b| b.keypoint.response.total_cmp(&a.keypoint.response));
            features.features.truncate(options.max_features);
            features.features.shrink_to_fit();

            analyses.push(FrameFeatures {
                scale_x,
                scale_y,
                features,
            });
        }
        Ok(analyses)
    }

    /// Matches two frames. The link is missing if they share too little.
    pub(crate) fn evaluate(
        &self,
        images: &[StitchFrame],
        frames: &[FrameFeatures],
        query: usize,
        target: usize,
        options: &StitchOptions,
    ) -> (PairDiagnostics, Option<PairLink>) {
        let (from, to) = (&frames[query], &frames[target]);
        let (matches, estimate) = self.estimate(&from.features, &to.features, options);
        let mut diagnostics = PairDiagnostics {
            from: images[query].id,
            to: images[target].id,
            num_matches: matches,
            num_inliers: 0,
            rms_error: 0.0,
            accepted: false,
            used_for_alignment: false,
        };
        let Some(estimate) = estimate else {
            log::debug!(
                "pair {} -> {} rejected: no valid transform",
                images[query].name,
                images[target].name
            );
            return (diagnostics, None);
        };
        diagnostics.num_inliers = estimate.inliers.len();
        diagnostics.rms_error = estimate.rms_error;
        diagnostics.accepted = estimate.inliers.len() >= options.min_inliers;
        let homography = to_original_coordinates(&estimate.homography, from, to);
        let link = homography
            .filter(|_| diagnostics.accepted)
            .map(|homography| PairLink {
                query,
                target,
                homography,
                weight: estimate.inliers.len() as f64 / (1.0 + estimate.rms_error),
                points: Vec::new(),
            });
        (diagnostics, link)
    }

    /// The number of matches and the transform they agree on. A blurred or
    /// low-contrast frame can lose its matches under the strict ratio, so a
    /// weak pair gets a second chance with a relaxed one. Both ratios come from
    /// one neighbour search.
    fn estimate(
        &self,
        query: &FeatureSet,
        target: &FeatureSet,
        options: &StitchOptions,
    ) -> (usize, Option<HomographyEstimate>) {
        let ratios = [options.match_ratio, relaxed_ratio(options)];
        let mut lists = self
            .matcher
            .match_features_with_ratios(query, target, &ratios)
            .into_iter();
        let strict = lists.next().unwrap_or_default();
        let relaxed = lists.next().unwrap_or_default();
        let first = self.fit(query, target, &strict, options);
        let inliers = first.as_ref().map_or(0, |found| found.inliers.len());
        if inliers >= options.min_inliers * WEAK_FACTOR || relaxed.len() <= strict.len() {
            return (strict.len(), first);
        }
        let better = |second: &HomographyEstimate| {
            first.as_ref().is_none_or(|first| {
                (second.inliers.len(), first.rms_error) > (inliers, second.rms_error)
            })
        };
        match self.fit(query, target, &relaxed, options) {
            Some(second) if better(&second) => (relaxed.len(), Some(second)),
            _ => (strict.len(), first),
        }
    }

    fn fit(
        &self,
        query: &FeatureSet,
        target: &FeatureSet,
        matches: &[FeatureMatch],
        options: &StitchOptions,
    ) -> Option<HomographyEstimate> {
        if matches.len() < options.min_inliers {
            return None;
        }
        self.estimator
            .estimate(query, target, matches, options)
            .ok()
    }

    /// Where `query` may lie on `target` when their matches prove nothing. The
    /// frames of a roll are scanned the same way up, so each match stands for a
    /// shift, and the shift that most matches share wins.
    pub(crate) fn guess(
        &self,
        images: &[StitchFrame],
        frames: &[FrameFeatures],
        query: usize,
        target: usize,
        options: &StitchOptions,
    ) -> Option<Homography> {
        let (from, to) = (&frames[query], &frames[target]);
        let ratio = relaxed_ratio(options);
        let shifts: Vec<Point> = self
            .matcher
            .match_features(&from.features, &to.features, ratio)
            .iter()
            .map(|found| {
                let start = from.source_point(found.query_index);
                let end = to.source_point(found.train_index);
                Point::new(end.x - start.x, end.y - start.y)
            })
            .collect();
        let radius = GUESS_RADIUS * f64::from(images[query].width().max(images[query].height()));
        let group = |center: &Point| {
            let near = |shift: &&Point| shift.distance(*center) <= radius;
            shifts.iter().filter(near).count()
        };
        // The first of equally large groups wins.
        let best = shifts.iter().rev().max_by_key(|shift| group(shift))?;
        Some(Homography::translation(best.x, best.y))
    }
}

/// The features of a frame at the size at which it was analyzed.
pub(crate) struct FrameFeatures {
    scale_x: f64,
    scale_y: f64,
    features: FeatureSet,
}

impl FrameFeatures {
    pub(crate) fn len(&self) -> usize {
        self.features.len()
    }

    /// The place of a feature in the coordinates of the source frame.
    fn source_point(&self, feature: usize) -> Point {
        let keypoint = &self.features.features[feature].keypoint;
        Point::new(
            f64::from(keypoint.x) / self.scale_x,
            f64::from(keypoint.y) / self.scale_y,
        )
    }
}

/// The ratio for frames that lose too many matches under the usual one.
fn relaxed_ratio(options: &StitchOptions) -> f32 {
    (options.match_ratio + RATIO_SLACK).min(MAX_MATCH_RATIO)
}

/// Converts an analysis-coordinate transform into source-image coordinates.
fn to_original_coordinates(
    homography: &Homography,
    query: &FrameFeatures,
    target: &FrameFeatures,
) -> Option<Homography> {
    if query.scale_x <= 0.0
        || query.scale_y <= 0.0
        || target.scale_x <= 0.0
        || target.scale_y <= 0.0
    {
        return None;
    }
    let query_scale = Homography::scale(query.scale_x, query.scale_y);
    let target_inverse = Homography::scale(1.0 / target.scale_x, 1.0 / target.scale_y);
    Some(target_inverse.then(homography).then(&query_scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analysis_transforms_scale_back_to_source_pixels() {
        let analysis = |scale_x, scale_y| FrameFeatures {
            scale_x,
            scale_y,
            features: FeatureSet::default(),
        };
        let estimate = Homography::translation(10.0, 4.0);
        let source =
            to_original_coordinates(&estimate, &analysis(0.5, 0.25), &analysis(0.5, 0.25)).unwrap();
        assert_eq!(
            source.transform(Point::new(0.0, 0.0)),
            Some(Point::new(20.0, 16.0))
        );
        let turned =
            to_original_coordinates(&estimate, &analysis(0.5, 0.5), &analysis(0.25, 0.5)).unwrap();
        assert_eq!(
            turned.transform(Point::new(2.0, 0.0)),
            Some(Point::new(44.0, 8.0))
        );
        for (query, target) in [
            ((0.0, 1.0), (1.0, 1.0)),
            ((1.0, 0.0), (1.0, 1.0)),
            ((1.0, 1.0), (0.0, 1.0)),
            ((1.0, 1.0), (1.0, 0.0)),
        ] {
            assert!(to_original_coordinates(
                &estimate,
                &analysis(query.0, query.1),
                &analysis(target.0, target.1)
            )
            .is_none());
        }
    }
}
