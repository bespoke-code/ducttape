//! Negative inversion, levels and monochrome conversion.
//!
//! The math is pure and has no codec, GPU or UI dependency so the same
//! settings drive the preview, the histogram and exported files.

use std::borrow::Cow;
use std::ops::RangeInclusive;

use rayon::prelude::*;

use crate::error::{CoreError, CoreResult};
use crate::image::RgbaImage;

/// The ranges the tone controls accept.
pub const EXPOSURE_RANGE: RangeInclusive<f32> = -6.0..=6.0;
pub const CONTRAST_RANGE: RangeInclusive<f32> = -1.0..=1.0;
pub const GAMMA_RANGE: RangeInclusive<f32> = 0.05..=10.0;
pub const BLACK_RANGE: RangeInclusive<f32> = 0.0..=0.98;
/// Smallest distance between the black and the white point.
pub const MIN_LEVELS_SPAN: f32 = 0.01;
/// The brightest tone, where the white point ends.
pub const MAX_TONE: f32 = 1.0;

/// Below this many pixels the thread-pool overhead outweighs the parallelism.
const PARALLEL_PIXEL_THRESHOLD: usize = 1 << 16;

fn clamp(value: f32, range: RangeInclusive<f32>) -> f32 {
    value.clamp(*range.start(), *range.end())
}

/// Input and output range for one channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelLevels {
    pub black: f32,
    pub white: f32,
    pub gamma: f32,
}

impl Default for ChannelLevels {
    fn default() -> Self {
        Self {
            black: 0.0,
            white: 1.0,
            gamma: 1.0,
        }
    }
}

impl ChannelLevels {
    pub fn sanitized(self) -> Self {
        let black = clamp(self.black, BLACK_RANGE);
        let white = self.white.clamp(black + MIN_LEVELS_SPAN, 1.0);
        Self {
            black,
            white,
            gamma: clamp(self.gamma, GAMMA_RANGE),
        }
    }

    fn is_identity(self) -> bool {
        self.black <= f32::EPSILON
            && (self.white - 1.0).abs() <= f32::EPSILON
            && (self.gamma - 1.0).abs() <= f32::EPSILON
    }

    /// Moves one end of the range to `value` and keeps the range valid.
    fn set_end(&mut self, point: TonePoint, value: f32) {
        let value = value.clamp(0.0, 1.0);
        match point {
            TonePoint::Black => self.black = value.min(self.white - 0.01).clamp(0.0, 0.98),
            TonePoint::White => self.white = value.max(self.black + 0.01).min(1.0),
        }
    }

    fn apply(self, value: f32) -> f32 {
        let normalized = ((value - self.black) / (self.white - self.black)).clamp(0.0, 1.0);
        normalized.powf(1.0 / self.gamma)
    }
}

/// Per-channel levels. The gray set applies after monochrome conversion.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    pub red: ChannelLevels,
    pub green: ChannelLevels,
    pub blue: ChannelLevels,
    pub gray: ChannelLevels,
}

impl Levels {
    pub fn sanitized(self) -> Self {
        Self {
            red: self.red.sanitized(),
            green: self.green.sanitized(),
            blue: self.blue.sanitized(),
            gray: self.gray.sanitized(),
        }
    }

    fn is_identity(self) -> bool {
        self.red.is_identity()
            && self.green.is_identity()
            && self.blue.is_identity()
            && self.gray.is_identity()
    }
}

/// The end of the tone range that a picked sample defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TonePoint {
    Black,
    White,
}

/// One control point on a tone curve in normalized input/output space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurvePoint {
    pub x: f32,
    pub y: f32,
}

/// A monotone tone curve built from sorted control points.
///
/// The identity curve has two points, `(0, 0)` and `(1, 1)`, so an unused curve
/// costs nothing in the development lookup tables.
#[derive(Clone, Debug, PartialEq)]
pub struct ToneCurve {
    points: Vec<CurvePoint>,
}

impl Default for ToneCurve {
    fn default() -> Self {
        Self {
            points: vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }],
        }
    }
}

impl ToneCurve {
    pub fn points(&self) -> &[CurvePoint] {
        &self.points
    }

    /// Replaces the control points, clamping and sorting them into a valid
    /// curve. Points that share an input value collapse into one.
    pub fn set_points(&mut self, mut points: Vec<CurvePoint>) {
        for point in &mut points {
            point.x = point.x.clamp(0.0, 1.0);
            point.y = point.y.clamp(0.0, 1.0);
        }
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        points.dedup_by(|a, b| (a.x - b.x).abs() <= 1e-4);
        if points.len() < 2 {
            self.points = ToneCurve::default().points;
        } else {
            self.points = points;
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn is_identity(&self) -> bool {
        self.points.len() == 2
            && self.points[0].x.abs() <= 1e-4
            && self.points[0].y.abs() <= 1e-4
            && (self.points[1].x - 1.0).abs() <= 1e-4
            && (self.points[1].y - 1.0).abs() <= 1e-4
    }

    /// Evaluates the curve with monotone cubic Hermite interpolation.
    pub fn evaluate(&self, x: f32) -> f32 {
        self.evaluate_with(x, &self.tangents())
    }

    /// Evaluates the curve with tangents that the caller computed once.
    fn evaluate_with(&self, x: f32, tangents: &[f32]) -> f32 {
        let x = x.clamp(0.0, 1.0);
        let points = &self.points;
        let last = points.len() - 1;
        if x <= points[0].x {
            return points[0].y;
        }
        if x >= points[last].x {
            return points[last].y;
        }

        let mut index = 0;
        while index < last && x > points[index + 1].x {
            index += 1;
        }
        let p0 = points[index];
        let p1 = points[index + 1];
        let h = p1.x - p0.x;
        if h <= 1e-6 {
            return p1.y;
        }

        let t = (x - p0.x) / h;
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        let y = h00 * p0.y + h10 * h * tangents[index] + h01 * p1.y + h11 * h * tangents[index + 1];
        y.clamp(0.0, 1.0)
    }

    /// Fritsch-Carlson tangents keep the interpolation monotone.
    fn tangents(&self) -> Vec<f32> {
        let points = &self.points;
        let count = points.len();
        let mut secants = Vec::with_capacity(count - 1);
        for pair in points.windows(2) {
            let dx = pair[1].x - pair[0].x;
            let dy = pair[1].y - pair[0].y;
            secants.push(if dx.abs() <= 1e-6 { 0.0 } else { dy / dx });
        }
        let mut tangents = vec![0.0; count];
        tangents[0] = secants[0];
        tangents[count - 1] = secants[count - 2];
        for index in 1..count - 1 {
            let left = secants[index - 1];
            let right = secants[index];
            tangents[index] = if left * right <= 0.0 {
                0.0
            } else {
                (left + right) * 0.5
            };
        }
        for index in 0..count - 1 {
            let secant = secants[index];
            if secant.abs() <= 1e-6 {
                tangents[index] = 0.0;
                tangents[index + 1] = 0.0;
                continue;
            }
            let a = tangents[index] / secant;
            let b = tangents[index + 1] / secant;
            let sum = a * a + b * b;
            if sum > 9.0 {
                let scale = 3.0 / sum.sqrt();
                tangents[index] = scale * a * secant;
                tangents[index + 1] = scale * b * secant;
            }
        }
        tangents
    }
}

/// Tone curves for the RGB composite, each channel and the gray channel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curves {
    pub rgb: ToneCurve,
    pub red: ToneCurve,
    pub green: ToneCurve,
    pub blue: ToneCurve,
    pub gray: ToneCurve,
}

impl Curves {
    pub fn sanitized(mut self) -> Self {
        self.rgb = self.rgb.sanitized();
        self.red = self.red.sanitized();
        self.green = self.green.sanitized();
        self.blue = self.blue.sanitized();
        self.gray = self.gray.sanitized();
        self
    }

    fn is_identity(&self) -> bool {
        self.rgb.is_identity()
            && self.red.is_identity()
            && self.green.is_identity()
            && self.blue.is_identity()
            && self.gray.is_identity()
    }
}

impl ToneCurve {
    fn sanitized(mut self) -> Self {
        let points = std::mem::take(&mut self.points);
        self.set_points(points);
        self
    }
}

/// Pixel counts per 8-bit level for each channel.
///
/// Counts are floating point because an adjusted histogram spreads one source
/// level across the output levels it covers. This removes the comb pattern that
/// 8-bit lookup-table quantisation would otherwise leave in the display.
#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub red: [f32; 256],
    pub green: [f32; 256],
    pub blue: [f32; 256],
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            red: [0.0; 256],
            green: [0.0; 256],
            blue: [0.0; 256],
        }
    }
}

impl Histogram {
    /// Counts the levels in an image that already has its final tones.
    pub fn from_image(image: &RgbaImage) -> Self {
        let stride = sample_stride(image);
        let counts = sample_counts(image.pixels().as_chunks::<4>().0, stride);
        let mut histogram = Self::default();
        for (channel, source) in counts.iter().enumerate() {
            let target = histogram.channel_mut(channel);
            for (level, count) in source.iter().enumerate() {
                target[level] = *count as f32;
            }
        }
        histogram
    }

    pub fn peak(&self) -> f32 {
        self.red
            .iter()
            .chain(self.green.iter())
            .chain(self.blue.iter())
            .copied()
            .fold(0.0f32, f32::max)
            .max(1.0)
    }

    /// The histogram in `bins` equal steps from black to white, for red,
    /// green and blue. Each value is the share of the photo in that step.
    pub fn binned(&self, bins: usize) -> [Vec<f32>; 3] {
        [&self.red, &self.green, &self.blue].map(|channel| {
            let total = channel.iter().sum::<f32>().max(f32::MIN_POSITIVE);
            let mut steps = vec![0.0; bins];
            for (level, count) in channel.iter().enumerate() {
                steps[level * bins / channel.len()] += count / total;
            }
            steps
        })
    }

    /// Share of the darkest and of the brightest pixels that can be dust.
    pub const DUST_SHARE: f32 = 0.001;

    /// The darkest and the brightest tone of red, green and blue from 0 to 1,
    /// without the share `ignored` at each end.
    pub fn tone_range(&self, ignored: f32) -> [(f32, f32); 3] {
        [&self.red, &self.green, &self.blue].map(|channel| {
            let limit = channel.iter().sum::<f32>() * ignored;
            let end = |level: fn(usize) -> usize| {
                let mut seen = 0.0;
                (0..channel.len())
                    .map(level)
                    .find(|level| {
                        seen += channel[*level];
                        seen > limit
                    })
                    .unwrap_or_default() as f32
                    / 255.0
            };
            (end(|step| step), end(|step| 255 - step))
        })
    }

