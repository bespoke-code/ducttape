//! CPU compositor with inverse warping, bilinear sampling and focus-aware
//! feather blending.

use std::sync::Arc;

use rayon::prelude::*;
use stitch_domain::{
    Compositor, CoreError, CoreResult, FocusMap, Homography, LensDistortion, Point, RgbaImage,
    WarpLayer, WarpOptions,
};

const ANALYSIS_LIMIT: u32 = 1024;
const FOCUS_TILE_COLUMNS: usize = 8;
const FOCUS_TILE_ROWS: usize = 8;
const MIN_FOCUS_WEIGHT: f64 = 0.15;
/// Fraction of the shorter source side that a frame edge is faded out by when
/// another frame covers it. Lens falloff and film rebate live in this band.
const EDGE_CROP_FRACTION: f64 = 0.02;

/// Warps all layers into one RGBA canvas.
///
/// Each layer is sampled through the inverse homography. Overlapping pixels
/// are averaged with a smooth edge weight and a local focus weight, so a soft
/// frame cannot smear detail over a sharp one. A frame edge fades out when a
/// neighbour covers it, which keeps vignetting and rebate out of the blend
/// without cutting the panorama. Each worker accumulates one row at a time, so
/// the float scratch memory is independent of the canvas area.
#[derive(Clone, Copy, Debug, Default)]
pub struct BilinearCompositor;

impl BilinearCompositor {
    pub fn new() -> Self {
        Self
    }
}

struct PreparedLayer {
    image: Arc<RgbaImage>,
    inverse: Homography,
    lens: LensDistortion,
    lut: [[u8; 256]; 3],
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
    /// Canvas outline of the source pixel area when it is convex and no lens
    /// bends it, used to clip each row to the pixels the layer can cover.
    outline: Option<[Point; 4]>,
    feather: f64,
    crop: f64,
    focus: FocusMap,
    focus_weight: f64,
}

impl PreparedLayer {
    /// The pixel of the scan that shows a canvas point.
    #[inline]
    fn to_source(&self, canvas: Point) -> Option<Point> {
        let straight = self.inverse.transform(canvas)?;
        self.lens
            .bend(straight, self.image.width(), self.image.height())
    }

    /// Canvas columns of row `y` that can sample this layer. The span is
    /// widened by one pixel so rounding never drops a covered pixel; the
    /// sampler still rejects the points outside the source.
    fn row_span(&self, y: i64) -> Option<(i64, i64)> {
        if y < self.min_y || y > self.max_y {
            return None;
        }
        let Some(outline) = &self.outline else {
            return Some((self.min_x, self.max_x));
        };
        let row = y as f64;
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for index in 0..4 {
            let a = outline[index];
            let b = outline[(index + 1) % 4];
            if (a.y - row) * (b.y - row) > 0.0 {
                continue;
            }
            if a.y == b.y {
                low = low.min(a.x.min(b.x));
                high = high.max(a.x.max(b.x));
            } else {
                let x = a.x + (row - a.y) * (b.x - a.x) / (b.y - a.y);
                low = low.min(x);
                high = high.max(x);
            }
        }
        if !low.is_finite() || !high.is_finite() {
            let top = outline.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
            let bottom = outline
                .iter()
                .map(|p| p.y)
                .fold(f64::NEG_INFINITY, f64::max);
            if row < top - 1.0 || row > bottom + 1.0 {
                return None;
            }
            return Some((self.min_x, self.max_x));
        }
        let start = (low.floor() as i64 - 1).max(self.min_x);
        let end = (high.ceil() as i64 + 1).min(self.max_x);
        (start <= end).then_some((start, end))
    }

