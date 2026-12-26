//! Stitching policies, plans and results.

use std::sync::Arc;

use crate::edit::normalized_rotation;
use crate::geometry::{Homography, LensDistortion, Point};
use crate::ids::ImageId;
use crate::image::RgbaImage;

/// Tunable parameters for the whole registration/compositing pipeline.
#[derive(Clone, Debug, PartialEq)]
pub struct StitchOptions {
    /// Images larger than this are downscaled for *feature detection only*.
    /// Warping always uses the original resolution.
    pub max_analysis_dimension: u32,
    /// Upper limit on retained keypoints per image.
    pub max_features: usize,
    /// Lowe ratio test threshold. Lower is stricter.
    pub match_ratio: f32,
    /// Reprojection threshold for RANSAC, in analysis-image pixels.
    pub ransac_threshold: f64,
    /// Minimum number of geometrically consistent matches for a pair.
    pub min_inliers: usize,
    /// RANSAC iterations.
    pub ransac_iterations: usize,
    /// Hard limit on the output canvas size.
    pub max_canvas_dimension: u32,
    /// Hard limit on output canvas pixels (memory safety).
    pub max_canvas_pixels: u64,
    /// Feather width as a fraction of the shorter image side.
    pub feather_fraction: f32,
    /// Match the color balance of each layer to its reference image.
    pub normalize_colors: bool,
}

impl Default for StitchOptions {
    fn default() -> Self {
        Self {
            max_analysis_dimension: 1280,
            max_features: 3000,
            match_ratio: 0.78,
            ransac_threshold: 4.0,
            min_inliers: 12,
            ransac_iterations: 2500,
            max_canvas_dimension: 12_000,
            max_canvas_pixels: 110_000_000,
            feather_fraction: 0.08,
            normalize_colors: true,
        }
    }
}

impl StitchOptions {
    /// Clamps values into ranges that keep the pipeline well defined.
    pub fn sanitized(mut self) -> Self {
        self.max_analysis_dimension = self.max_analysis_dimension.clamp(320, 4096);
        self.max_features = self.max_features.clamp(100, 8000);
        self.match_ratio = self.match_ratio.clamp(0.5, 0.95);
        self.ransac_threshold = self.ransac_threshold.clamp(0.5, 20.0);
        self.min_inliers = self.min_inliers.clamp(6, 500);
        self.ransac_iterations = self.ransac_iterations.clamp(100, 20_000);
        self.max_canvas_dimension = self.max_canvas_dimension.clamp(512, 16_384);
        self.max_canvas_pixels = self.max_canvas_pixels.clamp(1_000_000, 150_000_000);
        self.feather_fraction = self.feather_fraction.clamp(0.0, 0.5);
        self
    }
}

/// Result of estimating one pairwise transform.
#[derive(Clone, Debug)]
pub struct HomographyEstimate {
    pub homography: Homography,
    /// Indices into the match list that agree with the homography.
    pub inliers: Vec<usize>,
    pub rms_error: f64,
    pub num_matches: usize,
}

/// How far a rough placement can lie from the exact one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Other overlaps already hold both frames in place.
    Near,
    /// The hand of the user or a few matches give the placement.
    Far,
}

/// How two overlapping frames line up, measured on their pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlapFit {
    /// Query coordinates -> target coordinates.
    pub homography: Homography,
    /// The same spots of the film in the query and in the target.
    pub points: Vec<(Point, Point)>,
}

/// One image's placement in the final canvas.
#[derive(Clone, Debug)]
pub struct ImagePlacement {
    pub image_id: ImageId,
    pub name: String,
    /// Maps source image coordinates, straightened by `lens`, into
    /// result-canvas coordinates.
    pub homography: Homography,
    pub lens: LensDistortion,
    /// Tone curve applied to the image before blending.
    pub color: ColorCurve,
}

/// Diagnostics for a candidate registration pair.
#[derive(Clone, Debug)]
pub struct PairDiagnostics {
    pub from: ImageId,
    pub to: ImageId,
    pub num_matches: usize,
    pub num_inliers: usize,
    pub rms_error: f64,
    pub accepted: bool,
    pub used_for_alignment: bool,
}

