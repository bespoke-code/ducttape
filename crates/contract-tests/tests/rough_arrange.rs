//! Stitches two real scans of a wall with a clock, by a rough placement. Their contrast is too low for the
//! features alone, but the film grain shows where they line up.

mod common;

use std::path::Path;

use stitch_domain::{
    FeatureMatch, FeatureMatcher, FeatureSet, GrayImage, Homography, ImageId, ImagePlacement,
    LensDistortion, Point, RgbaImage, RoughPlacement, Scan, SourceImage, StitchOptions,
    StitchResult,
};

use stitch_testkit::fixtures::pixel_near;

use common::{from_canvas, load, stitcher, stitcher_with, to_canvas};

/// The clock in the upper scan: left, top and size of a square around it.
const CLOCK: (u32, u32, u32) = (1100, 1690, 250);

fn scans() -> Vec<SourceImage> {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    load(&["example-clock-upper.jpg", "example-clock-lower.jpg"].map(|name| docs.join(name)))
}

/// Finds nothing, so only the hand of the user places the frames.
struct NoMatches;

impl FeatureMatcher for NoMatches {
    fn match_features(&self, _: &FeatureSet, _: &FeatureSet, _: f32) -> Vec<FeatureMatch> {
        Vec::new()
    }
}

fn stitch_by_hand(images: &[SourceImage], rough: Homography) -> StitchResult {
    let manual = [None, Some(rough)];
    stitcher_with(NoMatches)
        .stitch(images, &[], &manual, &StitchOptions::default(), &|_| {})
        .unwrap()
}

fn gray(image: &SourceImage) -> GrayImage {
    image.scan.decode().unwrap().to_gray()
}

/// Mean of 3 x 3 pixels, which keeps the picture of the grain and drops the
/// noise of the camera.
fn smooth(image: &GrayImage, point: Point) -> Option<f64> {
    let mut sum = 0.0;
    for dy in [-1.0, 0.0, 1.0] {
        for dx in [-1.0, 0.0, 1.0] {
            sum += f64::from(pixel_near(image, Point::new(point.x + dx, point.y + dy))?);
        }
    }
    Some(sum / 9.0)
}

fn correlation(pairs: &[(f64, f64)]) -> f64 {
    let count = pairs.len() as f64;
    let mean = |pick: fn(&(f64, f64)) -> f64| pairs.iter().map(pick).sum::<f64>() / count;
    let (a, b) = (mean(|pair| pair.0), mean(|pair| pair.1));
    let sum = |pick: &dyn Fn(f64, f64) -> f64| {
        let values = pairs.iter().map(|pair| pick(pair.0 - a, pair.1 - b));
        values.sum::<f64>()
    };
    sum(&|x, y| x * y) / (sum(&|x, _| x * x) * sum(&|_, y| y * y)).sqrt()
}

/// How well the grain of both scans agrees where the panorama blends them, for
/// patches over the whole overlap. One pixel of offset already shows.
fn grain_agreement(images: &[SourceImage], placements: &[ImagePlacement]) -> Vec<f64> {
    let (upper, lower) = (gray(&images[0]), gray(&images[1]));
    let size = (upper.width(), upper.height());
    let mut patches = Vec::new();
    for top in [1150, 1350, 1550, 1750] {
        for left in [150, 700, 1250, 1800, 2350, 2750] {
            let mut pairs = Vec::new();
            for y in (0..80).step_by(2) {
                for x in (0..80).step_by(2) {
                    let point = Point::new((left + x) as f64, (top + y) as f64);
                    let canvas = to_canvas(&placements[0], point, size).unwrap();
                    let other = from_canvas(&placements[1], canvas, size).unwrap();
                    pairs.push((
                        smooth(&upper, point).unwrap(),
                        smooth(&lower, other).unwrap(),
                    ));
                }
            }
            patches.push(correlation(&pairs));
        }
    }
    patches
}

