//! Use case: register up to sixteen images and composite a panorama.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use stitch_domain::{
    Clock, ColorCurve, Compositor, CoreError, CoreResult, Homography, ImagePlacement,
    LensDistortion, ProgressSink, RgbaImage, SourceImage, StitchDiagnostics, StitchOptions,
    StitchProgress, StitchResult, StitchStage, WarpOptions, MAX_PANORAMA_FRAMES,
};

use crate::canvas::plan_canvas;
use crate::color::calibrate_color_curves;
use crate::config::StitchingConfig;
use crate::frames::{decode_frames, StitchFrame};
use crate::registration::{Registration, RegistrationService};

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

/// The stitching pipeline: decode, register, match the colors and blend.
///
/// The service is cheap to clone (all collaborators are `Arc`s) so it can be
/// moved into a background worker by a UI adapter.
#[derive(Clone)]
pub struct StitchService {
    registration: RegistrationService,
    compositor: Arc<dyn Compositor>,
    clock: Arc<dyn Clock>,
}

impl StitchService {
    pub fn new(
        registration: RegistrationService,
        compositor: Arc<dyn Compositor>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            registration,
            compositor,
            clock,
        }
    }

    /// Applies from the next stitch.
    pub fn configure(&mut self, config: StitchingConfig) {
        self.registration.configure(config);
    }

    /// Runs the pipeline after applying a clockwise rotation to each source.
    ///
    /// `rotations[i]` is in degrees and may be empty when no image rotates.
    ///
    /// `manual[i]` maps the rotated image `i` into the reference frame of
    /// image 0, and may be empty too. Automatic registration comes first. A
    /// manual placement is used only when no pair gives an acceptable
    /// homography, and only as a start: the film in the overlap then moves
    /// the frame to its exact place. A frame without detail in its overlap
    /// stays where the user placed it.
    pub fn stitch(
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
                    lens: LensDistortion::NONE,
                    color: ColorCurve::identity(),
                }],
                diagnostics: StitchDiagnostics {
                    features_per_image: vec![0],
                    pairs: Vec::new(),
                    duration_ms: self.clock.now_ms().saturating_sub(started) as u128,
                    output_width: images[0].width(),
                    output_height: images[0].height(),
                    output_scale: 1.0,
                    placed_by_hand: Vec::new(),
                },
            });
        }

        let registration = self
            .registration
            .register(images, manual, &options, progress)?;
        let colors = if options.normalize_colors {
            calibrate_registered_colors(images, &registration)
        } else {
            vec![ColorCurve::identity(); images.len()]
        };

        let mut plan = plan_canvas(
            images,
            &registration.transforms,
            registration.lens,
            &options,
        )?;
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
                lens: layer.lens,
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
                features_per_image: registration.features_per_image,
                pairs: registration.pairs,
                duration_ms: self.clock.now_ms().saturating_sub(started) as u128,
                output_width: plan.width,
                output_height: plan.height,
                output_scale: plan.scale,
                placed_by_hand: registration.placed_by_hand,
            },
        })
    }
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
    registration: &Registration,
) -> Vec<ColorCurve> {
    let transforms = &registration.transforms;
    let overlaps: Vec<_> = registration
        .links
        .iter()
        .filter_map(|link| {
            let to_target = transforms[link.target].inverse()?;
            let query_to_target = to_target.then(&transforms[link.query]);
            Some((link.query, link.target, query_to_target))
        })
        .collect();
    let images: Vec<&RgbaImage> = images.iter().map(|frame| frame.image.as_ref()).collect();
    calibrate_color_curves(&images, &overlaps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::FeatureService;
    use crate::film::FilmService;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use stitch_domain::{
        Descriptor, Feature, FeatureExtractor, FeatureMatch, FeatureMatcher, FeatureSet, GrayImage,
        HomographyEstimate, HomographyEstimator, ImageId, Keypoint, OverlapAligner, OverlapFit,
        Point, Reach, Scan, WarpLayer,
    };

    /// A roll the doubles can see through. The gray level of a frame names
    /// it, `positions` is where each frame truly lies, and `overlaps` holds the
    /// matches two frames share under the strict and the relaxed ratio.
    #[derive(Default)]
    struct Scene {
        positions: Vec<(f64, f64)>,
        overlaps: HashMap<(u64, u64), (usize, usize)>,
        /// Frames whose shared film shows how they line up.
        films: Vec<(u64, u64)>,
        /// Bend of the lens at the long edge of the frames.
        bend: f64,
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
                descriptor: Descriptor::from_array([0.1; 128]),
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

    /// Finds the true offset between two frames that `films` lists.
    struct SceneAligner(Arc<Scene>);

    impl OverlapAligner for SceneAligner {
        fn align(
            &self,
            query: &GrayImage,
            target_image: &GrayImage,
            _rough: &Homography,
            _reach: Reach,
        ) -> Option<OverlapFit> {
            let id = |image: &GrayImage| {
                ((image.data()[0] * 255.0).round() as u64 - FRAME_LEVEL) / LEVEL_STEP
            };
            let (query, target) = (id(query), id(target_image));
            if !self.0.films.contains(&(query, target)) {
                return None;
            }
            let (from, to) = (self.0.position(query), self.0.position(target));
            let homography = Homography::translation(from.0 - to.0, from.1 - to.1);
            let size = (target_image.width(), target_image.height());
            let lens = LensDistortion {
                curvature: self.0.bend / (f64::from(size.0) / 2.0).powi(2),
            };
            let bent = |point| lens.bend(point, size.0, size.1);
            let points = (0..40)
                .map(|index| Point::new((index % 8) as f64 * 9.0, (index / 8) as f64 * 11.0))
                .map(|point| Some((bent(point)?, bent(homography.transform(point)?)?)))
                .collect::<Option<_>>()?;
            Some(OverlapFit { homography, points })
        }
    }

    struct BlankCompositor;

    impl Compositor for BlankCompositor {
        fn composite(&self, _layers: &[WarpLayer], options: &WarpOptions) -> CoreResult<RgbaImage> {
            Ok(RgbaImage::from_fn(
                options.canvas_width,
                options.canvas_height,
                |_, _| [0, 0, 0, 255],
            ))
        }
    }

    fn service(scene: Scene) -> StitchService {
        let scene = Arc::new(scene);
        StitchService::new(
            RegistrationService::new(
                FeatureService::new(
                    Arc::new(SceneExtractor),
                    Arc::new(SceneMatcher(scene.clone())),
                    Arc::new(SceneEstimator(scene.clone())),
                ),
                FilmService::new(Arc::new(SceneAligner(scene))),
            ),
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
                    scan: Scan::decoded(RgbaImage::from_fn(width, height, |_, _| {
                        [level, level, level, 255]
                    })),
                    thumbnail: Arc::new(RgbaImage::from_fn(2, 1, |_, _| [0, 0, 0, 255])),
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
                &[],
                &[],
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
            .stitch(&frames(3, 200, 100), &[], &[], &options, &|_| {})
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
            .stitch(
                &frames(4, 200, 100),
                &[],
                &[],
                &StitchOptions::default(),
                &|_| {},
            )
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
            .stitch(
                &frames(4, 200, 100),
                &[],
                &[],
                &StitchOptions::default(),
                &|_| {},
            )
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
            .stitch(
                &frames(4, 200, 100),
                &[],
                &[],
                &StitchOptions::default(),
                &|_| {},
            )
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
            .stitch(&images, &[], &[], &options, &|_| {})
            .unwrap_err();
        assert!(matches!(error, CoreError::NotEnoughOverlap(name) if name == "frame-2"));

        let rough = [None, Some(Homography::translation(140.0, 5.0))];
        let result = service(scene)
            .stitch(&images, &[], &rough, &options, &|_| {})
            .unwrap();
        assert_eq!(origins(&result), [(0.0, 0.0), (140.0, 5.0)]);
        assert_eq!(pairs(&result), [(2, 1, 12, 9, false, false)]);
        assert_eq!(result.diagnostics.placed_by_hand, [ImageId(2)]);
    }

    #[test]
    fn the_film_moves_a_rough_placement_to_its_exact_place() {
        let mut scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0)]);
        scene.films = vec![(2, 1)];
        let rough = [None, Some(Homography::translation(140.0, 5.0))];
        let result = service(scene)
            .stitch(
                &frames(2, 200, 100),
                &[],
                &rough,
                &StitchOptions::default(),
                &|_| {},
            )
            .unwrap();
        let origin = origins(&result)[1];
        assert!((origin.0 - 150.0).abs() < 1e-3 && origin.1.abs() < 1e-3);
        assert_eq!(pairs(&result), [(2, 1, 40, 40, true, true)]);
        assert!(result.diagnostics.placed_by_hand.is_empty());
        assert!(
            !result.placements[1].color.is_identity(),
            "a frame placed by hand is calibrated too"
        );
    }

    #[test]
    fn frames_registered_to_a_rough_frame_move_along() {
        let mut scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0), (300.0, 0.0)]).overlap(3, 2, 40, 40);
        scene.films = vec![(2, 1)];
        let rough = [None, Some(Homography::translation(140.0, 5.0)), None];
        let result = service(scene)
            .stitch(
                &frames(3, 200, 100),
                &[],
                &rough,
                &StitchOptions::default(),
                &|_| {},
            )
            .unwrap();
        for (origin, x) in origins(&result).into_iter().zip([0.0, 150.0, 300.0]) {
            assert!((origin.0 - x).abs() < 1e-2 && origin.1.abs() < 1e-2);
        }
        assert!(result.diagnostics.placed_by_hand.is_empty());
    }

    #[test]
    fn a_match_with_a_later_frame_does_not_anchor_a_rough_frame() {
        let scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0), (300.0, 0.0)]).overlap(3, 2, 40, 40);
        let rough = [None, Some(Homography::translation(140.0, 5.0)), None];
        let result = service(scene)
            .stitch(
                &frames(3, 200, 100),
                &[],
                &rough,
                &StitchOptions::default(),
                &|_| {},
            )
            .unwrap();
        assert_eq!(result.diagnostics.placed_by_hand, [ImageId(2)]);
    }

    #[test]
    fn matched_frames_line_up_on_their_film_too() {
        let mut scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0), (300.0, 0.0)])
            .overlap(2, 1, 40, 40)
            .overlap(3, 2, 40, 40);
        scene.films = vec![(2, 1)];
        let result = service(scene)
            .stitch(
                &frames(3, 200, 100),
                &[],
                &[],
                &StitchOptions::default(),
                &|_| {},
            )
            .unwrap();
        let mut found = pairs(&result);
        found.retain(|pair| pair.4);
        found.sort_unstable();
        // The second overlap keeps its matches, as its film shows nothing.
        assert_eq!(
            found,
            [(2, 1, 40, 40, true, true), (3, 2, 40, 30, true, true)]
        );
    }

    #[test]
    fn the_user_can_turn_off_the_film_alignment() {
        let stitch = |config| {
            let mut scene = Scene::new(&[(0.0, 0.0), (150.0, 0.0)]).overlap(2, 1, 40, 40);
            scene.films = vec![(2, 1)];
            scene.bend = 0.02;
            let mut service = service(scene);
            service.configure(config);
            let options = StitchOptions::default();
            service
                .stitch(&frames(2, 200, 100), &[], &[], &options, &|_| {})
                .unwrap()
        };
        let result = stitch(StitchingConfig::default());
        assert!(!result.placements[0].lens.is_none());

        assert_eq!(pairs(&result), [(2, 1, 40, 40, true, true)]);

        let result = stitch(StitchingConfig {
            film_alignment: false,
        });
        assert!(result.placements[0].lens.is_none());
        assert_eq!(pairs(&result), [(2, 1, 40, 30, true, true)]);
    }

    #[test]
    fn few_matches_place_a_frame_only_when_the_film_confirms_them() {
        let stitch = |films: Vec<(u64, u64)>| {
            let mut scene = Scene::new(&[(0.0, 0.0), (150.0, 20.0)]).overlap(2, 1, 0, 5);
            scene.films = films;
            service(scene).stitch(
                &frames(2, 200, 100),
                &[],
                &[],
                &StitchOptions::default(),
                &|_| {},
            )
        };
        let result = stitch(vec![(2, 1)]).unwrap();
        assert_eq!(origins(&result), [(0.0, 0.0), (150.0, 20.0)]);
        assert!(result.diagnostics.placed_by_hand.is_empty());
        assert!(matches!(
            stitch(Vec::new()),
            Err(CoreError::NotEnoughOverlap(_))
        ));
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
            .stitch(&frames(2, 1000, 400), &[], &[], &options, &|_| {})
            .unwrap();
        assert_eq!(origins(&result), [(0.0, 0.0), (600.0, 0.0)]);
        assert_eq!(result.image.width(), 1600);
    }

    #[test]
    fn requests_that_cannot_be_stitched_fail_early() {
        let stitch = |count, rotations: &[f32]| {
            service(Scene::default()).stitch(
                &frames(count, 20, 10),
                rotations,
                &[],
                &StitchOptions::default(),
                &|_| {},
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
            .stitch(&images, &[90.0], &[], &StitchOptions::default(), &|_| {})
            .unwrap();
        assert_eq!((result.image.width(), result.image.height()), (100, 200));
        assert_eq!(result.placements[0].image_id, ImageId(1));
        assert!(result.diagnostics.pairs.is_empty());
        let unturned = service(Scene::default())
            .stitch(&images, &[], &[], &StitchOptions::default(), &|_| {})
            .unwrap();
        assert!(Arc::ptr_eq(
            &unturned.image,
            &images[0].scan.decode().unwrap()
        ));
    }
}