/// Human-readable pipeline diagnostics shown by the UI.
#[derive(Clone, Debug, Default)]
pub struct StitchDiagnostics {
    pub features_per_image: Vec<usize>,
    pub pairs: Vec<PairDiagnostics>,
    pub duration_ms: u128,
    pub output_width: u32,
    pub output_height: u32,
    pub output_scale: f64,
    /// Frames that stay where the user placed them, because their overlap
    /// shows nothing to line them up with.
    pub placed_by_hand: Vec<ImageId>,
}

/// The stitched panorama.
#[derive(Clone, Debug)]
pub struct StitchResult {
    pub image: Arc<RgbaImage>,
    pub placements: Vec<ImagePlacement>,
    pub diagnostics: StitchDiagnostics,
}

/// Per-channel tone curve that maps a source image toward its reference.
///
/// A single multiplier cannot match two scans whose tone response differs:
/// the required gain depends on the pixel value. A 256-level lookup table per
/// channel captures that value dependence and is cheap to apply per pixel.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorCurve {
    lut: [[u8; 256]; 3],
}

impl Default for ColorCurve {
    fn default() -> Self {
        Self::identity()
    }
}

impl ColorCurve {
    pub fn identity() -> Self {
        let mut lut = [[0u8; 256]; 3];
        for channel in &mut lut {
            for (level, entry) in channel.iter_mut().enumerate() {
                *entry = level as u8;
            }
        }
        Self { lut }
    }

    /// Wraps precomputed lookup tables. Callers are responsible for keeping the
    /// tables monotone and within range.
    pub fn from_lut(lut: [[u8; 256]; 3]) -> Self {
        Self { lut }
    }

    pub fn is_identity(&self) -> bool {
        (0..3).all(|channel| {
            self.lut[channel]
                .iter()
                .enumerate()
                .all(|(level, value)| *value as usize == level)
        })
    }

    pub fn channel(&self, channel: usize) -> &[u8; 256] {
        &self.lut[channel]
    }

    pub fn lut(&self) -> &[[u8; 256]; 3] {
        &self.lut
    }

    /// Returns a curve that applies `self` first and `next` second.
    pub fn then(&self, next: &Self) -> Self {
        let mut lut = [[0u8; 256]; 3];
        for ((out, first), second) in lut.iter_mut().zip(&self.lut).zip(&next.lut) {
            for (entry, &level) in out.iter_mut().zip(first) {
                *entry = second[level as usize];
            }
        }
        Self { lut }
    }

    pub fn map(&self, rgb: [u8; 3]) -> [u8; 3] {
        [
            self.lut[0][rgb[0] as usize],
            self.lut[1][rgb[1] as usize],
            self.lut[2][rgb[2] as usize],
        ]
    }
}

/// A single source layer for the compositor port.
#[derive(Clone, Debug)]
pub struct WarpLayer {
    pub name: String,
    pub image: Arc<RgbaImage>,
    /// Source image coordinates, straightened by `lens` -> canvas coordinates.
    pub homography: Homography,
    pub lens: LensDistortion,
    /// Per-channel tone curve applied before blending.
    pub color: ColorCurve,
}

/// Parameters passed to the compositor. The canvas size and layer transforms
/// have already been planned by the application layer.
#[derive(Clone, Debug)]
pub struct WarpOptions {
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub feather_fraction: f32,
}

/// Stage of a long-running stitch operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StitchStage {
    ExtractingFeatures,
    Matching,
    EstimatingTransforms,
    Compositing,
    Finished,
}

impl StitchStage {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ExtractingFeatures => "Detecting features",
            Self::Matching => "Matching features",
            Self::EstimatingTransforms => "Estimating transforms",
            Self::Compositing => "Blending panorama",
            Self::Finished => "Finished",
        }
    }
}

