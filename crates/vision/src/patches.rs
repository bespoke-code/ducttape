//! Lines up two frames by the film grain in their overlap, from a rough
//! placement.
//!
//! Both frames show the same grain in their overlap, so small patches of it
//! correlate even where the photo is an empty wall. Patches are searched near
//! the rough placement on small versions of the frames first, then measured to
//! a part of a pixel on large ones.

use std::ops::RangeInclusive;

use rayon::prelude::*;
use stitch_domain::{GrayImage, Homography, OverlapAligner, OverlapFit, Point, Reach};

use crate::sift::Plane;

/// Longest side of the frames in the coarse search, in pixels.
const COARSE_SIDE: usize = 750;
/// Grain below the first sigma and brightness changes above the second do not
/// take part in the comparison.
const DETAIL_SIGMA: f32 = 1.0;
const SHADING_SIGMA: f32 = 6.0;
/// Unrelated grain stays far below this correlation.
const MIN_CORRELATION: f64 = 0.3;
const MIN_PATCHES: usize = 8;
/// Part of the patches that must agree on one placement. Unrelated frames
/// reach about a fifth by chance.
const MIN_AGREEMENT: f64 = 0.75;
const MIN_PATCH_RADIUS: usize = 8;
/// Largest patch, as a share of the narrow side of the overlap.
const MAX_PATCH_SHARE: f64 = 0.25;
/// Shortest search and strictest tolerance on small frames, in pixels.
const MIN_REACH: usize = 4;
const MIN_TOLERANCE: f64 = 1.5;
/// Distance between neighbouring patches, in patch radii. Neighbours that
/// share more of their film say the same twice.
const MIN_SPACING: f64 = 0.5;
/// Change of size that two scans on a copy stand can have.
const SCALES: RangeInclusive<f64> = 0.8..=1.25;
/// Film with less contrast than this is blank.
const BLANK_LENGTH: f32 = 1e-3;
/// Lanes of the vector instructions.
const LANES: usize = 8;

/// One pass over the overlap. Lengths are shares of the longest side of the
/// frame, so they hold for every scan size.
struct Pass {
    columns: usize,
    rows: usize,
    patch_radius: f64,
    search_radius: f64,
    /// How far a patch may lie from the common placement. The fine pass leaves
    /// room for the distortion of the lens.
    tolerance: f64,
}

/// Finds the frames from where the hand of the user leaves them.
const WIDE_PASS: Pass = Pass {
    columns: 12,
    rows: 8,
    patch_radius: 0.053,
    search_radius: 0.08,
    tolerance: 0.0053,
};
const COARSE_PASS: Pass = Pass {
    columns: 16,
    rows: 12,
    patch_radius: 0.032,
    search_radius: 0.0133,
    tolerance: 0.0027,
};
const FINE_PASS: Pass = Pass {
    columns: 20,
    rows: 12,
    patch_radius: 0.0167,
    search_radius: 0.004,
    tolerance: 0.003,
};

/// Registers overlaps by normalized cross-correlation of film patches.
#[derive(Clone, Copy, Debug, Default)]
pub struct PatchAligner;

impl OverlapAligner for PatchAligner {
    fn align(
        &self,
        query: &GrayImage,
        target: &GrayImage,
        rough: &Homography,
        reach: Reach,
    ) -> Option<OverlapFit> {
        let sides = [
            query.width(),
            query.height(),
            target.width(),
            target.height(),
        ];
        let longest = sides.into_iter().max().unwrap_or(1) as usize;
        let coarse = Level::new(query, target, longest, longest.div_ceil(COARSE_SIDE));
        let mut placement = coarse.enter(rough)?;
        if reach == Reach::Far {
            placement = coarse.run(&WIDE_PASS, &placement)?.placement;
        }
        placement = coarse.run(&COARSE_PASS, &placement)?.placement;
        let rough = coarse.leave(&placement)?;

        // Only the film that both frames can show takes part in the fine search.
        let margin = FINE_PASS.search_radius * longest as f64 + f64::from(SHADING_SIGMA) * 3.0;
        let uncut = query;
        let (query, from) = Part::of(query, target, &rough.inverse()?, margin)?.cut(query);
        let (target, to) = Part::of(target, uncut, &rough, margin)?.cut(target);
        let rough = to.inverse()?.then(&rough).then(&from);
        let fine = Level::new(&query, &target, longest, 1);
        let found = fine.run(&FINE_PASS, &rough)?;
        Some(OverlapFit {
            homography: to.then(&found.placement).then(&from.inverse()?),
            points: found
                .patches
                .iter()
                .map(|patch| Some((from.transform(patch.query)?, to.transform(patch.found)?)))
                .collect::<Option<_>>()?,
        })
    }
}