    /// How deeply this layer covers the canvas point: zero at the edge of its
    /// crop band, one a crop band further in, and zero outside the layer. A
    /// deep neighbour may replace an edge pixel without leaving a hole, and
    /// ramping this value keeps the handover continuous.
    fn coverage(&self, canvas_x: f64, canvas_y: f64) -> f64 {
        if self.crop <= 0.0 {
            return 0.0;
        }
        let Some(Point { x, y }) = self.to_source(Point::new(canvas_x, canvas_y)) else {
            return 0.0;
        };
        let width = self.image.width() as f64;
        let height = self.image.height() as f64;
        if x < 0.0 || y < 0.0 || x > width - 1.0 || y > height - 1.0 {
            return 0.0;
        }
        if self.image.pixel(x.round() as u32, y.round() as u32)[3] == 0 {
            return 0.0;
        }
        let distance = x.min(y).min(width - 1.0 - x).min(height - 1.0 - y);
        let t = ((distance - self.crop) / self.crop).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

impl Compositor for BilinearCompositor {
    fn composite(&self, layers: &[WarpLayer], options: &WarpOptions) -> CoreResult<RgbaImage> {
        if layers.is_empty() {
            return Err(CoreError::EmptyRoll);
        }
        if options.canvas_width == 0 || options.canvas_height == 0 {
            return Err(CoreError::Compositing(
                "the output canvas is empty".to_owned(),
            ));
        }
        let width = options.canvas_width as usize;
        let height = options.canvas_height as usize;

        let mut prepared = prepare_layers(layers, options)?;
        let reference_focus = prepared
            .iter()
            .map(|layer| layer.focus.median())
            .fold(0.0f64, f64::max);
        for layer in &mut prepared {
            if reference_focus > 0.0 && layer.focus.median() > 0.0 {
                layer.focus_weight =
                    (layer.focus.median() / reference_focus).clamp(MIN_FOCUS_WEIGHT, 1.0);
            }
        }

        let mut output = vec![0u8; width * height * 4];
        output.par_chunks_mut(width * 4).enumerate().for_each_init(
            || (vec![0.0f32; width * 3], vec![0.0f32; width]),
            |(rgb_row, weight_row), (y, out_row)| {
                let mut touched_start = width;
                let mut touched_end = 0;
                for layer in &prepared {
                    let Some((start_x, end_x)) = layer.row_span(y as i64) else {
                        continue;
                    };
                    touched_start = touched_start.min(start_x as usize);
                    touched_end = touched_end.max(end_x as usize + 1);
                    for x in start_x..=end_x {
                        let Some(Point {
                            x: sample_x,
                            y: sample_y,
                        }) = layer.to_source(Point::new(x as f64, y as f64))
                        else {
                            continue;
                        };
                        let Some(color) = layer.image.sample_bilinear(sample_x, sample_y) else {
                            continue;
                        };
                        let alpha = color[3] as f32 / 255.0;
                        if alpha <= 0.0 {
                            continue;
                        }
                        let distance = sample_x
                            .min(sample_y)
                            .min(layer.image.width() as f64 - 1.0 - sample_x)
                            .min(layer.image.height() as f64 - 1.0 - sample_y);
                        let local_focus = layer.focus.at(
                            sample_x,
                            sample_y,
                            layer.image.width(),
                            layer.image.height(),
                        );
                        let sharpness = if reference_focus <= 0.0 || local_focus <= 0.0 {
                            layer.focus_weight
                        } else {
                            (local_focus / reference_focus)
                                .clamp(MIN_FOCUS_WEIGHT, 1.0)
                                .min(layer.focus_weight)
                        };
                        let edge = if distance < layer.crop && layer.crop > 0.0 {
                            let t = (distance / layer.crop).clamp(0.0, 1.0);
                            let ramp = t * t * (3.0 - 2.0 * t);
                            let mut coverage = 0.0f64;
                            for other in &prepared {
                                if std::ptr::eq(other, layer) {
                                    continue;
                                }
                                coverage = coverage.max(other.coverage(x as f64, y as f64));
                                if coverage >= 1.0 {
                                    break;
                                }
                            }
                            1.0 - (1.0 - ramp) * coverage
                        } else {
                            1.0
                        };
                        let weight = (feather_weight(distance, layer.feather) as f64
                            * sharpness
                            * alpha as f64
                            * edge) as f32;
                        if weight <= 0.0 {
                            continue;
                        }
                        let base = x as usize * 3;
                        rgb_row[base] += layer.lut[0][color[0] as usize] as f32 * weight;
                        rgb_row[base + 1] += layer.lut[1][color[1] as usize] as f32 * weight;
                        rgb_row[base + 2] += layer.lut[2][color[2] as usize] as f32 * weight;
                        weight_row[x as usize] += weight;
                    }
                }
                if touched_start >= touched_end {
                    return;
                }
                let span = touched_start..touched_end;
                for ((weight, rgb), out) in weight_row[span.clone()]
                    .iter_mut()
                    .zip(rgb_row[span.start * 3..span.end * 3].as_chunks_mut::<3>().0)
                    .zip(out_row[span.start * 4..span.end * 4].as_chunks_mut::<4>().0)
                {
                    if *weight > 1e-8 {
                        for channel in 0..3 {
                            out[channel] = (rgb[channel] / *weight).round().clamp(0.0, 255.0) as u8;
                        }
                        out[3] = 255;
                    }
                    *weight = 0.0;
                    rgb.fill(0.0);
                }
            },
        );

        RgbaImage::new(width as u32, height as u32, output)
    }
}

fn prepare_layers(layers: &[WarpLayer], options: &WarpOptions) -> CoreResult<Vec<PreparedLayer>> {
    let mut prepared = Vec::with_capacity(layers.len());
    for layer in layers {
        let inverse = layer.homography.inverse().ok_or_else(|| {
            CoreError::Compositing(format!("'{}' has a singular transform", layer.name))
        })?;
        let corners = layer
            .homography
            .project_corners(layer.image.width(), layer.image.height())
            .ok_or_else(|| CoreError::Compositing(format!("'{}' maps to infinity", layer.name)))?;
        let edge = layer
            .lens
            .project_outline(&layer.homography, layer.image.width(), layer.image.height())
            .ok_or_else(|| CoreError::Compositing(format!("'{}' maps to infinity", layer.name)))?;
        let min_x = edge
            .iter()
            .map(|p| p.x)
            .fold(f64::INFINITY, f64::min)
            .floor()
            .max(0.0) as i64;
        let min_y = edge
            .iter()
            .map(|p| p.y)
            .fold(f64::INFINITY, f64::min)
            .floor()
            .max(0.0) as i64;
        let max_x = edge
            .iter()
            .map(|p| p.x)
            .fold(f64::NEG_INFINITY, f64::max)
            .ceil()
            .min(options.canvas_width as f64 - 1.0) as i64;
        let max_y = edge
            .iter()
            .map(|p| p.y)
            .fold(f64::NEG_INFINITY, f64::max)
            .ceil()
            .min(options.canvas_height as f64 - 1.0) as i64;

        let outline = convex_outline(
            &layer.homography,
            &corners,
            layer.image.width(),
            layer.image.height(),
        )
        .filter(|_| layer.lens.is_none());

        let preview = layer.image.resized_to_fit(ANALYSIS_LIMIT);
        let gray = preview.to_gray();
        let focus = FocusMap::new(&gray, FOCUS_TILE_COLUMNS, FOCUS_TILE_ROWS);
        let shorter = layer.image.width().min(layer.image.height()) as f64;
        let feather = (options.feather_fraction.max(0.0) as f64) * shorter;
        let crop = EDGE_CROP_FRACTION * shorter;
        prepared.push(PreparedLayer {
            image: layer.image.clone(),
            inverse,
            lens: layer.lens,
            lut: *layer.color.lut(),
            min_x,
            min_y,
            max_x,
            max_y,
            outline,
            feather,
            crop,
            focus,
            focus_weight: 1.0,
        });
    }
    Ok(prepared)
}

/// The projective image of a rectangle is a convex quadrilateral when no part
/// of the rectangle maps through infinity, that is when the homogeneous scale
/// keeps one sign at all corners.
fn convex_outline(
    homography: &Homography,
    corners: &[Point; 4],
    width: u32,
    height: u32,
) -> Option<[Point; 4]> {
    let m = &homography.m;
    let w = width.saturating_sub(1) as f64;
    let h = height.saturating_sub(1) as f64;
    let scales = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| m[6] * x + m[7] * y + m[8]);
    let positive = scales.iter().all(|scale| *scale > 0.0);
    let negative = scales.iter().all(|scale| *scale < 0.0);
    (positive || negative).then_some(*corners)
}

/// A tiny floor keeps the outermost valid pixels from disappearing entirely
/// while retaining a smooth transition toward the image boundary.
fn feather_weight(distance: f64, feather: f64) -> f32 {
    if feather <= 0.5 {
        return 1.0;
    }
    let t = (distance / feather).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    (0.02 + 0.98 * smooth) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(image: RgbaImage, transform: Homography) -> WarpLayer {
        WarpLayer {
            name: "layer".to_owned(),
            image: Arc::new(image),
            homography: transform,
            lens: LensDistortion::NONE,
            color: stitch_domain::ColorCurve::identity(),
        }
    }

    fn options(width: u32, height: u32) -> WarpOptions {
        WarpOptions {
            canvas_width: width,
            canvas_height: height,
            feather_fraction: 0.1,
        }
    }

    #[test]
    fn identity_composite_preserves_pixels() {
        let image = RgbaImage::from_fn(32, 24, |x, y| [x as u8 * 5, y as u8 * 7, 99, 255]);
        let output = BilinearCompositor
            .composite(
                &[layer(image.clone(), Homography::identity())],
                &options(32, 24),
            )
            .unwrap();
        for y in 0..24 {
            for x in 0..32 {
                assert_eq!(output.pixel(x, y), image.pixel(x, y), "at {x},{y}");
            }
        }
    }

    #[test]
    fn overlap_is_blended_and_uncovered_area_is_transparent() {
        let red = RgbaImage::from_fn(100, 50, |_, _| [255, 0, 0, 255]);
        let blue = RgbaImage::from_fn(100, 50, |_, _| [0, 0, 255, 255]);
        let layers = vec![
            layer(red, Homography::identity()),
            layer(blue, Homography::translation(50.0, 0.0)),
        ];
        let output = BilinearCompositor
            .composite(&layers, &options(200, 50))
            .unwrap();
        assert_eq!(output.width(), 200);
        assert_eq!(output.pixel(10, 25), [255, 0, 0, 255]);
        assert_eq!(output.pixel(75, 25), [128, 0, 128, 255]);
        assert_eq!(output.pixel(120, 25), [0, 0, 255, 255]);
        assert_eq!(output.pixel(180, 25), [0, 0, 0, 0]);
    }

    #[test]
    fn covered_frame_edges_are_cropped_before_blending() {
        // The last two columns of the red frame are white, like a bright lens
        // edge. They sit in the crop band and must not lighten the blend.
        let red = RgbaImage::from_fn(200, 100, |x, _| {
            if x >= 198 {
                [255, 255, 255, 255]
            } else {
                [255, 0, 0, 255]
            }
        });
        let blue = RgbaImage::from_fn(200, 100, |_, _| [0, 0, 255, 255]);
        let layers = vec![
            layer(red, Homography::identity()),
            layer(blue, Homography::translation(100.0, 0.0)),
        ];
        let output = BilinearCompositor
            .composite(
                &layers,
                &WarpOptions {
                    canvas_width: 300,
                    canvas_height: 100,
                    feather_fraction: 0.0,
                },
            )
            .unwrap();

        assert_eq!(output.pixel(199, 50), [0, 0, 255, 255]);
        // Outside the crop band the red frame still blends normally.
        assert_eq!(output.pixel(196, 50), [128, 0, 128, 255]);
        // The left edge has no neighbour, so it must survive.
        assert_eq!(output.pixel(0, 50), [255, 0, 0, 255]);
    }

    #[test]
    fn a_narrow_overlap_is_not_cropped_into_a_hole() {
        let red = RgbaImage::from_fn(200, 100, |_, _| [255, 0, 0, 255]);
        let blue = RgbaImage::from_fn(200, 100, |_, _| [0, 0, 255, 255]);
        let layers = vec![
            layer(red, Homography::identity()),
            layer(blue, Homography::translation(199.0, 0.0)),
        ];
        let output = BilinearCompositor
            .composite(
                &layers,
                &WarpOptions {
                    canvas_width: 399,
                    canvas_height: 100,
                    feather_fraction: 0.0,
                },
            )
            .unwrap();

        // Both frames meet at their own edge here, so cropping either one
        // would leave the shared column uncovered.
        assert_eq!(output.pixel(199, 50)[3], 255);
        assert_eq!(output.pixel(198, 50), [255, 0, 0, 255]);
        assert_eq!(output.pixel(200, 50), [0, 0, 255, 255]);
    }

    #[test]
    fn projection_is_used_not_forward_mapping() {
        let image = RgbaImage::from_fn(20, 20, |x, _| [x as u8 * 10, 0, 0, 255]);
        let transform = Homography::from_rows([[1.0, 0.2, 3.0], [0.1, 1.0, 2.0], [0.0, 0.0, 1.0]]);
        let output = BilinearCompositor
            .composite(&[layer(image, transform)], &options(64, 64))
            .unwrap();
        assert!(output.pixel(20, 15)[3] > 0);
    }

    #[test]
    fn singular_transform_is_reported() {
        let image = RgbaImage::from_fn(10, 10, |_, _| [0, 0, 0, 255]);
        let singular = Homography::from_rows([[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 0.0, 1.0]]);
        let error = BilinearCompositor
            .composite(&[layer(image, singular)], &options(20, 20))
            .unwrap_err();
        assert!(matches!(error, CoreError::Compositing(_)));
    }

    #[test]
    fn empty_layer_list_is_rejected() {
        assert!(BilinearCompositor.composite(&[], &options(10, 10)).is_err());
    }

    /// A curve that multiplies each channel, up to 255.
    fn gain_curve(gain: [f32; 3]) -> stitch_domain::ColorCurve {
        stitch_domain::ColorCurve::from_lut(
            gain.map(|gain| std::array::from_fn(|level| (level as f32 * gain).round() as u8)),
        )
    }

    #[test]
    fn layer_color_curve_is_applied_before_blending() {
        let dim = RgbaImage::from_fn(4, 4, |_, _| [100, 50, 25, 255]);
        let mut warp = layer(dim, Homography::identity());
        warp.color = gain_curve([2.0, 0.5, 1.0]);
        let output = BilinearCompositor
            .composite(&[warp], &options(4, 4))
            .unwrap();
        assert_eq!(output.pixel(0, 0), [200, 25, 25, 255]);
    }

    #[test]
    fn soft_layer_does_not_average_away_sharp_detail() {
        use stitch_domain::laplacian_variance;

        let sharp = RgbaImage::from_fn(128, 128, |x, y| {
            let value = if (x / 4 + y / 4).is_multiple_of(2) {
                255
            } else {
                0
            };
            [value, value, value, 255]
        });
        let sharp_gray = sharp.to_gray();
        let blurred = RgbaImage::from_fn(128, 128, |x, y| {
            let mut sum = 0.0;
            let mut count = 0;
            for near_y in y.saturating_sub(4)..=(y + 4).min(127) {
                for near_x in x.saturating_sub(4)..=(x + 4).min(127) {
                    sum += sharp_gray.at(near_x, near_y);
                    count += 1;
                }
            }
            let value = (sum / count as f32 * 255.0).round().clamp(0.0, 255.0) as u8;
            [value, value, value, 255]
        });
        assert!(
            laplacian_variance(&sharp_gray) > laplacian_variance(&blurred.to_gray()) * 4.0,
            "the synthetic soft layer must be measurably softer"
        );

        let layers = vec![
            layer(sharp.clone(), Homography::identity()),
            layer(blurred.clone(), Homography::translation(8.0, 0.0)),
        ];
        let output = BilinearCompositor
            .composite(
                &layers,
                &WarpOptions {
                    canvas_width: 136,
                    canvas_height: 128,
                    feather_fraction: 0.0,
                },
            )
            .unwrap();

        let (x, y) = (64, 64);
        let actual = output.pixel(x, y)[0] as f64;
        let sharp_value = sharp.pixel(x, y)[0] as f64;
        let soft_value = blurred.sample_bilinear(x as f64 - 8.0, y as f64).unwrap()[0] as f64;
        assert!(
            (actual - sharp_value).abs() < (actual - soft_value).abs() * 0.5,
            "output {actual:.1} should follow sharp {sharp_value:.1}, not soft {soft_value:.1}"
        );
    }

    fn prepared(image: RgbaImage, transform: Homography, canvas: (u32, u32)) -> PreparedLayer {
        let options = options(canvas.0, canvas.1);
        prepare_layers(&[layer(image, transform)], &options)
            .unwrap()
            .remove(0)
    }

    #[test]
    fn rows_span_the_columns_between_the_outline_edges() {
        // A sheared 11 x 11 frame has the corners (10, 5), (20, 5), (25, 15)
        // and (15, 15). Spans widen by a pixel and stay inside the bounds.
        let shear = Homography::from_rows([[1.0, 0.5, 10.0], [0.0, 1.0, 5.0], [0.0, 0.0, 1.0]]);
        let layer = prepared(RgbaImage::from_fn(11, 11, |_, _| [9; 4]), shear, (40, 30));
        let spans: Vec<_> = [4, 5, 10, 15, 16].map(|row| layer.row_span(row)).to_vec();
        assert_eq!(
            spans,
            [None, Some((10, 21)), Some((11, 24)), Some((14, 25)), None]
        );
        let unclipped = PreparedLayer {
            outline: None,
            ..layer
        };
        assert_eq!(unclipped.row_span(10), Some((10, 25)));
    }

    #[test]
    fn only_outlines_that_stay_in_front_of_the_camera_are_convex() {
        let corners = [Point::new(0.0, 0.0); 4];
        let outline =
            |m: [[f64; 3]; 3]| convex_outline(&Homography::from_rows(m), &corners, 11, 11);
        assert!(outline([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]).is_some());
        assert!(outline([[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]]).is_some());
        assert!(outline([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.2, 0.0, -1.0]]).is_none());
        assert!(outline([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -0.2, 1.0]]).is_none());
    }

    #[test]
    fn coverage_ramps_up_over_one_crop_band_inside_the_edge() {
        // A 101 x 101 frame has a crop band of 2.02 pixels.
        let image = RgbaImage::from_fn(101, 101, |_, _| [9, 9, 9, 255]);
        let layer = prepared(image, Homography::identity(), (101, 101));
        let coverage = |x, y| layer.coverage(x, y);
        for (x, y, expected) in [
            (50.0, 50.0, 1.0),
            (0.0, 50.0, 0.0),
            (3.03, 50.0, 0.5),
            (50.0, 3.03, 0.5),
            (96.97, 50.0, 0.5),
            (50.0, 96.97, 0.5),
            (-1.0, 50.0, 0.0),
            (50.0, 100.5, 0.0),
        ] {
            assert!(
                (coverage(x, y) - expected).abs() < 1e-9,
                "({x}, {y}) -> {}",
                coverage(x, y)
            );
        }
        let hole = RgbaImage::from_fn(101, 101, |x, _| [9, 9, 9, if x == 50 { 0 } else { 255 }]);
        assert_eq!(
            prepared(hole, Homography::identity(), (101, 101)).coverage(50.0, 50.0),
            0.0
        );
    }

    #[test]
    fn feathering_rises_smoothly_from_a_small_floor() {
        let weights = [-1.0, 0.0, 5.0, 10.0, 20.0].map(|distance| feather_weight(distance, 10.0));
        assert_eq!(weights, [0.02, 0.02, 0.51, 1.0, 1.0]);
        assert_eq!(feather_weight(0.0, 0.5), 1.0);
    }

    #[test]
    fn bands_cover_the_whole_canvas() {
        let image = RgbaImage::from_fn(20, 300, |x, y| [x as u8, y as u8, 40, 255]);
        let output = BilinearCompositor
            .composite(
                &[layer(image.clone(), Homography::identity())],
                &options(20, 300),
            )
            .unwrap();
        assert_eq!(output.height(), 300);
        for y in (0..300).step_by(37) {
            assert_eq!(output.pixel(3, y), image.pixel(3, y), "row {y}");
        }
    }
}