/// A progress notification emitted by the application layer.
#[derive(Clone, Debug)]
pub struct StitchProgress {
    pub stage: StitchStage,
    /// Zero-based unit within the stage.
    pub current: usize,
    /// Total units in the stage. `None` for indeterminate progress.
    pub total: Option<usize>,
    pub message: String,
}

impl StitchProgress {
    pub fn new(
        stage: StitchStage,
        current: usize,
        total: usize,
        message: impl Into<String>,
    ) -> Self {
        Self {
            stage,
            current,
            total: Some(total),
            message: message.into(),
        }
    }

    pub fn fraction(&self) -> Option<f32> {
        match self.total {
            Some(total) if total > 0 => Some((self.current as f32 / total as f32).clamp(0.0, 1.0)),
            _ => None,
        }
    }
}

/// Where the user puts a frame in Rough Arrange, relative to the first
/// frame of its panorama: the top-left corner of its turned and scaled
/// bounds in pixels of the first frame, a clockwise turn in degrees and a
/// scale of its pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoughPlacement {
    pub x: f32,
    pub y: f32,
    pub rotation: f32,
    pub zoom: f32,
}

impl RoughPlacement {
    /// Width and height of the turned and scaled bounds of a frame of
    /// `size` pixels.
    pub fn bounds(&self, (width, height): (f32, f32)) -> (f32, f32) {
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let width = width * self.zoom;
        let height = height * self.zoom;
        (
            width * cos.abs() + height * sin.abs(),
            width * sin.abs() + height * cos.abs(),
        )
    }

    /// The transform from the pixels of a frame of `size` pixels to the
    /// pixels of the first frame.
    pub fn homography(&self, (width, height): (f32, f32)) -> Homography {
        let rotation = Homography::rotation(f64::from(self.rotation));
        let scale = Homography::scale(f64::from(self.zoom), f64::from(self.zoom));
        let linear = rotation.then(&scale);
        let (min_x, min_y) = top_left(&linear, f64::from(width), f64::from(height));
        Homography::translation(f64::from(self.x) - min_x, f64::from(self.y) - min_y).then(&linear)
    }

    /// The placement that `homography` gives a frame of `size` pixels, or
    /// `None` for an empty frame or a transform without a finite scale.
    pub fn of_homography(homography: &Homography, (width, height): (f32, f32)) -> Option<Self> {
        let width = f64::from(width);
        let height = f64::from(height);
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let corner = |x, y| homography.transform(Point::new(x, y));
        let origin = corner(0.0, 0.0)?;
        let right = corner(width, 0.0)?;
        let bottom = corner(0.0, height)?;
        let opposite = corner(width, height)?;
        let dx = right.x - origin.x;
        let dy = right.y - origin.y;
        let length = (dx * dx + dy * dy).sqrt();
        if !length.is_finite() || length <= 1e-9 {
            return None;
        }
        let zoom = length / width;
        let rotation = normalized_rotation(dy.atan2(dx).to_degrees() as f32);
        let min_x = origin.x.min(right.x).min(bottom.x).min(opposite.x);
        let min_y = origin.y.min(right.y).min(bottom.y).min(opposite.y);
        if !zoom.is_finite() || !min_x.is_finite() || !min_y.is_finite() {
            return None;
        }
        Some(Self {
            x: min_x as f32,
            y: min_y as f32,
            rotation,
            zoom: zoom as f32,
        })
    }
}