/// Maps frame coordinates to those of a frame that is `factor` times smaller.
fn shrink(factor: usize) -> Homography {
    let factor = factor as f64;
    let center = (1.0 / factor - 1.0) / 2.0;
    Homography::translation(center, center).then(&Homography::scale(1.0 / factor, 1.0 / factor))
}

/// A rectangle of whole pixels in a frame.
struct Part {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
}

impl Part {
    /// The part of `frame` under `other`, which `placement` puts on it, with
    /// `margin` pixels around it.
    fn of(
        frame: &GrayImage,
        other: &GrayImage,
        placement: &Homography,
        margin: f64,
    ) -> Option<Self> {
        let size = (frame.width(), frame.height());
        let area = overlap(placement, (other.width(), other.height()), size)?;
        let (left, top) = (
            (area.0 - margin).max(0.0) as u32,
            (area.1 - margin).max(0.0) as u32,
        );
        Some(Self {
            left,
            top,
            width: size.0.min((area.2 + margin).ceil() as u32 + 1) - left,
            height: size.1.min((area.3 + margin).ceil() as u32 + 1) - top,
        })
    }

    /// The pixels of the part, and the shift from the part to the frame.
    fn cut(&self, frame: &GrayImage) -> (GrayImage, Homography) {
        let pixels = GrayImage::from_fn(self.width, self.height, |x, y| {
            frame.at(self.left + x, self.top + y)
        });
        let shift = Homography::translation(f64::from(self.left), f64::from(self.top));
        (pixels, shift)
    }
}

/// Bounds of the target that the query covers.
fn overlap(
    placement: &Homography,
    query: (u32, u32),
    target: (u32, u32),
) -> Option<(f64, f64, f64, f64)> {
    let corners = placement.project_corners(query.0, query.1)?;
    let low = |pick: fn(&Point) -> f64| corners.iter().map(pick).fold(f64::INFINITY, f64::min);
    let high = |pick: fn(&Point) -> f64| corners.iter().map(pick).fold(f64::NEG_INFINITY, f64::max);
    let area = (
        low(|p| p.x).max(0.0),
        low(|p| p.y).max(0.0),
        high(|p| p.x).min(f64::from(target.0) - 1.0),
        high(|p| p.y).min(f64::from(target.1) - 1.0),
    );
    (area.0 < area.2 && area.1 < area.3).then_some(area)
}

/// Both frames at one size, reduced to their detail.
struct Level {
    factor: usize,
    query: Plane,
    target: Plane,
    sums: Sums,
    side: f64,
}

impl Level {
    /// `longest` is the longest side of both whole frames. The pictures get
    /// `factor` times smaller.
    fn new(query: &GrayImage, target: &GrayImage, longest: usize, factor: usize) -> Self {
        let query = detail(&shrunk(query, factor));
        let target = detail(&shrunk(target, factor));
        let sums = Sums::new(&target);
        Self {
            factor,
            side: longest as f64 / factor as f64,
            query,
            target,
            sums,
        }
    }

    fn enter(&self, placement: &Homography) -> Option<Homography> {
        let shrink = shrink(self.factor);
        Some(shrink.then(placement).then(&shrink.inverse()?))
    }