/// How much the clock in the panorama looks like the clock in one scan.
fn clock_likeness(images: &[SourceImage], result: &StitchResult) -> f64 {
    let upper = gray(&images[0]);
    let size = (upper.width(), upper.height());
    let panorama = result.image.to_gray();
    let (left, top, side) = CLOCK;
    let mut pairs = Vec::new();
    for y in (0..side).step_by(2) {
        for x in (0..side).step_by(2) {
            let point = Point::new((left + x) as f64, (top + y) as f64);
            let canvas = to_canvas(&result.placements[0], point, size).unwrap();
            pairs.push((
                smooth(&upper, point).unwrap(),
                smooth(&panorama, canvas).unwrap(),
            ));
        }
    }
    correlation(&pairs)
}

fn worst(values: &[f64]) -> f64 {
    values.iter().copied().fold(f64::INFINITY, f64::min)
}

fn assert_sharp(images: &[SourceImage], result: &StitchResult, start: &str) {
    assert!(result.diagnostics.placed_by_hand.is_empty(), "{start}");
    let [upper, lower] = &result.placements[..] else {
        panic!("{start}: two frames give two placements");
    };
    assert!(!upper.lens.is_none(), "{start}: the lens is corrected");
    assert!(!lower.color.is_identity(), "{start}: the brightness fits");
    let grain = grain_agreement(images, &result.placements);
    assert!(worst(&grain) > 0.6, "{start}: {grain:.2?}");
    let clock = clock_likeness(images, result);
    assert!(clock > 0.96, "{start}: {clock:.3}");
}

#[test]
fn the_clock_is_sharp_without_the_help_of_the_user() {
    let images = scans();
    for order in ["upper first", "lower first"] {
        let mut frames = images.clone();
        if order == "lower first" {
            frames.reverse();
        }
        let mut result = stitcher()
            .stitch(&frames, &[], &[], &StitchOptions::default(), &|_| {})
            .unwrap();
        result
            .placements
            .sort_by_key(|placement| placement.image_id.0);
        if order == "upper first" {
            assert_sharp(&images, &result, order);
        } else {
            let grain = grain_agreement(&images, &result.placements);
            assert!(worst(&grain) > 0.6, "{order}: {grain:.2?}");
        }
    }
}

#[test]
fn a_rough_placement_gives_a_sharp_clock() {
    let images = scans();
    for (x, y, rotation) in [
        (12.0, 1036.0, 0.0),
        (-120.0, 1120.0, 0.0),
        (170.0, 1180.0, 1.0),
        (60.0, 900.0, -2.0),
    ] {
        let rough = RoughPlacement {
            x,
            y,
            rotation,
            zoom: 1.0,
        }
        .homography((3000.0, 2000.0));
        let result = stitch_by_hand(&images, rough);
        assert_sharp(&images, &result, &format!("from {x}, {y}, {rotation}"));
    }
}

#[test]
fn the_checks_notice_a_double_clock() {
    let images = scans();
    let layers: Vec<ImagePlacement> = [(0.0, 0.0), (12.0, 1036.0)]
        .iter()
        .zip(&images)
        .map(|((x, y), image)| ImagePlacement {
            image_id: image.id,
            name: image.name.clone(),
            homography: Homography::translation(*x, *y),
            lens: LensDistortion::NONE,
            color: Default::default(),
        })
        .collect();
    assert!(worst(&grain_agreement(&images, &layers)) < 0.3);
}

#[test]
fn frames_without_common_film_stay_where_the_user_put_them() {
    let mut images = scans();
    let turned = images[1].scan.decode().unwrap().rotated(180.0);
    let dark = RgbaImage::from_fn(3000, 2000, |_, _| [40, 40, 40, 255]);
    for other in [turned, dark] {
        images[1].scan = Scan::decoded(other);
        let rough = Homography::translation(24.0, 1043.0);
        let result = stitch_by_hand(&images, rough);
        assert_eq!(result.diagnostics.placed_by_hand, [ImageId(2)]);
        assert_eq!(result.placements[1].homography, rough);
        assert!(result.placements[1].lens.is_none());
    }
}
