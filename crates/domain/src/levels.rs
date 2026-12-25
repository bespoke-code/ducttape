//! Levels and tone curves: their limits, and how points are set, added, moved
//! and removed. The window and the agent tools both change them only here.

use std::ops::RangeInclusive;

use crate::error::{CoreError, CoreResult};

pub const GAMMA_RANGE: RangeInclusive<f32> = 0.05..=10.0;
pub const BLACK_RANGE: RangeInclusive<f32> = 0.0..=0.98;
/// Smallest distance between the black and the white point.
pub const MIN_LEVELS_SPAN: f32 = 0.01;
/// The brightest tone, where the white point ends.
pub const MAX_TONE: f32 = 1.0;
pub const WHITE_RANGE: RangeInclusive<f32> = MIN_LEVELS_SPAN..=MAX_TONE;

pub(crate) fn clamp(value: f32, range: RangeInclusive<f32>) -> f32 {
    value.clamp(*range.start(), *range.end())
}

/// A channel with its own levels and its own curve. Gray is for monochrome
/// photos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToneChannel {
    Red,
    Green,
    Blue,
    Gray,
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

    pub(crate) fn is_identity(self) -> bool {
        self.black <= f32::EPSILON
            && (self.white - 1.0).abs() <= f32::EPSILON
            && (self.gamma - 1.0).abs() <= f32::EPSILON
    }

    /// Moves one end of the range to `value` and keeps the range valid.
    pub(crate) fn set_end(&mut self, point: TonePoint, value: f32) {
        let value = value.clamp(0.0, 1.0);
        match point {
            TonePoint::Black => {
                self.black = clamp(value.min(self.white - MIN_LEVELS_SPAN), BLACK_RANGE)
            }
            TonePoint::White => self.white = value.max(self.black + MIN_LEVELS_SPAN).min(MAX_TONE),
        }
    }

    pub(crate) fn apply(self, value: f32) -> f32 {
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
    pub fn channel_mut(&mut self, channel: ToneChannel) -> &mut ChannelLevels {
        match channel {
            ToneChannel::Red => &mut self.red,
            ToneChannel::Green => &mut self.green,
            ToneChannel::Blue => &mut self.blue,
            ToneChannel::Gray => &mut self.gray,
        }
    }

    /// Opens the black and white points of all channels. The gammas stay.
    pub fn reset_range(&mut self) {
        for levels in [
            &mut self.red,
            &mut self.green,
            &mut self.blue,
            &mut self.gray,
        ] {
            *levels = ChannelLevels {
                gamma: levels.gamma,
                ..ChannelLevels::default()
            };
        }
    }

    pub fn sanitized(self) -> Self {
        Self {
            red: self.red.sanitized(),
            green: self.green.sanitized(),
            blue: self.blue.sanitized(),
            gray: self.gray.sanitized(),
        }
    }

    pub(crate) fn is_identity(self) -> bool {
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

/// How near in x a point can move to its neighbors.
const MIN_POINT_GAP: f32 = 0.004;

/// A monotone tone curve through sorted points. The first point is at x 0 and
/// the last one at x 1.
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

    /// A curve through exactly these points, in any order. No points give
    /// the straight curve.
    pub fn through(mut points: Vec<CurvePoint>) -> CoreResult<Self> {
        if points.is_empty() {
            return Ok(Self::default());
        }
        let error = |text: &str| Err(CoreError::InvalidValue(text.to_owned()));
        let range = 0.0..=1.0;
        if !points
            .iter()
            .all(|point| range.contains(&point.x) && range.contains(&point.y))
        {
            return error("x and y of a curve point must be from 0 to 1");
        }
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        if points[0].x != 0.0 || points[points.len() - 1].x != 1.0 {
            return error("a curve needs a point at x 0 and a point at x 1");
        }
        if points.windows(2).any(|pair| pair[0].x == pair[1].x) {
            return error("two points of a curve have the same x");
        }
        Ok(Self { points })
    }

    /// Adds a point and returns its index. There is none if the curve has no
    /// room for a point at this x.
    pub fn add_point(&mut self, point: CurvePoint) -> Option<usize> {
        let index = self.points.partition_point(|other| other.x <= point.x);
        if point.x <= self.points[0].x || index == self.points.len() {
            return None;
        }
        let x = self.free_x(index - 1, index, point.x)?;
        let y = point.y.clamp(0.0, 1.0);
        self.points.insert(index, CurvePoint { x, y });
        Some(index)
    }

    /// Moves a point as near to `to` as its neighbors allow. The first and
    /// the last point keep their x.
    pub fn move_point(&mut self, index: usize, to: CurvePoint) {
        let Some(old) = self.points.get(index).copied() else {
            return;
        };
        let x = if self.is_inner(index) {
            self.free_x(index - 1, index + 1, to.x).unwrap_or(old.x)
        } else {
            old.x
        };
        let y = to.y.clamp(0.0, 1.0);
        self.points[index] = CurvePoint { x, y };
    }

    /// Removes a point between the first and the last one, which stay.
    pub fn remove_point(&mut self, index: usize) -> bool {
        let inner = self.is_inner(index);
        if inner {
            self.points.remove(index);
        }
        inner
    }

    fn is_inner(&self, index: usize) -> bool {
        index > 0 && index + 1 < self.points.len()
    }

    /// The x nearest to `x` that keeps its distance to two points.
    fn free_x(&self, left: usize, right: usize, x: f32) -> Option<f32> {
        let low = self.points[left].x + MIN_POINT_GAP;
        let high = self.points[right].x - MIN_POINT_GAP;
        (low <= high).then(|| x.clamp(low, high))
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }

    /// Evaluates the curve with monotone cubic Hermite interpolation.
    pub fn evaluate(&self, x: f32) -> f32 {
        self.evaluate_with(x, &self.tangents())
    }

    /// Evaluates the curve with tangents that the caller computed once.
    pub(crate) fn evaluate_with(&self, x: f32, tangents: &[f32]) -> f32 {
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
    pub(crate) fn tangents(&self) -> Vec<f32> {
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
    pub fn channel_mut(&mut self, channel: ToneChannel) -> &mut ToneCurve {
        match channel {
            ToneChannel::Red => &mut self.red,
            ToneChannel::Green => &mut self.green,
            ToneChannel::Blue => &mut self.blue,
            ToneChannel::Gray => &mut self.gray,
        }
    }

    pub(crate) fn is_identity(&self) -> bool {
        self.rgb.is_identity()
            && self.red.is_identity()
            && self.green.is_identity()
            && self.blue.is_identity()
            && self.gray.is_identity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_curve_is_identity() {
        let curve = ToneCurve::default();
        assert!(curve.is_identity());
        for value in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert!((curve.evaluate(value) - value).abs() < 1e-5);
        }
    }

    fn curve(points: &[(f32, f32)]) -> ToneCurve {
        ToneCurve::through(points.iter().map(|&(x, y)| CurvePoint { x, y }).collect()).unwrap()
    }

    fn points(curve: &ToneCurve) -> Vec<(f32, f32)> {
        curve.points().iter().map(|p| (p.x, p.y)).collect()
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
    }

    #[test]
    fn a_new_point_goes_between_its_neighbors() {
        let mut edited = ToneCurve::default();
        let add = |curve: &mut ToneCurve, x, y| curve.add_point(CurvePoint { x, y });
        assert_eq!(add(&mut edited, 0.5, 0.75), Some(1));
        assert_eq!(add(&mut edited, 0.25, 2.0), Some(1));
        assert_eq!(add(&mut edited, 0.0, 0.5), None);
        assert_eq!(add(&mut edited, 1.0, 0.5), None);
        let expected = [(0.0, 0.0), (0.25, 1.0), (0.5, 0.75), (1.0, 1.0)];
        assert_eq!(points(&edited), expected);

        assert_eq!(add(&mut edited, 0.501, 0.8), Some(3));
        assert_eq!(edited.points()[3].x, 0.5 + MIN_POINT_GAP);
        assert_eq!(add(&mut edited, 0.502, 0.8), None);
    }

    #[test]
    fn a_moved_point_stays_between_its_neighbors() {
        let mut edited = curve(&[(0.0, 0.0), (0.25, 0.25), (0.5, 0.5), (1.0, 1.0)]);
        let to = |x, y| CurvePoint { x, y };
        edited.move_point(1, to(0.9, 0.4));
        edited.move_point(0, to(0.3, 0.1));
        edited.move_point(3, to(0.3, -1.0));
        edited.move_point(4, to(0.3, 0.3));
        let expected = [
            (0.0, 0.1),
            (0.5 - MIN_POINT_GAP, 0.4),
            (0.5, 0.5),
            (1.0, 0.0),
        ];
        assert_eq!(points(&edited), expected);

        let mut tight = curve(&[(0.0, 0.0), (0.001, 0.1), (0.002, 0.2), (1.0, 1.0)]);
        tight.move_point(1, to(0.5, 0.15));
        assert_eq!(tight.points()[1], to(0.001, 0.15));
    }

    #[test]
    fn only_inner_points_can_be_removed() {
        let mut edited = curve(&[(0.0, 0.0), (0.5, 0.6), (1.0, 1.0)]);
        assert!(!edited.remove_point(0));
        assert!(!edited.remove_point(2));
        assert!(!edited.remove_point(3));
        assert!(edited.remove_point(1));
        assert!(!edited.remove_point(1));
        assert!(edited.is_identity());
    }

    #[test]
    fn a_reset_range_keeps_the_gamma() {
        let narrow = ChannelLevels {
            black: 0.25,
            white: 0.75,
            gamma: 2.0,
        };
        let mut levels = Levels::default();
        for channel in [
            ToneChannel::Red,
            ToneChannel::Green,
            ToneChannel::Blue,
            ToneChannel::Gray,
        ] {
            *levels.channel_mut(channel) = narrow;
        }
        levels.reset_range();
        let open = ChannelLevels {
            gamma: 2.0,
            ..ChannelLevels::default()
        };
        assert_eq!(
            [levels.red, levels.green, levels.blue, levels.gray],
            [open; 4]
        );
    }

    #[test]
    fn only_the_straight_diagonal_is_an_identity_curve() {
        assert!(curve(&[(1.0, 1.0), (0.0, 0.0)]).is_identity());
        assert!(!curve(&[(0.0, 0.001), (1.0, 1.0)]).is_identity());
        assert!(!curve(&[(0.0, 0.0), (1.0, 0.999)]).is_identity());
        assert!(!curve(&[(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)]).is_identity());
    }
}
