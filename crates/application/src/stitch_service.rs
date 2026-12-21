//! Use case: register up to sixteen images and composite a panorama.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use rayon::prelude::*;

use stitch_domain::{
    Clock, ColorCurve, Compositor, CoreError, CoreResult, FeatureExtractor, FeatureMatcher,
    FeatureSet, Homography, HomographyEstimate, HomographyEstimator, ImageId, ImagePlacement,
    PairDiagnostics, Point, ProgressSink, RgbaImage, SourceImage, StitchDiagnostics, StitchOptions,
    StitchProgress, StitchResult, StitchStage, WarpOptions, MAX_PANORAMA_FRAMES,
};

use crate::bundle::{refine_transforms, PairLink};
use crate::canvas::plan_canvas;
use crate::color::calibrate_color_curves;

/// Monotonic implementation of [`Clock`]. Wall-clock time can jump backwards
/// and would corrupt durations, so milliseconds count from the first call.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        static EPOCH: OnceLock<Instant> = OnceLock::new();
        EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
    }
}

/// The registration pipeline.
///
/// The service is cheap to clone (all collaborators are `Arc`s) so it can be
/// moved into a background worker by a UI adapter.
#[derive(Clone)]
pub struct StitchService {
    extractor: Arc<dyn FeatureExtractor>,
    matcher: Arc<dyn FeatureMatcher>,
    estimator: Arc<dyn HomographyEstimator>,
    compositor: Arc<dyn Compositor>,
    clock: Arc<dyn Clock>,
}