    fn leave(&self, placement: &Homography) -> Option<Homography> {
        let shrink = shrink(self.factor);
        Some(shrink.inverse()?.then(placement).then(&shrink))
    }

    /// Finds the patches of one pass near `placement` and the placement most
    /// of them agree on.
    fn run(&self, pass: &Pass, placement: &Homography) -> Option<Agreement> {
        let to_query = placement.inverse()?;
        let size = |plane: &Plane| (plane.width as u32, plane.height as u32);
        let area = overlap(placement, size(&self.query), size(&self.target))?;
        let narrow = (area.2 - area.0).min(area.3 - area.1);
        let radius = ((pass.patch_radius * self.side) as usize)
            .max(MIN_PATCH_RADIUS)
            .min((narrow * MAX_PATCH_SHARE) as usize);
        if radius < MIN_PATCH_RADIUS {
            return None;
        }
        let reach = ((pass.search_radius * self.side).ceil() as usize).max(MIN_REACH);
        let tolerance = (pass.tolerance * self.side).max(MIN_TOLERANCE);

        let spread = |from: f64, to: f64, count: usize| {
            let (from, to) = (from + radius as f64, to - radius as f64);
            let count = count.min(((to - from) / (radius as f64 * MIN_SPACING)) as usize + 1);
            (0..count).map(move |index| {
                (from + (to - from) * (index as f64 + 0.5) / count as f64).round() as usize
            })
        };
        let centers: Vec<(usize, usize)> = spread(area.1, area.3, pass.rows)
            .flat_map(|y| spread(area.0, area.2, pass.columns).map(move |x| (x, y)))
            .collect();
        let patches: Vec<Patch> = centers
            .par_iter()
            .filter_map(|&center| self.find_patch(center, radius, reach, &to_query))
            .collect();
        agree(&patches, tolerance, placement)
    }

    /// Looks for the film that the query shows at `center` within `reach`
    /// pixels of it in the target.
    fn find_patch(
        &self,
        center: (usize, usize),
        radius: usize,
        reach: usize,
        to_query: &Homography,
    ) -> Option<Patch> {
        let size = radius * 2 + 1;
        let (left, top) = (center.0.checked_sub(radius)?, center.1.checked_sub(radius)?);
        let template = self.template((left, top), size, to_query)?;

        let first = (left.saturating_sub(reach), top.saturating_sub(reach));
        let last = (
            (left + reach).min(self.target.width.checked_sub(size)?),
            (top + reach).min(self.target.height.checked_sub(size)?),
        );
        if last.0 < first.0 + 2 || last.1 < first.1 + 2 {
            return None;
        }
        let columns = last.0 - first.0 + 1;
        let scores: Vec<f32> = (first.1..=last.1)
            .flat_map(|y| (first.0..=last.0).map(move |x| (x, y)))
            .map(|(x, y)| self.correlation(&template, x, y, size))
            .collect();
        let (best, score) = scores
            .iter()
            .copied()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        let (column, row) = (best % columns, best / columns);
        // A best match at the border of the search has its peak outside.
        if f64::from(score) < MIN_CORRELATION
            || column == 0
            || row == 0
            || column + 1 == columns
            || best + columns >= scores.len()
        {
            return None;
        }
        let x = peak_offset(scores[best - 1], score, scores[best + 1]);
        let y = peak_offset(scores[best - columns], score, scores[best + columns]);
        let expected = Point::new(center.0 as f64, center.1 as f64);
        Some(Patch {
            query: to_query.transform(expected)?,
            expected,
            found: Point::new(
                (first.0 + column + radius) as f64 + x,
                (first.1 + row + radius) as f64 + y,
            ),
        })
    }