    fn channel_mut(&mut self, channel: usize) -> &mut [f32; 256] {
        match channel {
            0 => &mut self.red,
            1 => &mut self.green,
            _ => &mut self.blue,
        }
    }
}

/// Caps the work a histogram does on large scans.
fn sample_stride(image: &RgbaImage) -> usize {
    (image.total_pixels() / 200_000).max(1)
}

/// Chunk size that keeps every chunk boundary on a sampling boundary.
///
/// Parallel chunks must start at a multiple of `stride`, otherwise each chunk
/// restarts the sampling phase and the sample set differs from a single scan.
fn sample_chunk_size(stride: usize) -> usize {
    const TARGET: usize = 1 << 17;
    (TARGET / stride).max(1) * stride
}

/// Counts the sampled source levels in parallel.
///
/// The per-chunk counts are merged in chunk order so the result is identical
/// to a single-threaded scan.
fn sample_counts(pixels: &[[u8; 4]], stride: usize) -> [[u32; 256]; 3] {
    if pixels.len() < PARALLEL_PIXEL_THRESHOLD {
        let mut counts = [[0u32; 256]; 3];
        count_chunk(pixels, stride, &mut counts);
        return counts;
    }
    let chunk_size = sample_chunk_size(stride);
    let partials: Vec<[[u32; 256]; 3]> = pixels
        .par_chunks(chunk_size)
        .map(|chunk| {
            let mut local = [[0u32; 256]; 3];
            count_chunk(chunk, stride, &mut local);
            local
        })
        .collect();
    let mut counts = [[0u32; 256]; 3];
    for partial in partials {
        for (channel, source) in partial.iter().enumerate() {
            for (level, count) in source.iter().enumerate() {
                counts[channel][level] += count;
            }
        }
    }
    counts
}

fn count_chunk(pixels: &[[u8; 4]], stride: usize, counts: &mut [[u32; 256]; 3]) {
    for pixel in pixels.iter().step_by(stride) {
        counts[0][pixel[0] as usize] += 1;
        counts[1][pixel[1] as usize] += 1;
        counts[2][pixel[2] as usize] += 1;
    }
}

/// Rec. 709 luma weights for gamma-encoded channels.
const LUMA_WEIGHTS: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Spreads one source level's count uniformly over the output levels it covers.
fn spread_interval(histogram: &mut [f32; 256], low: f32, high: f32, weight: f32) {
    let low = low.clamp(0.0, 1.0) * 255.0;
    let high = high.clamp(0.0, 1.0) * 255.0;
    let (low, high) = if low <= high {
        (low, high)
    } else {
        (high, low)
    };
    let width = high - low;
    if width <= 1e-6 {
        histogram[(low.round() as usize).min(255)] += weight;
        return;
    }
    let first = low.floor() as usize;
    let last = (high.floor() as usize).min(255);
    for (bin, slot) in histogram.iter_mut().enumerate().take(last + 1).skip(first) {
        let start = low.max(bin as f32);
        let end = high.min(bin as f32 + 1.0);
        let overlap = (end - start).max(0.0);
        if overlap > 0.0 {
            *slot += weight * overlap / width;
        }
    }
}

/// Integer crop rectangle in source-image coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl CropRect {
    pub fn clamped(self, image_width: u32, image_height: u32) -> Option<Self> {
        let x = self.x.min(image_width.saturating_sub(1));
        let y = self.y.min(image_height.saturating_sub(1));
        let width = self.width.min(image_width - x);
        let height = self.height.min(image_height - y);
        (width > 0 && height > 0).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }
}

/// A crop as the user draws it: each edge is a fraction of the rotated
/// photo, from 0 at the left or top to 1 at the right or bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropSelection {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Smallest crop side in pixels. A smaller selection keeps the old crop.
pub const MIN_CROP_SIZE: u32 = 8;

impl CropSelection {
    /// The whole photo.
    pub const FULL: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 1.0,
        bottom: 1.0,
    };

    /// The selection of `crop` in a rotated photo of `size` pixels.
    pub fn of_crop(crop: CropRect, (width, height): (u32, u32)) -> Self {
        let width = width.max(1) as f32;
        let height = height.max(1) as f32;
        Self {
            left: crop.x as f32 / width,
            top: crop.y as f32 / height,
            right: (crop.x + crop.width) as f32 / width,
            bottom: (crop.y + crop.height) as f32 / height,
        }
    }

    /// An error unless the edges lie in the photo and in the right order.
    pub fn checked(self) -> CoreResult<Self> {
        let ordered = |low: f32, high: f32| 0.0 <= low && low < high && high <= 1.0;
        if ordered(self.left, self.right) && ordered(self.top, self.bottom) {
            Ok(self)
        } else {
            Err(CoreError::InvalidValue(
                "left must be less than right and top less than bottom, all from 0 to 1".to_owned(),
            ))
        }
    }

    /// The part of a photo of `size` pixels, at least one pixel large.
    pub fn to_part(self, (width, height): (u32, u32)) -> CropRect {
        let side = |low: f32, high: f32, length: u32| {
            let start = ((low.clamp(0.0, 1.0) * length as f32) as u32).min(length - 1);
            let end = (high.clamp(0.0, 1.0) * length as f32).round() as u32;
            (start, end.saturating_sub(start).max(1))
        };
        let (x, width) = side(self.left, self.right, width.max(1));
        let (y, height) = side(self.top, self.bottom, height.max(1));
        CropRect {
            x,
            y,
            width,
            height,
        }
    }

    /// The crop in pixels of a rotated photo of `size` pixels, or `None`
    /// when a side is shorter than [`MIN_CROP_SIZE`].
    pub fn to_crop(self, (source_width, source_height): (u32, u32)) -> Option<CropRect> {
        let width = source_width.max(1) as f32;
        let height = source_height.max(1) as f32;
        let left = (self.left.clamp(0.0, 1.0) * width).round() as u32;
        let top = (self.top.clamp(0.0, 1.0) * height).round() as u32;
        let right = (self.right.clamp(0.0, 1.0) * width).round() as u32;
        let bottom = (self.bottom.clamp(0.0, 1.0) * height).round() as u32;
        let x = left.min(source_width.saturating_sub(1));
        let y = top.min(source_height.saturating_sub(1));
        let width = right.saturating_sub(x);
        let height = bottom.saturating_sub(y);
        (width >= MIN_CROP_SIZE && height >= MIN_CROP_SIZE).then_some(CropRect {
            x,
            y,
            width,
            height,
        })
    }

    /// The selection after the photo mirrors on `flip`.
    pub fn flipped(self, flip: Flip) -> Self {
        match flip {
            Flip::Horizontal => Self {
                left: 1.0 - self.right,
                right: 1.0 - self.left,
                ..self
            },
            Flip::Vertical => Self {
                top: 1.0 - self.bottom,
                bottom: 1.0 - self.top,
                ..self
            },
        }
    }

    /// The selection after the photo gets the flips of `edits`, or loses
    /// them.
    fn flipped_like(mut self, edits: &EditSettings) -> Self {
        if edits.flip_horizontal {
            self = self.flipped(Flip::Horizontal);
        }
        if edits.flip_vertical {
            self = self.flipped(Flip::Vertical);
        }
        self
    }

    /// The selection after the photo changes from the rotation and flips of
    /// `before` to those of `after`, so that it keeps its content.
    /// `photo_size` is the size before any rotation.
    pub fn oriented_like(
        self,
        photo_size: (u32, u32),
        before: &EditSettings,
        after: &EditSettings,
    ) -> Self {
        let mut selection = self.flipped_like(before);
        if before.rotation != after.rotation {
            selection = selection.turned(photo_size, before.rotation, after.rotation);
        }
        selection.flipped_like(after)
    }

    /// The selection after the photo turns from `before` to `after` degrees
    /// clockwise, as the viewer sees it. `photo_size` is the size before
    /// any rotation. The selection keeps its size in photo pixels and
    /// shrinks only to stay inside the turned photo, so it has no empty
    /// corners.
    pub fn turned(self, (photo_width, photo_height): (u32, u32), before: f32, after: f32) -> Self {
        let canvas = |degrees: f32| {
            let (width, height) = RgbaImage::rotated_dimensions(photo_width, photo_height, degrees);
            (width as f32, height as f32)
        };
        let (old_canvas, new_canvas) = (canvas(before), canvas(after));
        let delta = (after - before).to_radians();
        let (sin, cos) = delta.sin_cos();
        let offset = (
            ((self.left + self.right) * 0.5 - 0.5) * old_canvas.0,
            ((self.top + self.bottom) * 0.5 - 0.5) * old_canvas.1,
        );
        let mut center = (
            offset.0 * cos - offset.1 * sin,
            offset.0 * sin + offset.1 * cos,
        );
        let mut size = (
            (self.right - self.left) * old_canvas.0,
            (self.bottom - self.top) * old_canvas.1,
        );
        if ((after - before) / 90.0).round().rem_euclid(2.0) == 1.0 {
            size = (size.1, size.0);
        }

        let (sin, cos) = after.to_radians().sin_cos();
        let half_photo = (
            photo_width as f32 / 2.0 + 0.5,
            photo_height as f32 / 2.0 + 0.5,
        );
        let inside = |(x, y): (f32, f32)| {
            let across = x * cos + y * sin;
            let down = -x * sin + y * cos;
            across.abs() <= half_photo.0 && down.abs() <= half_photo.1
        };
        let corners_inside = |center: (f32, f32), size: (f32, f32)| {
            let half = (size.0 / 2.0, size.1 / 2.0);
            [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .into_iter()
                .all(|(x, y)| inside((center.0 + x * half.0, center.1 + y * half.1)))
        };
        // The turned photo is convex and holds the canvas centre, so a binary
        // search finds the largest fitting step.
        let largest = |fits: &dyn Fn(f32) -> bool| {
            if fits(1.0) {
                return 1.0;
            }
            let (mut low, mut high) = (0.0_f32, 1.0_f32);
            for _ in 0..24 {
                let middle = (low + high) / 2.0;
                if fits(middle) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            low
        };
        let step = largest(&|step| inside((center.0 * step, center.1 * step)));
        center = (center.0 * step, center.1 * step);
        let step = largest(&|step| corners_inside(center, (size.0 * step, size.1 * step)));
        size = (size.0 * step, size.1 * step);

        let edge =
            |center: f32, half: f32, canvas: f32| (0.5 + (center + half) / canvas).clamp(0.0, 1.0);
        Self {
            left: edge(center.0, -size.0 / 2.0, new_canvas.0),
            top: edge(center.1, -size.1 / 2.0, new_canvas.1),
            right: edge(center.0, size.0 / 2.0, new_canvas.0),
            bottom: edge(center.1, size.1 / 2.0, new_canvas.1),
        }
    }
}

/// The part of a crop selection that a drag moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropHandle {
    /// No part: the drag draws a new selection.
    New,
    /// The whole selection.
    Move,
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

/// A drag that changes a crop selection. Positions are fractions of the
/// rotated photo, as in [`CropSelection`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropDrag {
    pub handle: CropHandle,
    /// The selection before the drag.
    pub origin: Option<CropSelection>,
    /// Where the drag started.
    pub anchor: (f32, f32),
}