/// Top-left corner of the bounds of a `width` × `height` frame under
/// `homography`.
fn top_left(homography: &Homography, width: f64, height: f64) -> (f64, f64) {
    [
        Point::new(0.0, 0.0),
        Point::new(width, 0.0),
        Point::new(width, height),
        Point::new(0.0, height),
    ]
    .into_iter()
    .filter_map(|corner| homography.transform(corner))
    .fold((f64::INFINITY, f64::INFINITY), |(min_x, min_y), point| {
        (min_x.min(point.x), min_y.min(point.y))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A curve that multiplies each channel, up to 255.
    fn gain_curve(gain: [f32; 3]) -> ColorCurve {
        ColorCurve::from_lut(
            gain.map(|gain| std::array::from_fn(|level| (level as f32 * gain).round() as u8)),
        )
    }

    #[test]
    fn color_curve_identity_leaves_levels_unchanged() {
        let curve = ColorCurve::identity();
        assert!(curve.is_identity());
        assert_eq!(curve.map([0, 128, 255]), [0, 128, 255]);
    }

    #[test]
    fn color_curve_gain_saturates_instead_of_wrapping() {
        let curve = gain_curve([2.0, 0.5, 1.0]);
        assert_eq!(curve.map([100, 100, 100]), [200, 50, 100]);
        assert_eq!(curve.map([200, 255, 10]), [255, 128, 10]);
    }

    #[test]
    fn color_curve_composition_applies_in_order() {
        let brighten = gain_curve([1.5, 1.0, 1.0]);
        let darken = gain_curve([0.5, 1.0, 1.0]);
        assert_eq!(brighten.then(&darken).map([100, 100, 100]), [75, 100, 100]);
        assert_eq!(darken.then(&brighten).map([100, 100, 100]), [75, 100, 100]);
    }

    #[test]
    fn sanitize_clamps_extremes() {
        let options = StitchOptions {
            max_analysis_dimension: 1,
            max_features: 0,
            match_ratio: 0.1,
            ransac_threshold: 500.0,
            min_inliers: 0,
            ransac_iterations: 0,
            max_canvas_dimension: 0,
            max_canvas_pixels: 0,
            feather_fraction: 4.0,
            normalize_colors: true,
        }
        .sanitized();
        assert!(options.max_analysis_dimension >= 320);
        assert!(options.max_features >= 100);
        assert!(options.match_ratio >= 0.5);
        assert!(options.max_canvas_dimension >= 512);
        assert!(options.feather_fraction <= 0.5);
    }
}
#[cfg(test)]
mod rough_placement_tests {
    use super::*;

    #[test]
    fn bounds_follow_the_turn_and_the_scale() {
        let placement = |rotation, zoom| RoughPlacement {
            x: 0.0,
            y: 0.0,
            rotation,
            zoom,
        };
        let (width, height) = placement(90.0, 0.5).bounds((100.0, 50.0));
        assert!((width - 25.0).abs() < 1e-4 && height == 50.0);
        let (width, height) = placement(30.0, 1.5).bounds((80.0, 60.0));
        assert!((width - 148.92305).abs() < 1e-4, "{width}");
        assert!((height - 137.94229).abs() < 1e-4, "{height}");
        assert_eq!(placement(0.0, 2.0).bounds((80.0, 60.0)), (160.0, 120.0));
    }

    #[test]
    fn a_placement_puts_its_bounds_at_its_corner() {
        let placement = RoughPlacement {
            x: 30.0,
            y: 40.0,
            rotation: 90.0,
            zoom: 0.5,
        };
        let homography = placement.homography((100.0, 50.0));
        // A quarter turn moves the top-left pixel to the top-right corner
        // of the 25 × 50 bounds.
        assert_eq!(
            homography.transform(Point::new(0.0, 0.0)),
            Some(Point::new(55.0, 40.0))
        );
        let far = homography.transform(Point::new(100.0, 50.0)).unwrap();
        assert!((far.x - 30.0).abs() < 1e-9 && (far.y - 90.0).abs() < 1e-9);
        assert_eq!(
            RoughPlacement {
                x: 5.0,
                y: 6.0,
                rotation: 0.0,
                zoom: 1.0
            }
            .homography((10.0, 10.0)),
            Homography::translation(5.0, 6.0)
        );
    }

    #[test]
    fn a_half_turn_keeps_the_bounds_at_the_corner() {
        let homography = RoughPlacement {
            x: 30.0,
            y: 40.0,
            rotation: 180.0,
            zoom: 2.0,
        }
        .homography((100.0, 50.0));
        let near = homography.transform(Point::new(0.0, 0.0)).unwrap();
        let far = homography.transform(Point::new(100.0, 50.0)).unwrap();
        assert!((near.x - 230.0).abs() < 1e-9 && (near.y - 140.0).abs() < 1e-9);
        assert!((far.x - 30.0).abs() < 1e-9 && (far.y - 40.0).abs() < 1e-9);
    }

    #[test]
    fn a_placement_survives_its_homography() {
        for placement in [
            RoughPlacement {
                x: 30.0,
                y: 40.0,
                rotation: 90.0,
                zoom: 0.5,
            },
            RoughPlacement {
                x: -12.5,
                y: 7.0,
                rotation: 30.0,
                zoom: 1.5,
            },
        ] {
            assert_eq!(
                RoughPlacement::of_homography(&placement.homography((80.0, 60.0)), (80.0, 60.0)),
                Some(placement)
            );
        }
        assert_eq!(
            RoughPlacement::of_homography(&Homography::translation(5.0, 6.0), (10.0, 10.0)),
            Some(RoughPlacement {
                x: 5.0,
                y: 6.0,
                rotation: 0.0,
                zoom: 1.0
            })
        );
        let turned = RoughPlacement::of_homography(&Homography::rotation(-90.0), (10.0, 10.0));
        assert_eq!(turned.map(|placement| placement.rotation), Some(270.0));
    }

    #[test]
    fn no_placement_for_an_empty_frame_or_a_collapsed_transform() {
        let identity = Homography::identity();
        assert_eq!(RoughPlacement::of_homography(&identity, (0.0, 10.0)), None);
        assert_eq!(RoughPlacement::of_homography(&identity, (10.0, 0.0)), None);
        assert_eq!(
            RoughPlacement::of_homography(&Homography::scale(0.0, 1.0), (10.0, 10.0)),
            None
        );
        let infinite = Homography::scale(f64::INFINITY, 1.0);
        assert_eq!(RoughPlacement::of_homography(&infinite, (10.0, 10.0)), None);
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn progress_is_a_clamped_fraction_of_a_known_total() {
        let progress =
            |current, total| StitchProgress::new(StitchStage::Matching, current, total, "");
        assert_eq!(progress(1, 4).fraction(), Some(0.25));
        assert_eq!(progress(6, 4).fraction(), Some(1.0));
        assert_eq!(progress(0, 0).fraction(), None);
        let unknown = StitchProgress {
            total: None,
            ..progress(1, 4)
        };
        assert_eq!(unknown.fraction(), None);
    }

    #[test]
    fn options_are_clamped_into_working_ranges() {
        let low = StitchOptions {
            max_analysis_dimension: 1,
            max_features: 1,
            match_ratio: 0.0,
            ransac_threshold: 0.0,
            min_inliers: 0,
            ransac_iterations: 0,
            max_canvas_dimension: 1,
            max_canvas_pixels: 1,
            feather_fraction: -1.0,
            normalize_colors: false,
        }
        .sanitized();
        assert_eq!(
            (
                low.max_analysis_dimension,
                low.max_features,
                low.min_inliers
            ),
            (320, 100, 6)
        );
        assert_eq!((low.match_ratio, low.ransac_threshold), (0.5, 0.5));
        assert_eq!(
            (
                low.ransac_iterations,
                low.max_canvas_dimension,
                low.max_canvas_pixels
            ),
            (100, 512, 1_000_000)
        );
        assert_eq!(low.feather_fraction, 0.0);
        assert!(!low.normalize_colors);
        let defaults = StitchOptions::default();
        assert_eq!(
            defaults.clone().sanitized().max_features,
            defaults.max_features
        );
    }

    #[test]
    fn a_curve_keeps_the_tables_it_wraps() {
        let mut lut = [[0u8; 256]; 3];
        for (level, value) in lut[1].iter_mut().enumerate() {
            *value = 255 - level as u8;
        }
        let curve = ColorCurve::from_lut(lut);
        assert!(!curve.is_identity());
        assert_eq!(curve.channel(1)[0], 255);
        assert_eq!(curve.channel(1)[255], 0);
        assert_eq!(curve.lut(), &lut);
        assert!(ColorCurve::identity().is_identity());
    }
}