    /// The film of the query under a patch of the target, with zero mean and
    /// unit length. `None` outside the query and for film without detail.
    fn template(
        &self,
        (left, top): (usize, usize),
        size: usize,
        to_query: &Homography,
    ) -> Option<Vec<f32>> {
        let mut template = Vec::with_capacity(size * size);
        for y in top..top + size {
            for x in left..left + size {
                let point = to_query.transform(Point::new(x as f64, y as f64))?;
                template.push(sample(&self.query, point)?);
            }
        }
        let mean = template.iter().sum::<f32>() / template.len() as f32;
        for value in &mut template {
            *value -= mean;
        }
        let length = dot(&template, &template).sqrt();
        if length < BLANK_LENGTH {
            return None;
        }
        for value in &mut template {
            *value /= length;
        }
        Some(template)
    }

    fn correlation(&self, template: &[f32], left: usize, top: usize, size: usize) -> f32 {
        let variance = self.sums.variance(left, top, size);
        if variance < f64::from(BLANK_LENGTH * BLANK_LENGTH) {
            return 0.0;
        }
        let product: f32 = template
            .chunks_exact(size)
            .enumerate()
            .map(|(row, values)| {
                let start = (top + row) * self.target.width + left;
                dot(values, &self.target.data[start..start + size])
            })
            .sum();
        product / variance.sqrt() as f32
    }
}

/// One piece of film found in both frames, in the pixels of its level.
#[derive(Clone, Copy, Debug)]
struct Patch {
    query: Point,
    /// Where the placement of the pass puts it in the target.
    expected: Point,
    found: Point,
}

struct Agreement {
    placement: Homography,
    patches: Vec<Patch>,
}

/// Finds the shift, turn and scale that corrects `placement` for the most
/// patches. It tries every pair of patches, so the result does not depend on
/// chance.
fn agree(patches: &[Patch], tolerance: f64, placement: &Homography) -> Option<Agreement> {
    let needed = MIN_PATCHES.max((patches.len() as f64 * MIN_AGREEMENT).ceil() as usize);
    if patches.len() < needed {
        return None;
    }
    let near = |correction: &Homography| -> Vec<Patch> {
        patches
            .iter()
            .filter(|patch| {
                correction
                    .transform(patch.expected)
                    .is_some_and(|moved| moved.distance(patch.found) <= tolerance)
            })
            .copied()
            .collect()
    };
    let best = (0..patches.len())
        .into_par_iter()
        .filter_map(|first| {
            (first + 1..patches.len())
                .filter_map(|second| similarity(&[patches[first], patches[second]]))
                .map(|correction| near(&correction))
                // The first of equally large groups wins.
                .fold(None, |best: Option<Vec<Patch>>, group| match best {
                    Some(best) if best.len() >= group.len() => Some(best),
                    _ => Some(group),
                })
        })
        .reduce_with(|a, b| if b.len() > a.len() { b } else { a })?;
    if best.len() < needed {
        return None;
    }
    Some(Agreement {
        placement: similarity(&best)?.then(placement),
        patches: best,
    })
}

/// Least-squares shift, turn and scale from the expected to the found places.
fn similarity(patches: &[Patch]) -> Option<Homography> {
    let count = patches.len() as f64;
    let mean = |pick: fn(&Patch) -> Point| {
        let sum = patches
            .iter()
            .map(pick)
            .fold((0.0, 0.0), |sum, point| (sum.0 + point.x, sum.1 + point.y));
        Point::new(sum.0 / count, sum.1 / count)
    };
    let (from, to) = (mean(|patch| patch.expected), mean(|patch| patch.found));
    let (mut spread, mut along, mut across) = (0.0, 0.0, 0.0);
    for patch in patches {
        let (x, y) = (patch.expected.x - from.x, patch.expected.y - from.y);
        let (u, v) = (patch.found.x - to.x, patch.found.y - to.y);
        spread += x * x + y * y;
        along += x * u + y * v;
        across += x * v - y * u;
    }
    if spread < 1.0 {
        return None;
    }
    let (a, b) = (along / spread, across / spread);
    SCALES.contains(&a.hypot(b)).then(|| {
        Homography::from_rows([
            [a, -b, to.x - a * from.x + b * from.y],
            [b, a, to.y - b * from.x - a * from.y],
            [0.0, 0.0, 1.0],
        ])
    })
}