impl CropDrag {
    /// The selection when the drag is at `pointer`. It stays inside the photo
    /// and is not smaller than `smallest`. A new selection starts only after
    /// the drag covers half of `smallest` in one direction; before that it is
    /// a click, which changes nothing.
    pub fn selection_at(self, pointer: (f32, f32), smallest: (f32, f32)) -> Option<CropSelection> {
        use CropHandle::*;
        let pointer = (pointer.0.clamp(0.0, 1.0), pointer.1.clamp(0.0, 1.0));
        let smallest = (smallest.0.min(0.5), smallest.1.min(0.5));
        let delta = (pointer.0 - self.anchor.0, pointer.1 - self.anchor.1);
        let mut selection = match (self.handle, self.origin) {
            (New, _) | (_, None) => {
                if delta.0.abs() < smallest.0 / 2.0 && delta.1.abs() < smallest.1 / 2.0 {
                    return self.origin;
                }
                CropSelection {
                    left: self.anchor.0,
                    top: self.anchor.1,
                    right: pointer.0,
                    bottom: pointer.1,
                }
            }
            (Move, Some(origin)) => {
                let across = delta.0.clamp(-origin.left, 1.0 - origin.right);
                let down = delta.1.clamp(-origin.top, 1.0 - origin.bottom);
                CropSelection {
                    left: origin.left + across,
                    top: origin.top + down,
                    right: origin.right + across,
                    bottom: origin.bottom + down,
                }
            }
            (handle, Some(mut selection)) => {
                if matches!(handle, NorthWest | West | SouthWest) {
                    selection.left = pointer.0;
                }
                if matches!(handle, NorthEast | East | SouthEast) {
                    selection.right = pointer.0;
                }
                if matches!(handle, NorthWest | North | NorthEast) {
                    selection.top = pointer.1;
                }
                if matches!(handle, SouthWest | South | SouthEast) {
                    selection.bottom = pointer.1;
                }
                selection
            }
        };
        let side = |from: f32, to: f32, smallest: f32| {
            let (low, high) = (from.min(to).clamp(0.0, 1.0), from.max(to).clamp(0.0, 1.0));
            let length = (high - low).max(smallest);
            let low = low.min(1.0 - length);
            (low, low + length)
        };
        (selection.left, selection.right) = side(selection.left, selection.right, smallest.0);
        (selection.top, selection.bottom) = side(selection.top, selection.bottom, smallest.1);
        Some(selection)
    }
}

/// Normalizes a clockwise angle into `0..360`.
pub fn normalized_rotation(degrees: f32) -> f32 {
    if !degrees.is_finite() {
        return 0.0;
    }
    let normalized = degrees.rem_euclid(360.0);
    if 360.0 - normalized <= 1e-4 {
        0.0
    } else {
        normalized
    }
}

/// True when an angle is a no-op for the viewer.
pub fn rotation_is_identity(degrees: f32) -> bool {
    let normalized = normalized_rotation(degrees);
    normalized <= 1e-4
}

/// A mirror axis of the photo as the viewer shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flip {
    /// Mirrors left to right.
    Horizontal,
    /// Mirrors top to bottom.
    Vertical,
}

/// All adjustments for one photo.
///
/// Geometry applies in this order: rotation, flip, crop. Tone and color
/// adjustments apply last. A flip mirrors the rotated photo, so a stitched
/// panorama, which gets its frames already rotated, keeps the flip of its
/// first frame.
#[derive(Clone, Debug, PartialEq)]
pub struct EditSettings {
    pub invert: bool,
    pub monochrome: bool,
    pub film_base: Option<[u8; 3]>,
    pub exposure: f32,
    pub contrast: f32,
    pub levels: Levels,
    pub curves: Curves,
    pub crop: Option<CropRect>,
    /// Clockwise rotation in degrees, applied first.
    pub rotation: f32,
    /// Mirrors the rotated photo left to right.
    pub flip_horizontal: bool,
    /// Mirrors the rotated photo top to bottom.
    pub flip_vertical: bool,
}

impl Default for EditSettings {
    fn default() -> Self {
        Self {
            invert: false,
            monochrome: false,
            film_base: None,
            exposure: 0.0,
            contrast: 0.0,
            levels: Levels::default(),
            curves: Curves::default(),
            crop: None,
            rotation: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
        }
    }
}

impl EditSettings {
    pub fn sanitized(mut self) -> Self {
        self.exposure = clamp(self.exposure, EXPOSURE_RANGE);
        self.contrast = clamp(self.contrast, CONTRAST_RANGE);
        self.levels = self.levels.sanitized();
        self.curves = self.curves.sanitized();
        self.rotation = normalized_rotation(self.rotation);
        self
    }

    /// These settings without levels and curves: they give the tones that
    /// the black and white points of the levels select from.
    pub fn before_levels(&self) -> Self {
        Self {
            levels: Levels::default(),
            curves: Curves::default(),
            ..self.clone()
        }
    }

    pub fn is_identity(&self) -> bool {
        self.tone_is_identity() && self.crop.is_none() && self.orientation_is_identity()
    }

    /// True when rotation and flips leave the photo as it is.
    pub(crate) fn orientation_is_identity(&self) -> bool {
        rotation_is_identity(self.rotation) && !self.flip_horizontal && !self.flip_vertical
    }

    /// True when both settings give the same rotation and flips.
    pub fn same_orientation(&self, other: &Self) -> bool {
        self.rotation.to_bits() == other.rotation.to_bits()
            && self.flip_horizontal == other.flip_horizontal
            && self.flip_vertical == other.flip_vertical
    }

    /// True when both settings give the same tone and color adjustments.
    pub fn same_tones(&self, other: &Self) -> bool {
        self.clone().with_geometry_of(other) == *other
    }

    /// These tones and colors with the crop, rotation and flips of `other`.
    pub fn with_geometry_of(self, other: &Self) -> Self {
        Self {
            crop: other.crop,
            rotation: other.rotation,
            flip_horizontal: other.flip_horizontal,
            flip_vertical: other.flip_vertical,
            ..self
        }
    }

    /// The crop of these settings moved to the rotation and flips of `other`,
    /// so that it keeps its content. It shrinks where it would leave the
    /// turned photo, but is never lost. `photo_size` is the size before any
    /// rotation.
    pub fn crop_oriented_like(
        &self,
        other: &Self,
        photo_size @ (width, height): (u32, u32),
    ) -> Option<CropRect> {
        let size = |edits: &Self| RgbaImage::rotated_dimensions(width, height, edits.rotation);
        let (before, after) = (size(self), size(other));
        let crop = self.crop?.clamped(before.0, before.1)?;
        let selection = CropSelection::of_crop(crop, before).oriented_like(photo_size, self, other);
        Some(
            selection
                .to_crop(after)
                .unwrap_or_else(|| selection.to_part(after)),
        )
    }

    /// True when exactly one flip is on. Then the viewer sees the rotation
    /// turn counterclockwise.
    fn mirrored(&self) -> bool {
        self.flip_horizontal != self.flip_vertical
    }

    /// Clockwise rotation in degrees as the viewer sees it, after the flips.
    pub fn view_rotation(&self) -> f32 {
        if self.mirrored() {
            normalized_rotation(-self.rotation)
        } else {
            normalized_rotation(self.rotation)
        }
    }

    /// Sets the rotation so that the viewer sees the photo turned clockwise
    /// by `degrees`.
    pub fn set_view_rotation(&mut self, degrees: f32) {
        self.rotation = if self.mirrored() {
            normalized_rotation(-degrees)
        } else {
            normalized_rotation(degrees)
        };
    }

    /// Mirrors the photo as the viewer sees it. The crop mirrors with it, so
    /// it keeps the same content. `oriented_size` is the photo size after the
    /// rotation.
    pub fn toggle_flip(&mut self, flip: Flip, (width, height): (u32, u32)) {
        let crop = self.crop.and_then(|crop| crop.clamped(width, height));
        match flip {
            Flip::Horizontal => {
                self.flip_horizontal = !self.flip_horizontal;
                self.crop = crop.map(|crop| CropRect {
                    x: width - crop.x - crop.width,
                    ..crop
                });
            }
            Flip::Vertical => {
                self.flip_vertical = !self.flip_vertical;
                self.crop = crop.map(|crop| CropRect {
                    y: height - crop.y - crop.height,
                    ..crop
                });
            }
        }
    }

    /// The same edits for a copy of the image scaled by `factor`, such as a
    /// preview. Only the crop is in pixels and changes.
    pub fn scaled(&self, factor: f64) -> Self {
        let scale = |value: u32| (f64::from(value) * factor).round() as u32;
        Self {
            crop: self.crop.map(|crop| CropRect {
                x: scale(crop.x),
                y: scale(crop.y),
                width: scale(crop.width).max(1),
                height: scale(crop.height).max(1),
            }),
            ..self.clone()
        }
    }

    fn tone_is_identity(&self) -> bool {
        !self.invert
            && !self.monochrome
            && self.film_base.is_none()
            && self.exposure.abs() <= f32::EPSILON
            && self.contrast.abs() <= f32::EPSILON
            && self.levels.is_identity()
            && self.curves.is_identity()
    }

    /// Sets the levels so that a sampled source color becomes pure black or
    /// pure white, which stretches the tones between the two picked points
    /// over the full output range.
    ///
    /// A color photo gets one value per channel, so the picked tone also
    /// becomes neutral. A monochrome photo sets the gray levels from the luma
    /// that the color pipeline produces for the sample.
    pub fn set_tone_point(&mut self, point: TonePoint, sample: [f32; 3]) {
        let settings = self.clone().sanitized();
        if settings.monochrome {
            let rgb_tangents = settings.curves.rgb.tangents();
            let luma: f32 = (0..3)
                .map(|channel| {
                    let (_, curve) = channel_parts(&settings, channel);
                    let value = channel_transform(
                        &settings,
                        channel,
                        sample[channel],
                        &curve.tangents(),
                        &rgb_tangents,
                    );
                    LUMA_WEIGHTS[channel] * value
                })
                .sum();
            self.levels.gray.set_end(point, luma);
        } else {
            let levels = [
                &mut self.levels.red,
                &mut self.levels.green,
                &mut self.levels.blue,
            ];
            for (channel, (levels, value)) in levels.into_iter().zip(sample).enumerate() {
                levels.set_end(point, levels_input(&settings, channel, value));
            }
        }
    }