impl StitchService {
    pub fn new(
        extractor: Arc<dyn FeatureExtractor>,
        matcher: Arc<dyn FeatureMatcher>,
        estimator: Arc<dyn HomographyEstimator>,
        compositor: Arc<dyn Compositor>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            extractor,
            matcher,
            estimator,
            compositor,
            clock,
        }
    }

    pub fn extractor(&self) -> &Arc<dyn FeatureExtractor> {
        &self.extractor
    }

    pub fn matcher(&self) -> &Arc<dyn FeatureMatcher> {
        &self.matcher
    }

    pub fn estimator(&self) -> &Arc<dyn HomographyEstimator> {
        &self.estimator
    }

    pub fn compositor(&self) -> &Arc<dyn Compositor> {
        &self.compositor
    }

    /// Runs the full pipeline. `progress` may be a closure thanks to the
    /// blanket implementation on [`ProgressSink`].
    pub fn stitch(
        &self,
        images: &[SourceImage],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<StitchResult> {
        self.stitch_with_manual(images, &[], options, progress)
    }

    /// Runs the pipeline with rough placements as a fallback.
    ///
    /// `manual[i]` maps image `i` into the reference frame of image 0. The
    /// service still tries automatic registration first. A manual placement is
    /// used only when no pair produces an acceptable homography, which lets a
    /// user align featureless scans without losing automatic corrections for
    /// the rest.
    pub(crate) fn stitch_with_manual(
        &self,
        images: &[SourceImage],
        manual: &[Option<Homography>],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<StitchResult> {
        self.stitch_with_rotations(images, &[], manual, options, progress)
    }

    /// Runs the pipeline after applying a clockwise rotation to each source.
    ///
    /// `rotations[i]` is in degrees and may be empty when no image rotates.
    /// Manual placements are expressed in the rotated image's coordinates.
    pub fn stitch_with_rotations(
        &self,
        images: &[SourceImage],
        rotations: &[f32],
        manual: &[Option<Homography>],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<StitchResult> {
        if !rotations.is_empty() && rotations.len() != images.len() {
            return Err(CoreError::InvalidImage(
                "every image needs exactly one rotation".to_owned(),
            ));
        }
        if images.len() > MAX_PANORAMA_FRAMES {
            return Err(CoreError::TooManyImages {
                max: MAX_PANORAMA_FRAMES,
            });
        }
        let images = decode_frames(images, rotations)?;
        self.stitch_images(&images, manual, options, progress)
    }

    fn stitch_images(
        &self,
        images: &[StitchFrame],
        manual: &[Option<Homography>],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<StitchResult> {
        if images.is_empty() {
            return Err(CoreError::EmptyRoll);
        }
        if images.len() > MAX_PANORAMA_FRAMES {
            return Err(CoreError::TooManyImages {
                max: MAX_PANORAMA_FRAMES,
            });
        }
        let options = options.clone().sanitized();
        let started = self.clock.now_ms();

        if images.len() == 1 {
            return Ok(StitchResult {
                image: images[0].image.clone(),
                placements: vec![ImagePlacement {
                    image_id: images[0].id,
                    name: images[0].name.clone(),
                    homography: Homography::identity(),
                    color: ColorCurve::identity(),
                }],
                diagnostics: StitchDiagnostics {
                    features_per_image: vec![0],
                    pairs: Vec::new(),
                    duration_ms: self.clock.now_ms().saturating_sub(started) as u128,
                    output_width: images[0].width(),
                    output_height: images[0].height(),
                    output_scale: 1.0,
                },
            });
        }

        let analyses = self.extract_all(images, &options, progress)?;
        let features: Vec<&FeatureSet> =
            analyses.iter().map(|analysis| &analysis.features).collect();

        progress.report(StitchProgress::new(
            StitchStage::EstimatingTransforms,
            0,
            images.len() - 1,
            "Registering images",
        ));

        let (transforms, colors, pairs) =
            self.register(images, &analyses, &features, manual, &options, progress)?;

        let transforms: Vec<Homography> = transforms
            .into_iter()
            .map(|transform| {
                transform
                    .ok_or_else(|| CoreError::Homography("image was not registered".to_owned()))
            })
            .collect::<CoreResult<Vec<_>>>()?;

        let mut plan = plan_canvas(images, &transforms, &options)?;
        for (layer, color) in plan.layers.iter_mut().zip(colors.iter()) {
            layer.color = color.clone();
        }
        progress.report(StitchProgress::new(
            StitchStage::Compositing,
            0,
            1,
            format!("Blending {} x {} canvas", plan.width, plan.height),
        ));

        let warp_options = WarpOptions {
            canvas_width: plan.width,
            canvas_height: plan.height,
            feather_fraction: options.feather_fraction,
        };
        let composited = self.compositor.composite(&plan.layers, &warp_options)?;

        let placements = images
            .iter()
            .zip(plan.layers.iter())
            .map(|(image, layer)| ImagePlacement {
                image_id: image.id,
                name: image.name.clone(),
                homography: layer.homography,
                color: layer.color.clone(),
            })
            .collect();

        progress.report(StitchProgress::new(
            StitchStage::Finished,
            1,
            1,
            "Stitch complete",
        ));

        Ok(StitchResult {
            image: Arc::new(composited),
            placements,
            diagnostics: StitchDiagnostics {
                features_per_image: features.iter().map(|set| set.len()).collect(),
                pairs,
                duration_ms: self.clock.now_ms().saturating_sub(started) as u128,
                output_width: plan.width,
                output_height: plan.height,
                output_scale: plan.scale,
            },
        })
    }

    fn extract_all(
        &self,
        images: &[StitchFrame],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<Vec<AnalysisImage>> {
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

            analyses.push(AnalysisImage {
                scale_x,
                scale_y,
                features,
            });
        }
        Ok(analyses)
    }

    fn register(
        &self,
        images: &[StitchFrame],
        analyses: &[AnalysisImage],
        features: &[&FeatureSet],
        manual: &[Option<Homography>],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<Registration> {
        let mut transforms: Vec<Option<Homography>> = vec![None; images.len()];
        transforms[0] = Some(Homography::identity());
        let mut diagnostics = Vec::new();
        let mut links: Vec<PairLink> = Vec::new();
        let mut evaluated: Vec<(usize, usize)> = Vec::new();

        for index in 1..images.len() {
            progress.report(StitchProgress::new(
                StitchStage::Matching,
                index,
                images.len() - 1,
                format!("Matching {}", images[index].name),
            ));

            let mut candidates = Vec::new();
            candidates.push(index - 1);
            if index > 1 {
                candidates.push(0);
            }
            for candidate in (0..index).rev() {
                if !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }

            // Evaluate the two most likely neighbours first. Only fall back to
            // the remaining previous images if neither produced a transform.
            let primary_count = candidates.len().min(2);
            let mut best: Option<Candidate> = None;
            for (attempt, &target) in candidates.iter().enumerate() {
                evaluated.push(ordered_pair(index, target));
                let evaluation = self.evaluate_pair(
                    index,
                    target,
                    images,
                    analyses,
                    features,
                    options,
                    &mut diagnostics,
                );
                if let Some(candidate) = evaluation {
                    push_link(&mut links, &diagnostics, index, &candidate);
                    if best
                        .as_ref()
                        .map(|current| candidate.inliers > current.inliers)
                        .unwrap_or(true)
                    {
                        best = Some(candidate);
                    }
                }
                if attempt + 1 >= primary_count && best.is_some() {
                    break;
                }
            }

            if let Some(chosen) = best {
                if let Some(diagnostic) = diagnostics.get_mut(chosen.diagnostic_index) {
                    diagnostic.used_for_alignment = true;
                }

                let parent = transforms[chosen.target].as_ref().ok_or_else(|| {
                    CoreError::Homography(format!(
                        "{} was registered before its reference",
                        images[chosen.target].name
                    ))
                })?;
                transforms[index] = Some(parent.then(&chosen.homography));
                continue;
            }

            let placement = manual
                .get(index)
                .copied()
                .flatten()
                .filter(Homography::is_finite)
                .ok_or_else(|| CoreError::NotEnoughOverlap(images[index].name.clone()))?;
            transforms[index] = Some(placement);
        }

        // The tree only evaluates a few neighbours. Every remaining overlap
        // still reaches the compositor, so evaluate the pairs whose canvas
        // bounds intersect and give all of them to the global fit.
        let registered: Vec<Homography> = transforms
            .iter()
            .map(|transform| transform.expect("every image is registered"))
            .collect();
        for first in 0..images.len() {
            for second in (first + 1)..images.len() {
                if evaluated.contains(&ordered_pair(first, second)) {
                    continue;
                }
                if overlap_fraction(
                    &registered[first],
                    &registered[second],
                    &images[first],
                    &images[second],
                ) < 0.02
                {
                    continue;
                }
                evaluated.push(ordered_pair(first, second));
                if let Some(candidate) = self.evaluate_pair(
                    second,
                    first,
                    images,
                    analyses,
                    features,
                    options,
                    &mut diagnostics,
                ) {
                    push_link(&mut links, &diagnostics, second, &candidate);
                }
            }
        }

        let sizes: Vec<(f64, f64)> = images
            .iter()
            .map(|image| (image.width() as f64, image.height() as f64))
            .collect();
        let refined = refine_transforms(&registered, &sizes, &links);
        let transforms: Vec<Option<Homography>> = refined.into_iter().map(Some).collect();

        let colors = if options.normalize_colors {
            calibrate_registered_colors(images, &transforms, &diagnostics)?
        } else {
            vec![ColorCurve::identity(); images.len()]
        };

        Ok((transforms, colors, diagnostics))
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_pair(
        &self,
        query_index: usize,
        target_index: usize,
        images: &[StitchFrame],
        analyses: &[AnalysisImage],
        features: &[&FeatureSet],
        options: &StitchOptions,
        diagnostics: &mut Vec<PairDiagnostics>,
    ) -> Option<Candidate> {
        let query_features = features[query_index];
        let target_features = features[target_index];
        // A blurred or low-contrast frame can lose its matches under the strict
        // ratio. Retry once with a relaxed ratio before declaring no overlap.
        // Both ratios come from one neighbour search.
        let relaxed_ratio = (options.match_ratio + 0.1).min(0.95);
        let ratios: &[f32] = if relaxed_ratio > options.match_ratio {
            &[options.match_ratio, relaxed_ratio]
        } else {
            &[options.match_ratio]
        };
        let mut lists = self
            .matcher
            .match_features_with_ratios(query_features, target_features, ratios)
            .into_iter();
        let mut matches = lists.next().unwrap_or_default();
        let relaxed = lists.next();
        let mut estimate = self.estimate_pair(query_features, target_features, &matches, options);

        let weak = estimate
            .as_ref()
            .map(|estimate| estimate.inliers.len() < options.min_inliers * 2)
            .unwrap_or(true);
        if let Some(relaxed) = relaxed.filter(|_| weak) {
            if relaxed.len() > matches.len() {
                if let Some(relaxed_estimate) =
                    self.estimate_pair(query_features, target_features, &relaxed, options)
                {
                    let better = estimate
                        .as_ref()
                        .map(|current| {
                            relaxed_estimate.inliers.len() > current.inliers.len()
                                || (relaxed_estimate.inliers.len() == current.inliers.len()
                                    && relaxed_estimate.rms_error < current.rms_error)
                        })
                        .unwrap_or(true);
                    if better {
                        matches = relaxed;
                        estimate = Some(relaxed_estimate);
                    }
                }
            }
        }

        let from = images[query_index].id;
        let to = images[target_index].id;
        let mut diagnostic = PairDiagnostics {
            from,
            to,
            num_matches: matches.len(),
            num_inliers: 0,
            rms_error: 0.0,
            accepted: false,
            used_for_alignment: false,
        };

        let estimate = match estimate {
            Some(estimate) => estimate,
            None => {
                log::debug!(
                    "pair {} -> {} rejected: no valid transform",
                    images[query_index].name,
                    images[target_index].name
                );
                diagnostics.push(diagnostic);
                return None;
            }
        };

        diagnostic.num_inliers = estimate.inliers.len();
        diagnostic.rms_error = estimate.rms_error;
        diagnostic.accepted = estimate.inliers.len() >= options.min_inliers;
        let diagnostic_index = diagnostics.len();
        diagnostics.push(diagnostic);

        if estimate.inliers.len() < options.min_inliers {
            return None;
        }

        let homography =
            to_original_coordinates(&estimate, &analyses[query_index], &analyses[target_index])?;

        Some(Candidate {
            target: target_index,
            homography,
            inliers: estimate.inliers.len(),
            diagnostic_index,
        })
    }

    fn estimate_pair(
        &self,
        query: &FeatureSet,
        target: &FeatureSet,
        matches: &[stitch_domain::FeatureMatch],
        options: &StitchOptions,
    ) -> Option<HomographyEstimate> {
        if matches.len() < options.min_inliers {
            return None;
        }
        self.estimator
            .estimate(query, target, matches, options)
            .ok()
    }
}

struct AnalysisImage {
    scale_x: f64,
    scale_y: f64,
    features: FeatureSet,
}

/// A frame decoded for one stitch and turned by its rotation. The full
/// pixels live only while the stitch runs.
#[derive(Clone, Debug)]
pub struct StitchFrame {
    pub id: ImageId,
    pub name: String,
    pub image: Arc<RgbaImage>,
}

impl StitchFrame {
    pub fn width(&self) -> u32 {
        self.image.width()
    }

    pub fn height(&self) -> u32 {
        self.image.height()
    }
}

/// Decodes every frame once for the whole stitch and applies its rotation.
/// Frames kept on disk are read again here, so the decodes run in parallel.
fn decode_frames(images: &[SourceImage], rotations: &[f32]) -> CoreResult<Vec<StitchFrame>> {
    images
        .par_iter()
        .enumerate()
        .map(|(index, image)| {
            let degrees = rotations.get(index).copied().unwrap_or(0.0);
            let decoded = image.scan.decode()?;
            Ok(StitchFrame {
                id: image.id,
                name: image.name.clone(),
                image: if stitch_domain::rotation_is_identity(degrees) {
                    decoded
                } else {
                    Arc::new(decoded.rotated(degrees))
                },
            })
        })
        .collect()
}

/// Per-image transforms, color curves and pair diagnostics.
type Registration = (
    Vec<Option<Homography>>,
    Vec<ColorCurve>,
    Vec<PairDiagnostics>,
);

struct Candidate {
    target: usize,
    homography: Homography,
    inliers: usize,
    diagnostic_index: usize,
}

/// Calibrates all images at once from every accepted overlap. Pair
/// transforms come from the final canvas transforms so the calibration
/// matches what the compositor actually blends.
///
/// The registration tree alone is a chain: a calibration fitted only along it
/// drifts at the far end, and two frames that overlap directly but sit far
/// apart in the chain then blend with a visible step. The long-range pairs
/// close those loops. The gain prior and the outlier limit in the curve fit
/// keep a vignetted corner overlap from bending a whole frame.
fn calibrate_registered_colors(
    images: &[StitchFrame],
    transforms: &[Option<Homography>],
    diagnostics: &[PairDiagnostics],
) -> CoreResult<Vec<ColorCurve>> {
    let mut overlaps = Vec::new();
    for pair in diagnostics.iter().filter(|pair| pair.accepted) {
        let Some(query) = image_index(images, pair.from) else {
            continue;
        };
        let Some(target) = image_index(images, pair.to) else {
            continue;
        };
        let (Some(query_transform), Some(target_transform)) =
            (transforms[query].as_ref(), transforms[target].as_ref())
        else {
            continue;
        };
        let Some(target_inverse) = target_transform.inverse() else {
            continue;
        };
        overlaps.push((query, target, target_inverse.then(query_transform)));
    }

    let images: Vec<&RgbaImage> = images.iter().map(|frame| frame.image.as_ref()).collect();
    Ok(calibrate_color_curves(&images, &overlaps))
}

fn image_index(images: &[StitchFrame], id: ImageId) -> Option<usize> {
    images.iter().position(|image| image.id == id)
}

fn ordered_pair(a: usize, b: usize) -> (usize, usize) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

fn push_link(
    links: &mut Vec<PairLink>,
    diagnostics: &[PairDiagnostics],
    query: usize,
    candidate: &Candidate,
) {
    let rms = diagnostics
        .get(candidate.diagnostic_index)
        .map(|pair| pair.rms_error)
        .unwrap_or(0.0);
    links.push(PairLink {
        query,
        target: candidate.target,
        homography: candidate.homography,
        weight: candidate.inliers as f64 / (1.0 + rms),
    });
}

fn overlap_fraction(
    first: &Homography,
    second: &Homography,
    first_image: &StitchFrame,
    second_image: &StitchFrame,
) -> f64 {
    let (Some(first_corners), Some(second_corners)) = (
        first.project_corners(first_image.width(), first_image.height()),
        second.project_corners(second_image.width(), second_image.height()),
    ) else {
        return 0.0;
    };
    let first_box = bounds(&first_corners);
    let second_box = bounds(&second_corners);
    let width = (first_box.2.min(second_box.2) - first_box.0.max(second_box.0)).max(0.0);
    let height = (first_box.3.min(second_box.3) - first_box.1.max(second_box.1)).max(0.0);
    let intersection = width * height;
    let first_area = (first_box.2 - first_box.0) * (first_box.3 - first_box.1);
    let second_area = (second_box.2 - second_box.0) * (second_box.3 - second_box.1);
    let smaller = first_area.min(second_area);
    if smaller <= 0.0 {
        0.0
    } else {
        intersection / smaller
    }
}

fn bounds(corners: &[Point; 4]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    for point in corners {
        min_x = min_x.min(point.x);
        min_y = min_y.min(point.y);
        max_x = max_x.max(point.x);
        max_y = max_y.max(point.y);
    }
    (min_x, min_y, max_x, max_y)
}

/// Converts an analysis-coordinate transform into source-image coordinates.
fn to_original_coordinates(
    estimate: &HomographyEstimate,
    query: &AnalysisImage,
    target: &AnalysisImage,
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
    Some(target_inverse.then(&estimate.homography).then(&query_scale))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use stitch_domain::{
        Descriptor, Feature, FeatureMatch, GrayImage, Keypoint, NoProgress, Scan, WarpLayer,
    };

    /// A roll the doubles can see through. The gray level of a frame names
    /// it, `positions` is where each frame truly lies, and `overlaps` holds the
    /// matches two frames share under the strict and the relaxed ratio.
    #[derive(Default)]
    struct Scene {
        positions: Vec<(f64, f64)>,
        overlaps: HashMap<(u64, u64), (usize, usize)>,
        /// Analysis pixels per source pixel.
        analysis_scale: f64,
    }

    impl Scene {
        fn new(positions: &[(f64, f64)]) -> Self {
            Self {
                positions: positions.to_vec(),
                analysis_scale: 1.0,
                ..Self::default()
            }
        }

        fn overlap(mut self, query: u64, target: u64, strict: usize, relaxed: usize) -> Self {
            self.overlaps.insert((query, target), (strict, relaxed));
            self.overlaps.insert((target, query), (strict, relaxed));
            self
        }

        fn position(&self, id: u64) -> (f64, f64) {
            self.positions[id as usize - 1]
        }
    }

    const FRAME_LEVEL: u64 = 100;
    const LEVEL_STEP: u64 = 8;

    fn frame_id(features: &FeatureSet) -> u64 {
        features.features[0].keypoint.response as u64
    }

    struct SceneExtractor;

    impl FeatureExtractor for SceneExtractor {
        fn extract(&self, image: &GrayImage) -> CoreResult<FeatureSet> {
            let level = (image.data()[0] * 255.0).round() as u64;
            let id = (level - FRAME_LEVEL) / LEVEL_STEP;
            let feature = |index: usize| Feature {
                keypoint: Keypoint {
                    x: index as f32,
                    y: 0.0,
                    scale: 2.0,
                    orientation: 0.0,
                    response: id as f32,
                },
                descriptor: Descriptor::from_slice(&[0.1; 128]).unwrap(),
            };
            Ok(FeatureSet::new((0..100).map(feature).collect()))
        }
    }

    struct SceneMatcher(Arc<Scene>);

    impl FeatureMatcher for SceneMatcher {
        fn match_features(
            &self,
            query: &FeatureSet,
            train: &FeatureSet,
            ratio: f32,
        ) -> Vec<FeatureMatch> {
            let pair = (frame_id(query), frame_id(train));
            let (strict, relaxed) = self.0.overlaps.get(&pair).copied().unwrap_or_default();
            let count = if ratio > StitchOptions::default().match_ratio {
                relaxed
            } else {
                strict
            };
            (0..count)
                .map(|index| FeatureMatch::new(index, index, 0.1))
                .collect()
        }
    }

    /// Finds the true offset between two frames, with three of every four
    /// matches as inliers.
    struct SceneEstimator(Arc<Scene>);

    impl HomographyEstimator for SceneEstimator {
        fn estimate(
            &self,
            query: &FeatureSet,
            train: &FeatureSet,
            matches: &[FeatureMatch],
            _options: &StitchOptions,
        ) -> CoreResult<HomographyEstimate> {
            let (from, to) = (
                self.0.position(frame_id(query)),
                self.0.position(frame_id(train)),
            );
            let scale = self.0.analysis_scale;
            Ok(HomographyEstimate {
                homography: Homography::translation(
                    (from.0 - to.0) * scale,
                    (from.1 - to.1) * scale,
                ),
                inliers: (0..matches.len() * 3 / 4).collect(),
                rms_error: 0.5,
                num_matches: matches.len(),
            })
        }
    }

    struct BlankCompositor;

    impl Compositor for BlankCompositor {
        fn composite(&self, _layers: &[WarpLayer], options: &WarpOptions) -> CoreResult<RgbaImage> {
            Ok(RgbaImage::filled(
                options.canvas_width,
                options.canvas_height,
                [0, 0, 0, 255],
            ))
        }
    }

    fn service(scene: Scene) -> StitchService {
        let scene = Arc::new(scene);
        StitchService::new(
            Arc::new(SceneExtractor),
            Arc::new(SceneMatcher(scene.clone())),
            Arc::new(SceneEstimator(scene)),
            Arc::new(BlankCompositor),
            Arc::new(SystemClock),
        )
    }

    fn frames(count: u64, width: u32, height: u32) -> Vec<SourceImage> {
        (1..=count)
            .map(|id| {
                let level = (FRAME_LEVEL + id * LEVEL_STEP) as u8;
                SourceImage {
                    id: ImageId(id),
                    name: format!("frame-{id}"),
                    locator: stitch_domain::ImageLocator::new(format!("frame-{id}")),
                    scan: Scan::decoded(RgbaImage::filled(
                        width,
                        height,
                        [level, level, level, 255],
                    )),
                    thumbnail: Arc::new(RgbaImage::filled(2, 1, [0, 0, 0, 255])),
                    jpeg_quality: None,
                }
            })
            .collect()
    }

    /// `(from, to, matches, inliers, accepted, used)` of every evaluated pair.
    fn pairs(result: &StitchResult) -> Vec<(u64, u64, usize, usize, bool, bool)> {
        let pairs = &result.diagnostics.pairs;
        pairs
            .iter()
            .map(|pair| {
                let (from, to) = (pair.from.0, pair.to.0);
                (
                    from,
                    to,
                    pair.num_matches,
                    pair.num_inliers,
                    pair.accepted,
                    pair.used_for_alignment,
                )
            })
            .collect()
    }

    fn origins(result: &StitchResult) -> Vec<(f64, f64)> {
        result
            .placements
            .iter()
            .map(|placement| {
                let origin = placement
                    .homography
                    .transform(Point::new(0.0, 0.0))
                    .unwrap();
                (
                    (origin.x * 1e6).round() / 1e6,
                    (origin.y * 1e6).round() / 1e6,
                )
            })
            .collect()
    }

    #[test]
    fn a_row_of_frames_lands_where_each_frame_lies() {
        let scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0), (300.0, 10.0)])
            .overlap(2, 1, 40, 40)
            .overlap(3, 2, 32, 32);
        let stages = Mutex::new(Vec::new());
        let result = service(scene)
            .stitch(
                &frames(3, 200, 100),
                &StitchOptions::default(),
                &|progress: StitchProgress| {
                    stages
                        .lock()
                        .unwrap()
                        .push((progress.stage, progress.current, progress.total));
                },
            )
            .unwrap();

        assert_eq!(origins(&result), [(0.0, 0.0), (150.0, 0.0), (300.0, 10.0)]);
        assert_eq!((result.image.width(), result.image.height()), (500, 110));
        assert_eq!(
            (
                result.diagnostics.output_width,
                result.diagnostics.output_scale
            ),
            (500, 1.0)
        );
        assert_eq!(result.diagnostics.features_per_image, [100, 100, 100]);
        assert_eq!(
            pairs(&result),
            [
                (2, 1, 40, 30, true, true),
                (3, 2, 32, 24, true, true),
                (3, 1, 0, 0, false, false)
            ]
        );
        use StitchStage::*;
        assert_eq!(
            *stages.lock().unwrap(),
            [
                (ExtractingFeatures, 0, Some(3)),
                (ExtractingFeatures, 1, Some(3)),
                (ExtractingFeatures, 2, Some(3)),
                (EstimatingTransforms, 0, Some(2)),
                (Matching, 1, Some(2)),
                (Matching, 2, Some(2)),
                (Compositing, 0, Some(1)),
                (Finished, 1, Some(1)),
            ]
        );
        assert!(result.placements[0].color.is_identity());
        assert!(
            !result.placements[1].color.is_identity(),
            "brighter frames are calibrated"
        );
    }

    #[test]
    fn a_frame_aligns_to_the_reference_with_most_inliers() {
        let scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0), (100.0, 0.0)])
            .overlap(2, 1, 40, 40)
            .overlap(3, 2, 20, 20)
            .overlap(3, 1, 48, 48);
        let options = StitchOptions {
            normalize_colors: false,
            ..StitchOptions::default()
        };
        let result = service(scene)
            .stitch(&frames(3, 200, 100), &options, &NoProgress)
            .unwrap();
        assert_eq!(
            pairs(&result),
            [
                (2, 1, 40, 30, true, true),
                (3, 2, 20, 15, true, false),
                (3, 1, 48, 36, true, true)
            ]
        );
        assert!(result
            .placements
            .iter()
            .all(|placement| placement.color.is_identity()));
    }

    #[test]
    fn older_frames_are_tried_when_both_neighbours_fail() {
        let scene = Scene::new(&[(0.0, 0.0), (100.0, 0.0), (200.0, 0.0), (250.0, 0.0)])
            .overlap(2, 1, 40, 40)
            .overlap(3, 2, 40, 40)
            .overlap(4, 2, 40, 40);
        let result = service(scene)
            .stitch(&frames(4, 200, 100), &StitchOptions::default(), &NoProgress)
            .unwrap();
        assert_eq!(origins(&result)[3], (250.0, 0.0));
        let used: Vec<_> = pairs(&result)
            .into_iter()
            .filter(|pair| pair.5)
            .map(|pair| (pair.0, pair.1))
            .collect();
        assert_eq!(used, [(2, 1), (3, 2), (4, 2)]);
    }

    #[test]
    fn overlaps_outside_the_registration_tree_join_the_fit() {
        let scene = Scene::new(&[(0.0, 0.0), (100.0, 0.0), (200.0, 0.0), (250.0, 0.0)])
            .overlap(2, 1, 40, 40)
            .overlap(3, 2, 40, 40)
            .overlap(4, 3, 40, 40)
            .overlap(4, 2, 28, 28);
        let result = service(scene)
            .stitch(&frames(4, 200, 100), &StitchOptions::default(), &NoProgress)
            .unwrap();
        assert_eq!(
            pairs(&result),
            [
                (2, 1, 40, 30, true, true),
                (3, 2, 40, 30, true, true),
                (3, 1, 0, 0, false, false),
                (4, 3, 40, 30, true, true),
                (4, 1, 0, 0, false, false),
                (4, 2, 28, 21, true, false),
            ]
        );
    }

    #[test]
    fn weak_pairs_retry_with_the_relaxed_ratio() {
        let scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0), (300.0, 0.0), (450.0, 0.0)])
            .overlap(2, 1, 20, 40)
            .overlap(3, 2, 40, 80)
            .overlap(4, 3, 20, 16);
        let result = service(scene)
            .stitch(&frames(4, 200, 100), &StitchOptions::default(), &NoProgress)
            .unwrap();
        let used: Vec<_> = pairs(&result)
            .into_iter()
            .filter(|pair| pair.5)
            .map(|pair| pair.2)
            .collect();
        assert_eq!(
            used,
            [40, 40, 20],
            "only a weak pair takes more relaxed matches"
        );
        assert_eq!(origins(&result)[3], (450.0, 0.0));
    }

    #[test]
    fn a_frame_without_overlap_needs_a_rough_placement() {
        let scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0)]).overlap(2, 1, 12, 12);
        let images = frames(2, 200, 100);
        let options = StitchOptions::default();
        let error = service(Scene::new(&[(0.0, 0.0), (150.0, 0.0)]).overlap(2, 1, 12, 12))
            .stitch(&images, &options, &NoProgress)
            .unwrap_err();
        assert!(matches!(error, CoreError::NotEnoughOverlap(name) if name == "frame-2"));

        let rough = [None, Some(Homography::translation(140.0, 5.0))];
        let result = service(scene)
            .stitch_with_manual(&images, &rough, &options, &NoProgress)
            .unwrap();
        assert_eq!(origins(&result), [(0.0, 0.0), (140.0, 5.0)]);
        assert_eq!(pairs(&result), [(2, 1, 12, 9, false, false)]);
    }

    #[test]
    fn transforms_found_at_analysis_size_place_full_size_frames() {
        let mut scene = Scene::new(&[(0.0, 0.0), (600.0, 0.0)]).overlap(2, 1, 40, 40);
        scene.analysis_scale = 0.5;
        let options = StitchOptions {
            max_analysis_dimension: 500,
            ..StitchOptions::default()
        };
        let result = service(scene)
            .stitch(&frames(2, 1000, 400), &options, &NoProgress)
            .unwrap();
        assert_eq!(origins(&result), [(0.0, 0.0), (600.0, 0.0)]);
        assert_eq!(result.image.width(), 1600);
    }

    #[test]
    fn requests_that_cannot_be_stitched_fail_early() {
        let stitch = |count, rotations: &[f32]| {
            service(Scene::default()).stitch_with_rotations(
                &frames(count, 20, 10),
                rotations,
                &[],
                &StitchOptions::default(),
                &NoProgress,
            )
        };
        assert!(matches!(
            stitch(2, &[90.0]),
            Err(CoreError::InvalidImage(_))
        ));
        let too_many = MAX_PANORAMA_FRAMES as u64 + 1;
        assert!(matches!(
            stitch(too_many, &[]),
            Err(CoreError::TooManyImages { .. })
        ));
        assert!(stitch(MAX_PANORAMA_FRAMES as u64, &[])
            .is_err_and(|error| !matches!(error, CoreError::TooManyImages { .. })));
    }

    #[test]
    fn a_single_frame_comes_back_turned_by_its_rotation() {
        let images = frames(1, 200, 100);
        let result = service(Scene::default())
            .stitch_with_rotations(
                &images,
                &[90.0],
                &[],
                &StitchOptions::default(),
                &NoProgress,
            )
            .unwrap();
        assert_eq!((result.image.width(), result.image.height()), (100, 200));
        assert_eq!(result.placements[0].image_id, ImageId(1));
        assert!(result.diagnostics.pairs.is_empty());
        let unturned = service(Scene::default())
            .stitch(&images, &StitchOptions::default(), &NoProgress)
            .unwrap();
        assert!(Arc::ptr_eq(
            &unturned.image,
            &images[0].scan.decode().unwrap()
        ));
    }

    #[test]
    fn overlap_is_measured_against_the_smaller_frame() {
        let frame = |id, width, height| StitchFrame {
            id: ImageId(id),
            name: String::new(),
            image: Arc::new(RgbaImage::filled(width, height, [0; 4])),
        };
        let (wide, small) = (frame(1, 201, 101), frame(2, 51, 51));
        let identity = Homography::identity();
        let at = |x, y| Homography::translation(x, y);
        assert_eq!(
            overlap_fraction(&identity, &at(100.0, 0.0), &wide, &wide),
            0.5
        );
        assert_eq!(
            overlap_fraction(&identity, &at(100.0, 25.0), &wide, &small),
            1.0
        );
        assert_eq!(
            overlap_fraction(&identity, &at(175.0, 75.0), &wide, &small),
            0.25
        );
        assert_eq!(
            overlap_fraction(&identity, &at(-25.0, -25.0), &wide, &small),
            0.25
        );
        assert_eq!(
            overlap_fraction(&identity, &at(300.0, 0.0), &wide, &small),
            0.0
        );
        assert_eq!(
            overlap_fraction(&at(100.0, 25.0), &identity, &small, &wide),
            1.0
        );
        let flat = frame(3, 1, 51);
        assert_eq!(overlap_fraction(&identity, &identity, &wide, &flat), 0.0);
        let horizon = Homography::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.02, 0.0, -1.0]]);
        assert_eq!(overlap_fraction(&identity, &horizon, &wide, &small), 0.0);
    }

    #[test]
    fn links_weigh_inliers_against_the_fit_error() {
        let diagnostic = PairDiagnostics {
            from: ImageId(2),
            to: ImageId(1),
            num_matches: 40,
            num_inliers: 30,
            rms_error: 2.0,
            accepted: true,
            used_for_alignment: false,
        };
        let candidate = |diagnostic_index| Candidate {
            target: 0,
            homography: Homography::translation(5.0, 0.0),
            inliers: 30,
            diagnostic_index,
        };
        let mut links = Vec::new();
        push_link(&mut links, &[diagnostic], 1, &candidate(0));
        push_link(&mut links, &[], 1, &candidate(0));
        let weights: Vec<_> = links
            .iter()
            .map(|link| (link.query, link.target, link.weight))
            .collect();
        assert_eq!(weights, [(1, 0, 10.0), (1, 0, 30.0)]);
        assert_eq!((ordered_pair(3, 1), ordered_pair(1, 3)), ((1, 3), (1, 3)));
    }

    #[test]
    fn analysis_transforms_scale_back_to_source_pixels() {
        let analysis = |scale_x, scale_y| AnalysisImage {
            scale_x,
            scale_y,
            features: FeatureSet::default(),
        };
        let estimate = HomographyEstimate {
            homography: Homography::translation(10.0, 4.0),
            inliers: Vec::new(),
            rms_error: 0.0,
            num_matches: 0,
        };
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