/// Averages blocks of `factor` x `factor` pixels.
fn shrunk(image: &GrayImage, factor: usize) -> Plane {
    let source_width = image.width() as usize;
    let width = (source_width / factor).max(1);
    let height = (image.height() as usize / factor).max(1);
    if factor <= 1 {
        return Plane {
            width,
            height,
            data: image.data().to_vec(),
        };
    }
    let mut data = vec![0.0f32; width * height];
    data.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
        for line in image
            .data()
            .chunks_exact(source_width)
            .skip(y * factor)
            .take(factor)
        {
            for (value, block) in row.iter_mut().zip(line.chunks(factor)) {
                *value += block.iter().sum::<f32>();
            }
        }
        for value in row {
            *value /= (factor * factor) as f32;
        }
    });
    Plane {
        width,
        height,
        data,
    }
}

fn detail(plane: &Plane) -> Plane {
    let mut fine = plane.gaussian_blur(DETAIL_SIGMA);
    let shading = plane.gaussian_blur(SHADING_SIGMA);
    for (value, shade) in fine.data.iter_mut().zip(&shading.data) {
        *value -= shade;
    }
    fine
}

/// Running sums that give the variance under any patch in constant time.
struct Sums {
    stride: usize,
    values: Vec<(f64, f64)>,
}

impl Sums {
    fn new(plane: &Plane) -> Self {
        let stride = plane.width + 1;
        let mut values = vec![(0.0, 0.0); stride * (plane.height + 1)];
        for (y, line) in plane.data.chunks_exact(plane.width).enumerate() {
            let mut row = (0.0, 0.0);
            for (x, value) in line.iter().enumerate() {
                let value = f64::from(*value);
                row = (row.0 + value, row.1 + value * value);
                let above = values[y * stride + x + 1];
                values[(y + 1) * stride + x + 1] = (above.0 + row.0, above.1 + row.1);
            }
        }
        Self { stride, values }
    }

    /// Sum of the squared distances from the mean.
    fn variance(&self, left: usize, top: usize, size: usize) -> f64 {
        let at = |x: usize, y: usize| self.values[y * self.stride + x];
        let corners = [
            at(left, top),
            at(left + size, top),
            at(left, top + size),
            at(left + size, top + size),
        ];
        let area = |pick: fn((f64, f64)) -> f64| {
            pick(corners[3]) - pick(corners[2]) - pick(corners[1]) + pick(corners[0])
        };
        let sum = area(|value| value.0);
        area(|value| value.1) - sum * sum / (size * size) as f64
    }
}

fn sample(plane: &Plane, point: Point) -> Option<f32> {
    let limit = (plane.width as f64 - 1.0, plane.height as f64 - 1.0);
    if !(point.x >= 0.0 && point.y >= 0.0 && point.x < limit.0 && point.y < limit.1) {
        return None;
    }
    let (x, y) = (point.x as usize, point.y as usize);
    let (fx, fy) = ((point.x - x as f64) as f32, (point.y - y as f64) as f32);
    let start = y * plane.width + x;
    let above = &plane.data[start..start + 2];
    let below = &plane.data[start + plane.width..start + plane.width + 2];
    let top = above[0] + (above[1] - above[0]) * fx;
    let bottom = below[0] + (below[1] - below[0]) * fx;
    Some(top + (bottom - top) * fy)
}

/// Adds up in lanes, which lets the compiler use vector instructions.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (a_blocks, a_rest) = a.as_chunks::<LANES>();
    let (b_blocks, b_rest) = b.as_chunks::<LANES>();
    let mut lanes = [0.0f32; LANES];
    for (a, b) in a_blocks.iter().zip(b_blocks) {
        for lane in 0..LANES {
            lanes[lane] += a[lane] * b[lane];
        }
    }
    let rest: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
    lanes.iter().sum::<f32>() + rest
}