    /// Applies all adjustments at full resolution.
    pub fn develop(&self, image: &RgbaImage) -> RgbaImage {
        if self.is_identity() {
            return image.clone();
        }
        let prepared = self.prepared(image);
        self.develop_exact(prepared.as_ref())
    }

    /// Applies tone and color adjustments to an image that is already prepared
    /// for display. Rotation and cropping are ignored.
    pub fn develop_tone(&self, image: &RgbaImage) -> RgbaImage {
        self.develop_exact(image)
    }

    /// The source image after rotation and flips, without the crop.
    pub fn oriented<'a>(&self, image: &'a RgbaImage) -> Cow<'a, RgbaImage> {
        let rotated = self.rotated(image);
        if !self.flip_horizontal && !self.flip_vertical {
            return rotated;
        }
        let mut oriented = rotated.into_owned();
        self.flip(&mut oriented);
        Cow::Owned(oriented)
    }

    /// The source image after rotation, flips and cropping, before tone
    /// adjustments.
    pub fn prepared<'a>(&self, image: &'a RgbaImage) -> Cow<'a, RgbaImage> {
        let rotated = self.rotated(image);
        let (width, height) = (rotated.width(), rotated.height());
        let Some(crop) = self.crop.and_then(|crop| crop.clamped(width, height)) else {
            return match rotated {
                Cow::Borrowed(image) => self.oriented(image),
                Cow::Owned(mut image) => {
                    self.flip(&mut image);
                    Cow::Owned(image)
                }
            };
        };
        // The crop is in flipped coordinates. Cropping the mirrored region
        // first means only the small result is flipped.
        let x = if self.flip_horizontal {
            width - crop.x - crop.width
        } else {
            crop.x
        };
        let y = if self.flip_vertical {
            height - crop.y - crop.height
        } else {
            crop.y
        };
        let mut cropped = rotated.as_ref().cropped(x, y, crop.width, crop.height);
        self.flip(&mut cropped);
        Cow::Owned(cropped)
    }

    fn rotated<'a>(&self, image: &'a RgbaImage) -> Cow<'a, RgbaImage> {
        if rotation_is_identity(self.rotation) {
            Cow::Borrowed(image)
        } else {
            Cow::Owned(image.rotated(normalized_rotation(self.rotation)))
        }
    }

    fn flip(&self, image: &mut RgbaImage) {
        if self.flip_horizontal {
            image.flip_horizontal();
        }
        if self.flip_vertical {
            image.flip_vertical();
        }
    }

    fn develop_exact(&self, image: &RgbaImage) -> RgbaImage {
        if self.tone_is_identity() {
            return image.clone();
        }
        let settings = self.clone().sanitized();
        let luts = [
            channel_lut(&settings, 0),
            channel_lut(&settings, 1),
            channel_lut(&settings, 2),
        ];
        let gray_lut = settings
            .monochrome
            .then(|| gray_lut(&settings.levels.gray, &settings.curves.gray));
        let mut pixels = image.pixels().to_vec();
        let row_bytes = image.width() as usize * 4;
        let apply = |row: &mut [u8]| apply_luts(row, &luts, gray_lut.as_ref());
        if pixels.len() >= PARALLEL_PIXEL_THRESHOLD {
            pixels.par_chunks_mut(row_bytes).for_each(apply);
        } else {
            pixels.chunks_mut(row_bytes).for_each(apply);
        }
        RgbaImage::new(image.width(), image.height(), pixels).expect("developed image keeps size")
    }

    /// Counts the tones an image will have after these settings are applied.
    ///
    /// A direct count of the developed 8-bit pixels shows empty output levels
    /// whenever exposure or contrast stretches the range, because each 8-bit
    /// input level lands on a single 8-bit output level. Here every source
    /// level is treated as covering the continuous range between its two
    /// quantisation boundaries, so its count spreads over all output levels
    /// that range touches.
    pub fn histogram(&self, image: &RgbaImage) -> Histogram {
        if self.tone_is_identity() {
            return Histogram::from_image(image);
        }
        let settings = self.clone().sanitized();
        let stride = sample_stride(image);
        if settings.monochrome {
            settings.monochrome_histogram(image, stride)
        } else {
            settings.color_histogram(image, stride)
        }
    }

    fn color_histogram(&self, image: &RgbaImage, stride: usize) -> Histogram {
        let source = sample_counts(image.pixels().as_chunks::<4>().0, stride);
        let mut histogram = Histogram::default();
        for (channel, counts) in source.iter().enumerate() {
            let intervals = channel_intervals(self, channel);
            let target = histogram.channel_mut(channel);
            for (value, count) in counts.iter().copied().enumerate() {
                if count > 0 {
                    let (low, high) = intervals[value];
                    spread_interval(target, low, high, count as f32);
                }
            }
        }
        histogram
    }

    fn monochrome_histogram(&self, image: &RgbaImage, stride: usize) -> Histogram {
        let intervals = [
            channel_intervals(self, 0),
            channel_intervals(self, 1),
            channel_intervals(self, 2),
        ];
        let tangents = self.curves.gray.tangents();
        let pixels = image.pixels().as_chunks::<4>().0;
        let scan = |chunk: &[[u8; 4]], local: &mut [f32; 256]| {
            for pixel in chunk.iter().step_by(stride) {
                let mut low = 0.0;
                let mut high = 0.0;
                for (channel, weight) in LUMA_WEIGHTS.iter().copied().enumerate() {
                    let (channel_low, channel_high) = intervals[channel][pixel[channel] as usize];
                    low += weight * channel_low;
                    high += weight * channel_high;
                }
                let low = gray_transform(&self.levels.gray, &self.curves.gray, low, &tangents);
                let high = gray_transform(&self.levels.gray, &self.curves.gray, high, &tangents);
                spread_interval(local, low, high, 1.0);
            }
        };

        let mut red = [0.0f32; 256];
        if pixels.len() < PARALLEL_PIXEL_THRESHOLD {
            scan(pixels, &mut red);
        } else {
            let chunk_size = sample_chunk_size(stride);
            let partials: Vec<[f32; 256]> = pixels
                .par_chunks(chunk_size)
                .map(|chunk| {
                    let mut local = [0.0f32; 256];
                    scan(chunk, &mut local);
                    local
                })
                .collect();
            for partial in partials {
                for (total, value) in red.iter_mut().zip(partial) {
                    *total += value;
                }
            }
        }
        Histogram {
            red,
            green: red,
            blue: red,
        }
    }
}

fn apply_luts(row: &mut [u8], luts: &[[u8; 256]; 3], gray_lut: Option<&[u8; 256]>) {
    for chunk in row.as_chunks_mut::<4>().0 {
        let r = luts[0][chunk[0] as usize];
        let g = luts[1][chunk[1] as usize];
        let b = luts[2][chunk[2] as usize];
        match gray_lut {
            Some(gray_lut) => {
                // Fixed-point Rec. 709 weights: 0.2126/0.7152/0.0722 scaled by 2^16,
                // rounded to the nearest level.
                let luma =
                    (13933 * r as u32 + 46871 * g as u32 + 4732 * b as u32 + (1 << 15)) >> 16;
                let value = gray_lut[luma as usize];
                chunk[0] = value;
                chunk[1] = value;
                chunk[2] = value;
            }
            None => {
                chunk[0] = r;
                chunk[1] = g;
                chunk[2] = b;
            }
        }
    }
}

/// Estimates the film base from the bright edge of the frame.
///
/// The unexposed border is the brightest part of a negative, so the 90th
/// percentile of the outer band ignores the dark film rebate and dust.
pub fn suggest_film_base(image: &RgbaImage) -> [u8; 3] {
    let width = image.width();
    let height = image.height();
    let band = ((width.min(height) as f32 * 0.03).round() as u32).max(1);
    let step = (width.max(height) as usize / 2048).max(1);
    let mut channels: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut consider = |x: u32, y: u32| {
        let pixel = image.pixel(x, y);
        if pixel[3] == 0 {
            return;
        }
        for (channel, values) in channels.iter_mut().enumerate() {
            values.push(pixel[channel]);
        }
    };
    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            if x < band || y < band || x + band >= width || y + band >= height {
                consider(x, y);
            }
            x += step as u32;
        }
        y += step as u32;
    }
    let mut out = [0u8; 3];
    for (channel, values) in channels.iter_mut().enumerate() {
        if values.is_empty() {
            continue;
        }
        values.sort_unstable();
        let index = values.len().saturating_sub(1) * 9 / 10;
        out[channel] = values[index];
    }
    out
}

/// Mean color of the opaque pixels in a square around a point, in `0..=1`.
///
/// One pixel would pick up film grain or dust, so pickers average a small area.
pub fn sample_color(image: &RgbaImage, x: u32, y: u32, radius: u32) -> Option<[f32; 3]> {
    if image.width() == 0 || image.height() == 0 {
        return None;
    }
    let x = x.min(image.width() - 1);
    let y = y.min(image.height() - 1);
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for sy in y.saturating_sub(radius)..=(y + radius).min(image.height() - 1) {
        for sx in x.saturating_sub(radius)..=(x + radius).min(image.width() - 1) {
            let pixel = image.pixel(sx, sy);
            if pixel[3] == 0 {
                continue;
            }
            for channel in 0..3 {
                sum[channel] += pixel[channel] as u64;
            }
            count += 1;
        }
    }
    (count > 0).then(|| sum.map(|total| total as f32 / (count as f32 * 255.0)))
}

