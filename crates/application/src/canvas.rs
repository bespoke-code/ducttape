//! Canvas planning: turns source->reference homographies into a bounded,
//! memory-safe canvas and a set of source->canvas homographies.

use crate::frames::StitchFrame;
use stitch_domain::{
    ColorCurve, CoreError, CoreResult, Homography, LensDistortion, StitchOptions, WarpLayer,
};

/// Planned canvas geometry.
#[derive(Clone, Debug)]
pub struct CanvasPlan {
    pub width: u32,
    pub height: u32,
    /// Uniform downscale applied to the source-resolution plan (1.0 = none).
    pub scale: f64,
    /// Layers with transforms that map directly into canvas coordinates.
    pub layers: Vec<WarpLayer>,
}

/// Computes the union of all projected frame outlines, translates it to the
/// origin and downscales it if it exceeds the configured limits.
pub(crate) fn plan_canvas(
    images: &[StitchFrame],
    transforms: &[Homography],
    lens: LensDistortion,
    options: &StitchOptions,
) -> CoreResult<CanvasPlan> {
    if images.is_empty() {
        return Err(CoreError::EmptyRoll);
    }
    if images.len() != transforms.len() {
        return Err(CoreError::Homography(
            "every image needs exactly one transform".to_owned(),
        ));
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for (image, transform) in images.iter().zip(transforms) {
        let outline = lens
            .project_outline(transform, image.width(), image.height())
            .ok_or_else(|| CoreError::Homography(format!("'{}' maps to infinity", image.name)))?;
        for point in outline {
            if !point.is_finite() {
                return Err(CoreError::Homography(format!(
                    "'{}' produced a non-finite outline",
                    image.name
                )));
            }
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
    }

    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let max_dimension = options.max_canvas_dimension as f64;
    let max_pixels = options.max_canvas_pixels as f64;

    let scale = (max_dimension / span_x)
        .min(max_dimension / span_y)
        .min((max_pixels / (span_x * span_y)).sqrt())
        .min(1.0);

    if !scale.is_finite() || scale <= 0.0 {
        return Err(CoreError::Compositing(
            "the computed canvas scale is invalid".to_owned(),
        ));
    }

    let mut width = ((span_x + 1.0) * scale).round().max(1.0) as u32;
    let mut height = ((span_y + 1.0) * scale).round().max(1.0) as u32;
    width = width.min(options.max_canvas_dimension).max(1);
    height = height.min(options.max_canvas_dimension).max(1);

    // Rounding can push the total slightly over the pixel budget; shrink the
    // longer side until it fits.
    while width as u64 * height as u64 > options.max_canvas_pixels {
        if width >= height {
            width = (width - 1).max(1);
        } else {
            height = (height - 1).max(1);
        }
    }

    let translation = Homography::translation(-min_x, -min_y);
    let scaling = Homography::scale(scale, scale);
    let normalize = scaling.then(&translation);

    let layers = images
        .iter()
        .zip(transforms)
        .map(|(frame, transform)| WarpLayer {
            name: frame.name.clone(),
            image: frame.image.clone(),
            homography: normalize.then(transform),
            lens,
            color: ColorCurve::identity(),
        })
        .collect();

    Ok(CanvasPlan {
        width,
        height,
        scale,
        layers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use stitch_domain::{ImageId, Point, RgbaImage};

    fn frame(id: u64, width: u32, height: u32) -> StitchFrame {
        StitchFrame {
            id: ImageId(id),
            name: format!("frame-{id}"),
            image: Arc::new(RgbaImage::from_fn(width, height, |_, _| [0, 0, 0, 255])),
        }
    }

    fn limits(max_canvas_dimension: u32, max_canvas_pixels: u64) -> StitchOptions {
        StitchOptions {
            max_canvas_dimension,
            max_canvas_pixels,
            ..StitchOptions::default()
        }
    }

    fn canvas_point(plan: &CanvasPlan, layer: usize, x: f64, y: f64) -> Point {
        plan.layers[layer]
            .homography
            .transform(Point::new(x, y))
            .unwrap()
    }

    #[test]
    fn the_canvas_covers_every_frame_at_source_scale() {
        let frames = [frame(1, 100, 50), frame(2, 100, 50)];
        let transforms = [
            Homography::identity(),
            Homography::translation(-100.0, -30.0),
        ];
        let plan = plan_canvas(
            &frames,
            &transforms,
            LensDistortion::NONE,
            &StitchOptions::default(),
        )
        .unwrap();
        assert_eq!((plan.width, plan.height, plan.scale), (200, 80, 1.0));
        assert_eq!(canvas_point(&plan, 0, 0.0, 0.0), Point::new(100.0, 30.0));
        assert_eq!(canvas_point(&plan, 0, 99.0, 49.0), Point::new(199.0, 79.0));
        assert_eq!(canvas_point(&plan, 1, 0.0, 0.0), Point::new(0.0, 0.0));
    }

    #[test]
    fn a_long_panorama_shrinks_to_the_size_limit() {
        let plan = plan_canvas(
            &[frame(1, 4000, 1000)],
            &[Homography::identity()],
            LensDistortion::NONE,
            &limits(1000, u64::MAX),
        )
        .unwrap();
        assert_eq!((plan.width, plan.height), (1000, 250));
        assert!((plan.scale - 1000.0 / 3999.0).abs() < 1e-12);
        let far = canvas_point(&plan, 0, 3999.0, 999.0);
        assert!((far.x - 1000.0).abs() < 1e-9 && (far.y - 999.0 * plan.scale).abs() < 1e-9);

        let tall = plan_canvas(
            &[frame(1, 1000, 4000)],
            &[Homography::identity()],
            LensDistortion::NONE,
            &limits(1000, u64::MAX),
        )
        .unwrap();
        assert_eq!((tall.width, tall.height), (250, 1000));
    }

    #[test]
    fn a_large_panorama_shrinks_to_the_pixel_budget() {
        // Rounding the scaled sides overshoots the budget by 1674 pixels; the
        // longer side gives them back.
        let wide = plan_canvas(
            &[frame(1, 3000, 1000)],
            &[Homography::identity()],
            LensDistortion::NONE,
            &limits(16_384, 1_000_000),
        )
        .unwrap();
        assert_eq!((wide.width, wide.height), (1730, 578));
        let tall = plan_canvas(
            &[frame(1, 1000, 3000)],
            &[Homography::identity()],
            LensDistortion::NONE,
            &limits(16_384, 1_000_000),
        )
        .unwrap();
        assert_eq!((tall.width, tall.height), (578, 1730));
        assert!((wide.scale - (1e6_f64 / (2999.0 * 999.0)).sqrt()).abs() < 1e-12);
    }

    #[test]
    fn plans_without_a_canvas_fail() {
        let frames = [frame(1, 10, 10), frame(2, 10, 10)];
        let options = StitchOptions::default();
        assert!(matches!(
            plan_canvas(&[], &[], LensDistortion::NONE, &options),
            Err(CoreError::EmptyRoll)
        ));
        assert!(plan_canvas(
            &frames,
            &[Homography::identity()],
            LensDistortion::NONE,
            &options
        )
        .is_err());
        assert!(matches!(
            plan_canvas(
                &frames[..1],
                &[Homography::identity()],
                LensDistortion::NONE,
                &limits(0, 0)
            ),
            Err(CoreError::Compositing(_))
        ));
        let to_infinity =
            Homography::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.125, 0.0, -1.125]]);
        assert!(matches!(
            plan_canvas(&frames[..1], &[to_infinity], LensDistortion::NONE, &options),
            Err(CoreError::Homography(_))
        ));
    }
}