/// Top of the parabola through three neighbouring scores, from the middle one.
fn peak_offset(before: f32, peak: f32, after: f32) -> f64 {
    let bend = f64::from(before) - 2.0 * f64::from(peak) + f64::from(after);
    if bend >= 0.0 {
        return 0.0;
    }
    (0.5 * (f64::from(before) - f64::from(after)) / bend).clamp(-0.5, 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smooth film grain at any place, also between pixels.
    fn grain(x: f64, y: f64) -> f32 {
        let knot = |column: f64, row: f64| {
            let mut hash = (column as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
                ^ (row as i64 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
            hash = (hash ^ (hash >> 31)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((hash ^ (hash >> 29)) >> 40) as f64 / (1u64 << 24) as f64
        };
        let (x, y) = (x / 4.0, y / 4.0);
        let (left, top) = (x.floor(), y.floor());
        let ease = |t: f64| t * t * (3.0 - 2.0 * t);
        let (fx, fy) = (ease(x - left), ease(y - top));
        let row = |row: f64| knot(left, row) * (1.0 - fx) + knot(left + 1.0, row) * fx;
        (row(top) * (1.0 - fy) + row(top + 1.0) * fy) as f32
    }

    /// The part of the film that `placement` puts on the first frame.
    fn frame(placement: &Homography) -> GrayImage {
        GrayImage::from_fn(1601, 1067, |x, y| {
            let point = placement.transform(Point::new(x as f64, y as f64)).unwrap();
            grain(point.x, point.y)
        })
    }

    #[test]
    fn a_turned_frame_is_placed_to_a_part_of_a_pixel() {
        let (sin, cos) = 1.5f64.to_radians().sin_cos();
        let truth = Homography::from_rows([[cos, -sin, 40.3], [sin, cos, 560.6], [0.0, 0.0, 1.0]]);
        let rough = Homography::translation(80.0, 520.0);
        let fit = PatchAligner
            .align(
                &frame(&truth),
                &frame(&Homography::identity()),
                &rough,
                Reach::Far,
            )
            .expect("both frames show the same film");
        for (x, y) in [(20.0, 20.0), (1500.0, 20.0), (800.0, 450.0)] {
            let corner = Point::new(x, y);
            let error = fit
                .homography
                .transform(corner)
                .unwrap()
                .distance(truth.transform(corner).unwrap());
            assert!(error < 0.25, "{error} px at {corner:?}");
        }
    }

    #[test]
    fn a_change_of_the_frame_size_keeps_pixel_centers() {
        // The first pixel of a third covers pixels 0 to 2, with pixel 1 in the middle.
        let center = shrink(3).transform(Point::new(1.0, 4.0)).unwrap();
        assert!(center.distance(Point::new(0.0, 1.0)) < 1e-12);
    }

    #[test]
    fn patches_that_do_not_agree_place_nothing() {
        let patches: Vec<Patch> = (0..40)
            .map(|index| {
                let expected = Point::new((index % 8) as f64 * 50.0, (index / 8) as f64 * 50.0);
                let shift = |step: u32| f64::from((index * step + 7) % 41) - 20.0;
                Patch {
                    query: expected,
                    expected,
                    found: Point::new(expected.x + shift(17), expected.y + shift(29)),
                }
            })
            .collect();
        assert!(agree(&patches, 2.0, &Homography::identity()).is_none());
    }

    #[test]
    fn three_quarters_of_the_patches_must_agree() {
        // One patch in `step` lies far from the shift that the others show.
        let agreeing = |step: u32| {
            let patches: Vec<Patch> = (0..30u32)
                .map(|index| {
                    let expected =
                        Point::new(f64::from(index % 6) * 50.0, f64::from(index / 6) * 50.0);
                    let off = if index % step == 0 {
                        f64::from(index + 10)
                    } else {
                        0.0
                    };
                    Patch {
                        query: expected,
                        expected,
                        found: Point::new(expected.x + 5.0 + off, expected.y - off),
                    }
                })
                .collect();
            agree(&patches, 2.0, &Homography::identity()).map(|found| found.patches.len())
        };
        assert_eq!(agreeing(5), Some(24));
        assert_eq!(agreeing(3), None);
    }
}