fn channel_lut(settings: &EditSettings, channel: usize) -> [u8; 256] {
    let (_, curve) = channel_parts(settings, channel);
    let tangents = curve.tangents();
    let rgb_tangents = settings.curves.rgb.tangents();
    let mut lut = [0u8; 256];
    for (value, slot) in lut.iter_mut().enumerate() {
        let normalized = channel_transform(
            settings,
            channel,
            value as f32 / 255.0,
            &tangents,
            &rgb_tangents,
        );
        *slot = (normalized.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    lut
}

/// The continuous output range that each source level covers after adjustment.
fn channel_intervals(settings: &EditSettings, channel: usize) -> [(f32, f32); 256] {
    let (_, curve) = channel_parts(settings, channel);
    let tangents = curve.tangents();
    let rgb_tangents = settings.curves.rgb.tangents();
    let mut intervals = [(0.0, 0.0); 256];
    for (value, slot) in intervals.iter_mut().enumerate() {
        let low = ((value as f32 - 0.5) / 255.0).clamp(0.0, 1.0);
        let high = ((value as f32 + 0.5) / 255.0).clamp(0.0, 1.0);
        let first = channel_transform(settings, channel, low, &tangents, &rgb_tangents);
        let second = channel_transform(settings, channel, high, &tangents, &rgb_tangents);
        *slot = if first <= second {
            (first, second)
        } else {
            (second, first)
        };
    }
    intervals
}

fn channel_parts(settings: &EditSettings, channel: usize) -> (ChannelLevels, &ToneCurve) {
    let levels = match channel {
        0 => settings.levels.red,
        1 => settings.levels.green,
        _ => settings.levels.blue,
    };
    let curve = match channel {
        0 => &settings.curves.red,
        1 => &settings.curves.green,
        _ => &settings.curves.blue,
    };
    (levels, curve)
}

/// A channel value after inversion, contrast and exposure: the input of levels.
fn levels_input(settings: &EditSettings, channel: usize, mut normalized: f32) -> f32 {
    if settings.invert {
        // The film base is the clearest part of the negative and marks scene
        // black. Dividing by it removes the orange mask per channel, so the
        // base maps to black and dense areas map to white after inversion.
        if let Some(base) = settings.film_base {
            let base = (base[channel] as f32 / 255.0).max(1e-4);
            normalized = (normalized / base).clamp(0.0, 1.0);
        }
        normalized = 1.0 - normalized;
    }
    // Three stops of slope keeps every slider step visually even, including
    // at the ends of the range.
    let contrast = 2f32.powf(3.0 * settings.contrast);
    normalized = (normalized - 0.5) * contrast + 0.5;
    normalized * 2f32.powf(settings.exposure)
}

fn channel_transform(
    settings: &EditSettings,
    channel: usize,
    normalized: f32,
    curve_tangents: &[f32],
    rgb_tangents: &[f32],
) -> f32 {
    let (levels, curve) = channel_parts(settings, channel);
    let mut normalized = levels.apply(levels_input(settings, channel, normalized));
    normalized = curve.evaluate_with(normalized, curve_tangents);
    settings.curves.rgb.evaluate_with(normalized, rgb_tangents)
}

fn gray_transform(levels: &ChannelLevels, curve: &ToneCurve, value: f32, tangents: &[f32]) -> f32 {
    curve.evaluate_with(levels.apply(value), tangents)
}

fn gray_lut(levels: &ChannelLevels, curve: &ToneCurve) -> [u8; 256] {
    let tangents = curve.tangents();
    let mut lut = [0u8; 256];
    for (value, slot) in lut.iter_mut().enumerate() {
        let normalized = gray_transform(levels, curve, value as f32 / 255.0, &tangents);
        *slot = (normalized.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    lut
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    use super::*;

    /// One display frame at 60 Hz.
    const FRAME_BUDGET: Duration = Duration::from_micros(16_667);

    fn patterned_image(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let noise = x.wrapping_mul(31) ^ y.wrapping_mul(17);
            [noise as u8, (noise >> 8) as u8, (noise >> 16) as u8, 255]
        })
    }

    fn representative_settings(contrast: f32, exposure: f32) -> EditSettings {
        EditSettings {
            invert: true,
            monochrome: true,
            film_base: Some([190, 140, 100]),
            exposure,
            contrast,
            levels: Levels {
                red: ChannelLevels {
                    black: 0.03,
                    white: 0.92,
                    gamma: 1.05,
                },
                ..Levels::default()
            },
            ..EditSettings::default()
        }
    }

    fn best_of(samples: usize, mut run: impl FnMut()) -> Duration {
        run();
        (0..samples)
            .map(|_| {
                let start = Instant::now();
                run();
                start.elapsed()
            })
            .min()
            .unwrap_or_default()
    }

    #[test]
    #[ignore = "performance test; run with `just perf`"]
    fn preview_tone_adjustments_render_within_a_frame() {
        let image = patterned_image(3072, 2048);
        let settings = representative_settings(0.3, 0.35);
        let best = best_of(6, || {
            black_box(settings.develop(&image));
        });
        assert!(
            best < FRAME_BUDGET,
            "tone preview took {best:?}, above the {FRAME_BUDGET:?} frame budget"
        );
    }

    #[test]
    fn a_fine_exposure_step_changes_a_pixel_by_at_most_one_level() {
        let image = RgbaImage::filled(1, 1, [128, 128, 128, 255]);
        let base = EditSettings::default().develop(&image).pixel(0, 0)[0];
        let nudged = EditSettings {
            exposure: 0.01,
            ..EditSettings::default()
        }
        .develop(&image)
        .pixel(0, 0)[0];
        assert!(base.abs_diff(nudged) <= 1);
    }

    #[test]
    fn a_fine_contrast_step_stays_near_the_original() {
        let image = RgbaImage::from_fn(256, 1, |x, _| [x as u8, x as u8, x as u8, 255]);
        let base = EditSettings {
            contrast: 1.0,
            ..EditSettings::default()
        }
        .develop(&image);
        let nudged = EditSettings {
            contrast: 0.995,
            ..EditSettings::default()
        }
        .develop(&image);
        let worst = base
            .pixels()
            .iter()
            .zip(nudged.pixels())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(worst <= 8, "contrast step moved a channel by {worst}");
    }

    #[test]
    fn a_fine_levels_step_changes_a_pixel_by_at_most_one_level() {
        let image = RgbaImage::from_fn(256, 1, |x, _| [x as u8, x as u8, x as u8, 255]);
        for (before, after) in [
            (
                ChannelLevels {
                    black: 0.2,
                    ..ChannelLevels::default()
                },
                ChannelLevels {
                    black: 0.201,
                    ..ChannelLevels::default()
                },
            ),
            (
                ChannelLevels {
                    white: 0.8,
                    ..ChannelLevels::default()
                },
                ChannelLevels {
                    white: 0.799,
                    ..ChannelLevels::default()
                },
            ),
            (
                ChannelLevels {
                    gamma: 1.0,
                    ..ChannelLevels::default()
                },
                ChannelLevels {
                    gamma: 1.001,
                    ..ChannelLevels::default()
                },
            ),
        ] {
            let first = EditSettings {
                levels: Levels {
                    red: before,
                    ..Levels::default()
                },
                ..EditSettings::default()
            }
            .develop(&image);
            let second = EditSettings {
                levels: Levels {
                    red: after,
                    ..Levels::default()
                },
                ..EditSettings::default()
            }
            .develop(&image);
            let worst = first
                .pixels()
                .iter()
                .zip(second.pixels())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(worst <= 1, "levels step moved a channel by {worst}");
        }
    }

    #[test]
    fn inversion_flips_the_value() {
        let image = RgbaImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        let settings = EditSettings {
            invert: true,
            ..EditSettings::default()
        };
        let developed = settings.develop(&image);
        assert_eq!(developed.pixel(0, 0), [255, 255, 255, 255]);
        assert_eq!(developed.pixel(1, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn film_base_becomes_black_and_dense_negative_becomes_white() {
        let image = RgbaImage::from_fn(3, 1, |x, _| match x {
            0 => [120, 80, 40, 255],
            1 => [0, 0, 0, 255],
            _ => [60, 40, 20, 255],
        });
        let settings = EditSettings {
            invert: true,
            film_base: Some([120, 80, 40]),
            ..EditSettings::default()
        };
        let developed = settings.develop(&image);
        assert_eq!(developed.pixel(0, 0), [0, 0, 0, 255]);
        assert_eq!(developed.pixel(1, 0), [255, 255, 255, 255]);
        // Half the base density is a neutral mid grey: the mask is removed.
        let mid = developed.pixel(2, 0);
        assert!(mid[0] == mid[1] && mid[1] == mid[2], "{mid:?}");
        assert!((mid[0] as i32 - 128).abs() <= 1, "{mid:?}");
    }

    #[test]
    fn image_content_darker_than_the_base_keeps_its_tones() {
        let image = RgbaImage::from_fn(64, 1, |x, _| {
            let level = (x * 3) as u8;
            [level, level, level, 255]
        });
        let settings = EditSettings {
            invert: true,
            film_base: Some([200, 200, 200]),
            ..EditSettings::default()
        };
        let developed = settings.develop(&image);
        let distinct: std::collections::BTreeSet<u8> =
            (0..64).map(|x| developed.pixel(x, 0)[0]).collect();
        assert!(distinct.len() > 60, "tones collapsed: {distinct:?}");
    }

    #[test]
    fn monochrome_sets_equal_channels() {
        let image = RgbaImage::filled(1, 1, [200, 40, 10, 255]);
        let settings = EditSettings {
            monochrome: true,
            ..EditSettings::default()
        };
        let pixel = settings.develop(&image).pixel(0, 0);
        assert_eq!(pixel[0], pixel[1]);
        assert_eq!(pixel[1], pixel[2]);
    }

    #[test]
    fn exposure_and_levels_change_the_range() {
        let image = RgbaImage::filled(1, 1, [64, 64, 64, 255]);
        let settings = EditSettings {
            exposure: 1.0,
            levels: Levels {
                red: ChannelLevels {
                    black: 0.0,
                    white: 0.5,
                    gamma: 1.0,
                },
                ..Levels::default()
            },
            ..EditSettings::default()
        };
        let pixel = settings.develop(&image).pixel(0, 0);
        assert_eq!(pixel[0], 255);
        assert_eq!(pixel[1], 128);
    }

    fn sample_of(pixel: [u8; 4]) -> [f32; 3] {
        sample_color(&RgbaImage::filled(1, 1, pixel), 0, 0, 0).expect("opaque sample")
    }

    fn picked(mut settings: EditSettings, dark: [u8; 4], light: [u8; 4]) -> EditSettings {
        settings.set_tone_point(TonePoint::Black, sample_of(dark));
        settings.set_tone_point(TonePoint::White, sample_of(light));
        settings
    }

    #[test]
    fn picked_points_stretch_the_tones_to_the_full_range() {
        let dark = [50, 60, 70, 255];
        let light = [200, 190, 180, 255];
        let mid = [125, 125, 125, 255];
        let image = RgbaImage::from_fn(3, 1, |x, _| [dark, mid, light][x as usize]);
        let developed = picked(EditSettings::default(), dark, light).develop(&image);
        assert_eq!(developed.pixel(0, 0), [0, 0, 0, 255]);
        assert_eq!(developed.pixel(2, 0), [255, 255, 255, 255]);
        let mid = developed.pixel(1, 0);
        assert!(mid[0] > 100 && mid[0] < 160, "{mid:?}");
    }

    #[test]
    fn picked_points_follow_the_inverted_negative() {
        let thin = [60, 40, 30, 255];
        let dense = [180, 120, 90, 255];
        let image = RgbaImage::from_fn(2, 1, |x, _| if x == 0 { thin } else { dense });
        let settings = EditSettings {
            invert: true,
            film_base: Some([200, 140, 100]),
            exposure: 0.3,
            contrast: 0.2,
            ..EditSettings::default()
        };
        // After inversion the dense negative is the dark end of the positive.
        let developed = picked(settings, dense, thin).develop(&image);
        assert_eq!(developed.pixel(0, 0), [255, 255, 255, 255]);
        assert_eq!(developed.pixel(1, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn picked_points_set_the_gray_levels_of_a_monochrome_photo() {
        let dark = [40, 70, 20, 255];
        let light = [210, 180, 230, 255];
        let image = RgbaImage::from_fn(2, 1, |x, _| if x == 0 { dark } else { light });
        let settings = EditSettings {
            monochrome: true,
            ..EditSettings::default()
        };
        let settings = picked(settings, dark, light);
        assert_eq!(settings.levels.red, ChannelLevels::default());
        let developed = settings.develop(&image);
        assert!(developed.pixel(0, 0)[0] <= 1, "{:?}", developed.pixel(0, 0));
        assert!(
            developed.pixel(1, 0)[0] >= 254,
            "{:?}",
            developed.pixel(1, 0)
        );
    }

    #[test]
    fn a_black_point_above_the_white_point_keeps_a_valid_range() {
        let mut settings = EditSettings::default();
        settings.set_tone_point(TonePoint::White, sample_of([100, 100, 100, 255]));
        settings.set_tone_point(TonePoint::Black, sample_of([220, 220, 220, 255]));
        let red = settings.levels.red;
        assert!(red.black < red.white, "{red:?}");
        assert_eq!(settings.clone().sanitized().levels, settings.levels);
    }

    #[test]
    fn sample_color_averages_opaque_pixels_only() {
        let image = RgbaImage::from_fn(3, 3, |x, y| match (x, y) {
            (0, 0) => [255, 255, 255, 0],
            (1, 1) => [90, 90, 90, 255],
            _ => [0, 0, 0, 255],
        });
        let sample = sample_color(&image, 1, 1, 1).expect("opaque pixels");
        assert!(
            (sample[0] - 90.0 / (8.0 * 255.0)).abs() < 1e-6,
            "{sample:?}"
        );
        let corner = sample_color(&image, 0, 0, 0);
        assert_eq!(corner, None);
        let beyond = sample_color(&image, 9, 9, 1).expect("clamped to the last pixel");
        assert_eq!(beyond, [90.0 / (4.0 * 255.0); 3]);
        let tinted = RgbaImage::from_fn(4, 1, |x, _| [10 * x as u8, 51, 255, 255]);
        assert_eq!(
            sample_color(&tinted, 0, 0, 1),
            Some([5.0 / 255.0, 0.2, 1.0])
        );
    }

    #[test]
    fn crop_limits_the_output() {
        let image = RgbaImage::filled(10, 10, [10, 20, 30, 255]);
        let settings = EditSettings {
            crop: Some(CropRect {
                x: 2,
                y: 3,
                width: 4,
                height: 5,
            }),
            ..EditSettings::default()
        };
        let developed = settings.develop(&image);
        assert_eq!((developed.width(), developed.height()), (4, 5));
    }

    #[test]
    fn rotation_happens_before_the_crop() {
        let image = RgbaImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        });
        let settings = EditSettings {
            rotation: 90.0,
            crop: Some(CropRect {
                x: 0,
                y: 1,
                width: 1,
                height: 1,
            }),
            ..EditSettings::default()
        };
        let developed = settings.develop(&image);
        assert_eq!((developed.width(), developed.height()), (1, 1));
        assert_eq!(developed.pixel(0, 0), [0, 0, 255, 255]);
    }

    /// 3x2 frame with a distinct red value per pixel: `10 * (y * 3 + x)`.
    fn numbered_frame() -> RgbaImage {
        RgbaImage::from_fn(3, 2, |x, y| [(10 * (y * 3 + x)) as u8, 0, 0, 255])
    }

    fn reds(image: &RgbaImage) -> Vec<u8> {
        image
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .collect()
    }

    #[test]
    fn flips_mirror_the_rotated_photo() {
        let frame = numbered_frame();
        let horizontal = EditSettings {
            flip_horizontal: true,
            ..EditSettings::default()
        };
        assert_eq!(reds(&horizontal.develop(&frame)), [20, 10, 0, 50, 40, 30]);
        let vertical = EditSettings {
            flip_vertical: true,
            ..EditSettings::default()
        };
        assert_eq!(reds(&vertical.develop(&frame)), [30, 40, 50, 0, 10, 20]);
        // Rotated clockwise the frame is 2x3: [30, 0, 40, 10, 50, 20].
        let rotated_then_flipped = EditSettings {
            rotation: 90.0,
            flip_horizontal: true,
            ..EditSettings::default()
        };
        let developed = rotated_then_flipped.develop(&frame);
        assert_eq!((developed.width(), developed.height()), (2, 3));
        assert_eq!(reds(&developed), [0, 30, 10, 40, 20, 50]);
        assert_eq!(rotated_then_flipped.oriented(&frame).as_ref(), &developed);
    }

    #[test]
    fn the_crop_selects_the_rotated_and_flipped_photo() {
        let frame = numbered_frame();
        let settings = EditSettings {
            rotation: 90.0,
            flip_horizontal: true,
            flip_vertical: true,
            crop: Some(CropRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            }),
            invert: true,
            ..EditSettings::default()
        };
        // Rotated [30, 0 / 40, 10 / 50, 20], both flips [20, 50 / 10, 40 / 0, 30].
        let developed = settings.develop(&frame);
        assert_eq!(reds(&developed), [235, 205, 245, 215]);
    }

    #[test]
    fn a_flip_mirrors_the_crop_and_keeps_its_content() {
        let frame = RgbaImage::from_fn(40, 30, |x, y| [x as u8, y as u8, 0, 255]);
        let mut settings = EditSettings {
            rotation: 90.0,
            crop: Some(CropRect {
                x: 2,
                y: 5,
                width: 10,
                height: 8,
            }),
            ..EditSettings::default()
        };
        let mut expected = settings.develop(&frame);
        settings.toggle_flip(Flip::Horizontal, (30, 40));
        assert_eq!(settings.crop.unwrap().x, 18);
        expected.flip_horizontal();
        assert_eq!(settings.develop(&frame), expected);
        settings.toggle_flip(Flip::Vertical, (30, 40));
        assert_eq!(settings.crop.unwrap().y, 27);
        expected.flip_vertical();
        assert_eq!(settings.develop(&frame), expected);
        assert!(!EditSettings::default().same_orientation(&settings));
    }

    #[test]
    fn a_reoriented_crop_keeps_its_content() {
        let frame = RgbaImage::from_fn(40, 30, |x, y| [x as u8, y as u8, 0, 255]);
        let colors = |settings: &EditSettings| {
            let mut pixels: Vec<[u8; 4]> = settings
                .develop(&frame)
                .pixels()
                .as_chunks::<4>()
                .0
                .to_vec();
            pixels.sort_unstable();
            pixels
        };
        let orientation = |rotation, flip_horizontal, flip_vertical| EditSettings {
            rotation,
            flip_horizontal,
            flip_vertical,
            ..EditSettings::default()
        };
        let cropped = EditSettings {
            crop: Some(CropRect {
                x: 2,
                y: 5,
                width: 10,
                height: 9,
            }),
            ..orientation(90.0, true, false)
        };
        for rotation in [0.0, 90.0, 180.0, 270.0] {
            for (horizontal, vertical) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                let mut turned = orientation(rotation, horizontal, vertical);
                turned.crop = cropped.crop_oriented_like(&turned, (40, 30));
                assert_eq!(colors(&turned), colors(&cropped), "{turned:?}");
            }
        }
        let uncropped = EditSettings::default();
        assert_eq!(uncropped.crop_oriented_like(&cropped, (40, 30)), None);
    }

    #[test]
    fn a_small_crop_survives_a_turn() {
        // Smaller than a crop the user can draw.
        let corner = EditSettings {
            crop: Some(CropRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            }),
            ..EditSettings::default()
        };
        let turned = EditSettings {
            rotation: 30.0,
            ..EditSettings::default()
        };
        let crop = corner.crop_oriented_like(&turned, (40, 30)).unwrap();
        assert!(
            (1..=5).contains(&crop.width) && (1..=5).contains(&crop.height),
            "{crop:?}"
        );
    }

    #[test]
    fn the_geometry_of_other_settings_leaves_the_tones() {
        let tones = EditSettings {
            invert: true,
            exposure: 0.5,
            rotation: 10.0,
            ..EditSettings::default()
        };
        let geometry = EditSettings {
            crop: Some(CropRect {
                x: 1,
                y: 2,
                width: 30,
                height: 20,
            }),
            rotation: 90.0,
            flip_horizontal: true,
            flip_vertical: true,
            ..EditSettings::default()
        };
        let mixed = tones.clone().with_geometry_of(&geometry);
        assert_eq!(mixed.crop, geometry.crop);
        assert!(mixed.same_orientation(&geometry));
        assert!(mixed.same_tones(&tones) && !mixed.same_tones(&geometry));
    }

    #[test]
    fn the_view_rotation_turns_clockwise_after_one_flip() {
        let mut settings = EditSettings {
            rotation: 10.0,
            ..EditSettings::default()
        };
        assert_eq!(settings.view_rotation(), 10.0);
        settings.toggle_flip(Flip::Horizontal, (10, 10));
        assert_eq!(settings.view_rotation(), 350.0);
        settings.set_view_rotation(5.0);
        assert_eq!(settings.rotation, 355.0);
        settings.toggle_flip(Flip::Vertical, (10, 10));
        assert_eq!(settings.view_rotation(), 355.0);
        assert!(settings.same_tones(&EditSettings::default()));
        assert!(!settings.orientation_is_identity());
        assert!(!settings.is_identity());
    }

    #[test]
    fn suggested_film_base_is_the_bright_end_of_the_border() {
        // A 100 x 80 scan has a border band two pixels wide. Every band pixel
        // has its own color; the inside and one hidden corner pixel are white
        // and must not count.
        let image = RgbaImage::from_fn(100, 80, |x, y| {
            let in_band = x < 2 || y < 2 || x + 2 >= 100 || y + 2 >= 80;
            match (x, y) {
                (0, 0) => [255, 255, 255, 0],
                _ if in_band => [
                    ((x * 7 + y * 13) % 251) as u8,
                    ((x * 3 + y * 5) % 251) as u8,
                    ((x * 11 + y * 2) % 251) as u8,
                    255,
                ],
                _ => [255, 255, 255, 255],
            }
        });
        assert_eq!(suggest_film_base(&image), [220, 217, 217]);
        assert_eq!(
            suggest_film_base(&RgbaImage::filled(4, 4, [9, 9, 9, 0])),
            [0, 0, 0]
        );
    }

    #[test]
    fn rotation_is_normalized_and_finite() {
        assert_eq!(normalized_rotation(0.0), 0.0);
        assert_eq!(normalized_rotation(360.0), 0.0);
        assert_eq!(normalized_rotation(-90.0), 270.0);
        assert_eq!(normalized_rotation(450.0), 90.0);
        assert_eq!(normalized_rotation(f32::NAN), 0.0);
        assert!(rotation_is_identity(720.0));
        assert!(!rotation_is_identity(0.1));
    }

    #[test]
    fn default_curve_is_identity() {
        let curve = ToneCurve::default();
        assert!(curve.is_identity());
        for value in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert!((curve.evaluate(value) - value).abs() < 1e-5);
        }
    }

    fn curve(points: &[(f32, f32)]) -> ToneCurve {
        let mut curve = ToneCurve::default();
        curve.set_points(points.iter().map(|&(x, y)| CurvePoint { x, y }).collect());
        curve
    }

    fn assert_all_close(actual: &[f32], expected: &[f32]) {
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < 1e-5, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn tangents_average_the_secants_and_stay_monotone() {
        assert_all_close(
            &curve(&[(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]).tangents(),
            &[0.5, 1.0, 1.5],
        );
        assert_all_close(
            &curve(&[(0.0, 0.0), (0.5, 0.6), (1.0, 0.4)]).tangents(),
            &[1.2, 0.0, -0.4],
        );
        let plateau = curve(&[(0.0, 0.0), (0.5, 0.5), (0.75, 0.5), (1.0, 1.0)]);
        assert_all_close(&plateau.tangents(), &[1.0, 0.0, 0.0, 2.0]);
        let steep = curve(&[(0.0, 0.0), (0.1, 0.9), (1.0, 1.0)]);
        assert_all_close(&steep.tangents(), &[9.0, 0.333_234_2, 0.008_127_66]);
    }

    #[test]
    fn curves_interpolate_with_cubic_hermite_segments() {
        let rising = curve(&[(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]);
        let values: Vec<f32> = [-1.0, 0.0, 0.25, 0.5, 0.75, 1.0, 2.0]
            .map(|x| rising.evaluate(x))
            .to_vec();
        assert_all_close(&values, &[0.0, 0.0, 0.093_75, 0.25, 0.593_75, 1.0, 1.0]);
        let inverted = curve(&[(0.0, 1.0), (1.0, 0.0)]);
        assert_all_close(
            &[0.0, 0.5, 1.0].map(|x| inverted.evaluate(x)),
            &[1.0, 0.5, 0.0],
        );
        let inset = curve(&[(0.2, 0.3), (0.8, 0.6)]);
        assert_all_close(
            &[0.1, 0.2, 0.5, 0.8, 0.9].map(|x| inset.evaluate(x)),
            &[0.3, 0.3, 0.45, 0.6, 0.6],
        );
    }

    #[test]
    fn curve_points_are_clamped_sorted_and_merged() {
        let points = |curve: &ToneCurve| {
            curve
                .points()
                .iter()
                .map(|p| (p.x, p.y))
                .collect::<Vec<_>>()
        };
        let messy = curve(&[(2.0, -1.0), (-1.0, 2.0), (0.5, 0.5), (0.50005, 0.9)]);
        assert_eq!(points(&messy), [(0.0, 1.0), (0.5, 0.5), (1.0, 0.0)]);
        assert_eq!(
            points(&curve(&[(0.3, 0.3), (0.30001, 0.9)])),
            [(0.0, 0.0), (1.0, 1.0)]
        );
        let mut edited = messy.clone();
        edited.reset();
        assert!(edited.is_identity() && !messy.is_identity());
    }

    #[test]
    fn only_the_straight_diagonal_is_an_identity_curve() {
        assert!(curve(&[(0.00005, 0.0), (1.0, 0.99995)]).is_identity());
        for bent in [
            [(0.001, 0.0), (1.0, 1.0)],
            [(0.0, 0.001), (1.0, 1.0)],
            [(0.0, 0.0), (0.999, 1.0)],
            [(0.0, 0.0), (1.0, 0.999)],
        ] {
            assert!(!curve(&bent).is_identity(), "{bent:?}");
        }
        assert!(!curve(&[(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)]).is_identity());
    }

    #[test]
    fn curve_changes_the_developed_pixel() {
        let image = RgbaImage::filled(1, 1, [128, 128, 128, 255]);
        let mut curves = Curves::default();
        curves.rgb.set_points(vec![
            CurvePoint { x: 0.0, y: 0.0 },
            CurvePoint { x: 0.5, y: 0.9 },
            CurvePoint { x: 1.0, y: 1.0 },
        ]);
        let settings = EditSettings {
            curves,
            ..EditSettings::default()
        };
        let pixel = settings.develop(&image).pixel(0, 0);
        assert!(pixel[0] > 200);
    }

    #[test]
    fn identity_histogram_counts_the_image_levels() {
        let image = RgbaImage::filled(10, 10, [12, 34, 56, 255]);
        let histogram = EditSettings::default().histogram(&image);
        assert_eq!(histogram.red[12], 100.0);
        assert_eq!(histogram.green[34], 100.0);
        assert_eq!(histogram.blue[56], 100.0);
    }

    #[test]
    fn adjusted_histogram_has_no_empty_output_levels() {
        let image = RgbaImage::from_fn(256, 1, |x, _| [x as u8, x as u8, x as u8, 255]);
        let settings = EditSettings {
            exposure: 0.4,
            contrast: 0.3,
            ..EditSettings::default()
        };
        let histogram = settings.histogram(&image);
        assert!(
            histogram.red.iter().all(|count| *count > 0.0),
            "adjusted histogram still has empty bins"
        );
    }

    #[test]
    fn adjusted_histogram_preserves_the_sample_count() {
        let image = RgbaImage::from_fn(256, 1, |x, _| [x as u8, x as u8, x as u8, 255]);
        let settings = EditSettings {
            exposure: -0.7,
            contrast: -0.4,
            ..EditSettings::default()
        };
        let histogram = settings.histogram(&image);
        let total: f32 = histogram.red.iter().sum();
        assert!((total - 256.0).abs() < 0.01, "count was {total}");
    }

    #[test]
    fn monochrome_histogram_has_equal_channels() {
        let image = RgbaImage::from_fn(256, 1, |x, _| [x as u8, 255 - x as u8, x as u8 / 2, 255]);
        let settings = EditSettings {
            monochrome: true,
            exposure: 0.5,
            contrast: 0.2,
            ..EditSettings::default()
        };
        let histogram = settings.histogram(&image);
        assert_eq!(histogram.red, histogram.green);
        assert_eq!(histogram.green, histogram.blue);
    }

    /// The single-threaded reference used before the histogram was parallelised.
    fn sequential_histogram(settings: &EditSettings, image: &RgbaImage) -> Histogram {
        let stride = sample_stride(image);
        if settings.tone_is_identity() {
            let mut histogram = Histogram::default();
            for pixel in image.pixels().as_chunks::<4>().0.iter().step_by(stride) {
                histogram.red[pixel[0] as usize] += 1.0;
                histogram.green[pixel[1] as usize] += 1.0;
                histogram.blue[pixel[2] as usize] += 1.0;
            }
            return histogram;
        }
        let settings = settings.clone().sanitized();
        if settings.monochrome {
            let intervals = [
                channel_intervals(&settings, 0),
                channel_intervals(&settings, 1),
                channel_intervals(&settings, 2),
            ];
            let tangents = settings.curves.gray.tangents();
            let mut histogram = Histogram::default();
            for pixel in image.pixels().as_chunks::<4>().0.iter().step_by(stride) {
                let mut low = 0.0;
                let mut high = 0.0;
                for (channel, weight) in LUMA_WEIGHTS.iter().copied().enumerate() {
                    let (channel_low, channel_high) = intervals[channel][pixel[channel] as usize];
                    low += weight * channel_low;
                    high += weight * channel_high;
                }
                let low =
                    gray_transform(&settings.levels.gray, &settings.curves.gray, low, &tangents);
                let high = gray_transform(
                    &settings.levels.gray,
                    &settings.curves.gray,
                    high,
                    &tangents,
                );
                spread_interval(&mut histogram.red, low, high, 1.0);
            }
            histogram.green = histogram.red;
            histogram.blue = histogram.red;
            histogram
        } else {
            let mut source = [[0.0f32; 256]; 3];
            for pixel in image.pixels().as_chunks::<4>().0.iter().step_by(stride) {
                for (channel, counts) in source.iter_mut().enumerate() {
                    counts[pixel[channel] as usize] += 1.0;
                }
            }
            let mut histogram = Histogram::default();
            for (channel, counts) in source.iter().enumerate() {
                let intervals = channel_intervals(&settings, channel);
                let target = histogram.channel_mut(channel);
                for (value, count) in counts.iter().copied().enumerate() {
                    if count > 0.0 {
                        let (low, high) = intervals[value];
                        spread_interval(target, low, high, count);
                    }
                }
            }
            histogram
        }
    }

    fn assert_histograms_close(expected: &Histogram, actual: &Histogram, label: &str) {
        let mut expected_total = 0.0;
        let mut actual_total = 0.0;
        for (expected, actual) in [
            (&expected.red, &actual.red),
            (&expected.green, &actual.green),
            (&expected.blue, &actual.blue),
        ] {
            for (expected, actual) in expected.iter().zip(actual) {
                expected_total += expected;
                actual_total += actual;
                // Chunk-local sums change the floating-point addition order.
                let tolerance = expected.abs().max(1.0) * 1e-4;
                assert!(
                    (expected - actual).abs() <= tolerance,
                    "{label} histogram bin differs: {expected} vs {actual}"
                );
            }
        }
        // A different sample set would shift the total by a whole pixel or more.
        let total_tolerance = expected_total * 1e-5 + 1.0;
        assert!(
            (expected_total - actual_total).abs() <= total_tolerance,
            "{label} histogram sampled a different number of pixels: {expected_total} vs {actual_total}"
        );
    }

    #[test]
    fn parallel_histograms_match_a_single_scan() {
        let image = patterned_image(1024, 768);
        let stride = sample_stride(&image);
        assert!(stride > 1, "the test image must exercise sampling");

        let pixels = image.pixels().as_chunks::<4>().0;
        let mut expected = [[0u32; 256]; 3];
        for (index, pixel) in pixels.iter().enumerate() {
            if index % stride != 0 {
                continue;
            }
            expected[0][pixel[0] as usize] += 1;
            expected[1][pixel[1] as usize] += 1;
            expected[2][pixel[2] as usize] += 1;
        }
        assert_eq!(sample_counts(pixels, stride), expected);

        for monochrome in [false, true] {
            let settings = EditSettings {
                monochrome,
                ..representative_settings(0.3, 0.35)
            };
            let parallel = settings.histogram(&image);
            let sequential = sequential_histogram(&settings, &image);
            let label = if monochrome { "monochrome" } else { "color" };
            assert_histograms_close(&sequential, &parallel, label);
        }
    }
}
#[cfg(test)]
mod crop_selection_tests {
    use super::*;

    fn selection(left: f32, top: f32, right: f32, bottom: f32) -> CropSelection {
        CropSelection {
            left,
            top,
            right,
            bottom,
        }
    }

    #[track_caller]
    fn assert_near(actual: CropSelection, expected: CropSelection) {
        let edges = |s: CropSelection| [s.left, s.top, s.right, s.bottom];
        for (a, e) in edges(actual).into_iter().zip(edges(expected)) {
            assert!((a - e).abs() < 1e-6, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn a_quarter_turn_moves_the_selection_with_the_photo() {
        let left_half = selection(0.0, 0.0, 0.5, 1.0);
        assert_near(
            left_half.turned((200, 100), 0.0, 90.0),
            selection(0.0, 0.0, 1.0, 0.5),
        );
        let part = selection(0.1, 0.25, 0.7, 0.75);
        assert_near(
            part.turned((200, 100), 0.0, 270.0),
            selection(0.25, 0.3, 0.75, 0.9),
        );
        assert_near(
            part.turned((200, 100), 90.0, 0.0),
            selection(0.25, 0.3, 0.75, 0.9),
        );
        assert_eq!(
            CropSelection::FULL.turned((200, 100), 90.0, 180.0),
            CropSelection::FULL
        );
    }

    #[test]
    fn straightening_shrinks_the_selection_to_the_turned_photo() {
        let turned = |angle| CropSelection::FULL.turned((300, 200), 0.0, angle);
        assert_near(
            turned(2.5),
            selection(0.040198684, 0.05674866, 0.9598013, 0.9432514),
        );
        assert_near(
            turned(357.0),
            selection(0.048532903, 0.066031635, 0.9514671, 0.93396837),
        );
        assert_near(
            turned(30.0),
            selection(0.2401548, 0.3074625, 0.7598452, 0.6925375),
        );
        assert_near(
            turned(92.0),
            selection(0.044971734, 0.033114314, 0.9550283, 0.9668857),
        );
    }

    #[test]
    fn a_small_turn_keeps_a_small_selection_in_place() {
        let centre = selection(0.4, 0.4, 0.6, 0.6);
        // 80 of 407 canvas pixels, the same 80 photo pixels as before.
        assert_near(
            centre.turned((400, 400), 0.0, 1.0),
            selection(0.4017199, 0.4017199, 0.59828013, 0.59828013),
        );
    }

    #[test]
    fn an_off_centre_selection_turns_around_the_photo_centre() {
        let corner = selection(0.1, 0.2, 0.3, 0.5);
        assert_near(
            corner.turned((400, 300), 0.0, 5.0),
            selection(0.13383207, 0.19973817, 0.32206738, 0.46919924),
        );
        assert_near(
            selection(0.6, 0.1, 0.9, 0.3).turned((400, 300), 0.0, 350.0),
            selection(0.5512386, 0.127404, 0.8202969, 0.29178756),
        );
        // A quarter turn from a straightened photo swaps the sides too.
        assert_near(
            corner.turned((400, 300), 10.0, 100.0),
            selection(0.5, 0.099999994, 0.8000001, 0.3),
        );
        assert_near(
            corner.turned((400, 300), 30.0, 120.0),
            selection(0.57786804, 0.151912, 0.72213197, 0.24808797),
        );
    }

    #[test]
    fn a_selection_that_leaves_the_turned_photo_moves_back_in() {
        assert_near(
            selection(0.0, 0.0, 0.2, 0.2).turned((400, 300), 0.0, 45.0),
            selection(0.40551502, 0.050227016, 0.48020512, 0.1498138),
        );
    }

    #[test]
    fn a_flip_mirrors_the_selection() {
        let part = selection(0.1, 0.2, 0.4, 0.9);
        assert_near(
            part.flipped(Flip::Horizontal),
            selection(0.6, 0.2, 0.9, 0.9),
        );
        assert_near(part.flipped(Flip::Vertical), selection(0.1, 0.1, 0.4, 0.8));
    }

    fn drag(handle: CropHandle, origin: Option<CropSelection>, anchor: (f32, f32)) -> CropDrag {
        CropDrag {
            handle,
            origin,
            anchor,
        }
    }

    #[test]
    fn a_click_does_not_start_a_new_selection() {
        let smallest = (0.1, 0.2);
        for origin in [None, Some(selection(0.4, 0.4, 0.8, 0.8))] {
            let click = drag(CropHandle::New, origin, (0.2, 0.2));
            assert_eq!(click.selection_at((0.2, 0.2), smallest), origin);
            assert_eq!(click.selection_at((0.24, 0.11), smallest), origin);
            for pointer in [(0.26, 0.2), (0.2, 0.31), (0.14, 0.2), (0.2, 0.09)] {
                let drawn = click.selection_at(pointer, smallest);
                assert!(drawn.is_some() && drawn != origin, "{pointer:?}");
            }
        }
    }

    #[test]
    fn a_new_selection_spans_the_drag_and_keeps_a_minimum_size() {
        let origin = Some(selection(0.4, 0.4, 0.8, 0.8));
        let new = drag(CropHandle::New, origin, (0.3, 0.3));
        let smallest = (0.1, 0.1);
        let at = |pointer| new.selection_at(pointer, smallest).unwrap();
        assert_near(at((0.7, 0.9)), selection(0.3, 0.3, 0.7, 0.9));
        assert_near(at((0.1, 0.2)), selection(0.1, 0.2, 0.3, 0.3));
        assert_near(at((9.0, -9.0)), selection(0.3, 0.0, 1.0, 0.3));
        assert_near(at((0.36, 0.3)), selection(0.3, 0.3, 0.4, 0.4));
        let corner = drag(CropHandle::New, None, (1.0, 1.0));
        assert_near(
            corner.selection_at((0.94, 1.0), smallest).unwrap(),
            selection(0.9, 0.9, 1.0, 1.0),
        );
    }

    #[test]
    fn a_moved_selection_keeps_its_size_inside_the_photo() {
        let origin = Some(selection(0.2, 0.2, 0.6, 0.5));
        let moved = drag(CropHandle::Move, origin, (0.4, 0.4));
        let at = |pointer| moved.selection_at(pointer, (0.1, 0.1)).unwrap();
        assert_near(at((0.4, 0.4)), selection(0.2, 0.2, 0.6, 0.5));
        assert_near(at((0.41, 0.4)), selection(0.21, 0.2, 0.61, 0.5));
        assert_near(at((9.0, -9.0)), selection(0.6, 0.0, 1.0, 0.3));
    }

    #[test]
    fn a_handle_moves_only_its_edges() {
        let origin = selection(0.2, 0.2, 0.6, 0.6);
        let at = |handle, pointer| {
            drag(handle, Some(origin), pointer)
                .selection_at(pointer, (0.1, 0.1))
                .unwrap()
        };
        let (left, top, right, bottom) = (0.1, 0.15, 0.7, 0.8);
        for (handle, expected) in [
            (CropHandle::NorthWest, selection(left, top, 0.6, 0.6)),
            (CropHandle::SouthEast, selection(0.2, 0.2, right, bottom)),
            (CropHandle::NorthEast, selection(0.2, top, right, 0.6)),
            (CropHandle::SouthWest, selection(left, 0.2, 0.6, bottom)),
            (CropHandle::North, selection(0.2, top, 0.6, 0.6)),
            (CropHandle::South, selection(0.2, 0.2, 0.6, bottom)),
            (CropHandle::West, selection(left, 0.2, 0.6, 0.6)),
            (CropHandle::East, selection(0.2, 0.2, right, 0.6)),
        ] {
            let x = if expected.right == right { right } else { left };
            let y = if expected.bottom == bottom {
                bottom
            } else {
                top
            };
            assert_near(at(handle, (x, y)), expected);
        }
        // Past the opposite edge the selection turns over.
        assert_near(
            at(CropHandle::West, (0.9, 0.4)),
            selection(0.6, 0.2, 0.9, 0.6),
        );
    }

    #[test]
    fn a_selection_becomes_whole_pixels() {
        let crop = CropRect {
            x: 100,
            y: 50,
            width: 400,
            height: 300,
        };
        let part = CropSelection::of_crop(crop, (1000, 600));
        assert_near(part, selection(0.1, 0.083333336, 0.5, 0.5833333));
        assert_eq!(part.to_crop((1000, 600)), Some(crop));
        assert_eq!(
            selection(0.1, 0.2, 0.4, 0.9).to_crop((1001, 333)),
            Some(CropRect {
                x: 100,
                y: 67,
                width: 300,
                height: 233,
            })
        );
        assert_near(
            CropSelection::of_crop(
                CropRect {
                    x: 0,
                    y: 0,
                    width: 3,
                    height: 3,
                },
                (0, 0),
            ),
            selection(0.0, 0.0, 3.0, 3.0),
        );
    }

    #[test]
    fn a_selection_stays_in_the_photo_and_keeps_a_minimum_size() {
        assert_eq!(
            selection(-0.5, 0.0, 1.5, 1.0).to_crop((1000, 1000)),
            Some(CropRect {
                x: 0,
                y: 0,
                width: 1000,
                height: 1000,
            })
        );
        assert_eq!(selection(-0.5, 0.2, 1.5, 0.205).to_crop((1000, 1000)), None);
        assert_eq!(
            selection(0.0, 0.0, 0.008, 0.008).to_crop((1000, 1000)),
            Some(CropRect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            })
        );
        assert_eq!(selection(0.0, 0.0, 0.007, 1.0).to_crop((1000, 1000)), None);
        assert_eq!(selection(0.995, 0.0, 1.0, 1.0).to_crop((1000, 1000)), None);
    }
}
