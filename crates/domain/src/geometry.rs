//! 2D projective geometry.

/// A point in image coordinates. Coordinates are in pixels, with the origin at
/// the top-left corner and `y` growing downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Self) -> f64 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// A 3x3 projective transform stored in row-major order.
///
/// `H * [x, y, 1]^T` maps a point from the source image into the destination
/// image. Homographies are only defined up to a non-zero scale factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Homography {
    pub m: [f64; 9],
}

impl Default for Homography {
    fn default() -> Self {
        Self::identity()
    }
}

impl Homography {
    pub const fn identity() -> Self {
        Self {
            m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        }
    }

    pub const fn translation(tx: f64, ty: f64) -> Self {
        Self {
            m: [1.0, 0.0, tx, 0.0, 1.0, ty, 0.0, 0.0, 1.0],
        }
    }

    pub fn scale(sx: f64, sy: f64) -> Self {
        Self {
            m: [sx, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Clockwise rotation in screen coordinates (`y` grows downwards).
    pub fn rotation(degrees: f64) -> Self {
        let radians = degrees.to_radians();
        let (sin, cos) = radians.sin_cos();
        Self {
            m: [cos, -sin, 0.0, sin, cos, 0.0, 0.0, 0.0, 1.0],
        }
    }

    pub fn from_rows(rows: [[f64; 3]; 3]) -> Self {
        Self {
            m: [
                rows[0][0], rows[0][1], rows[0][2], rows[1][0], rows[1][1], rows[1][2], rows[2][0],
                rows[2][1], rows[2][2],
            ],
        }
    }

    pub fn determinant(&self) -> f64 {
        let m = &self.m;
        m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
            + m[2] * (m[3] * m[7] - m[4] * m[6])
    }

    /// Returns the inverse transform, or `None` for a singular matrix.
    pub fn inverse(&self) -> Option<Self> {
        let m = &self.m;
        let c0 = m[4] * m[8] - m[5] * m[7];
        let c1 = m[5] * m[6] - m[3] * m[8];
        let c2 = m[3] * m[7] - m[4] * m[6];
        let det = m[0] * c0 + m[1] * c1 + m[2] * c2;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let inv_det = 1.0 / det;
        Some(Self {
            m: [
                c0 * inv_det,
                (m[2] * m[7] - m[1] * m[8]) * inv_det,
                (m[1] * m[5] - m[2] * m[4]) * inv_det,
                c1 * inv_det,
                (m[0] * m[8] - m[2] * m[6]) * inv_det,
                (m[2] * m[3] - m[0] * m[5]) * inv_det,
                c2 * inv_det,
                (m[1] * m[6] - m[0] * m[7]) * inv_det,
                (m[0] * m[4] - m[1] * m[3]) * inv_det,
            ],
        })
    }

    /// Matrix product `self * rhs`. Applying the result is equivalent to
    /// applying `rhs` first and then `self`.
    pub fn then(&self, rhs: &Self) -> Self {
        let mut out = [0.0; 9];
        for row in 0..3 {
            for col in 0..3 {
                let mut sum = 0.0;
                for k in 0..3 {
                    sum += self.m[row * 3 + k] * rhs.m[k * 3 + col];
                }
                out[row * 3 + col] = sum;
            }
        }
        Self { m: out }
    }

    /// Applies the transform. Returns `None` if the point maps to or near the
    /// line at infinity.
    #[inline]
    pub fn transform(&self, point: Point) -> Option<Point> {
        let m = &self.m;
        let w = m[6] * point.x + m[7] * point.y + m[8];
        if !w.is_finite() || w.abs() < 1e-12 {
            return None;
        }
        let x = (m[0] * point.x + m[1] * point.y + m[2]) / w;
        let y = (m[3] * point.x + m[4] * point.y + m[5]) / w;
        if x.is_finite() && y.is_finite() {
            Some(Point::new(x, y))
        } else {
            None
        }
    }

    /// Projects the four corners of a frame (clockwise from top-left).
    pub fn project_corners(&self, width: u32, height: u32) -> Option<[Point; 4]> {
        let w = width.saturating_sub(1) as f64;
        let h = height.saturating_sub(1) as f64;
        Some([
            self.transform(Point::new(0.0, 0.0))?,
            self.transform(Point::new(w, 0.0))?,
            self.transform(Point::new(w, h))?,
            self.transform(Point::new(0.0, h))?,
        ])
    }

    pub fn is_finite(&self) -> bool {
        self.m.iter().all(|v| v.is_finite())
    }
}

/// Points per frame edge that follow the edge of a frame bent by the lens.
const OUTLINE_POINTS_PER_EDGE: u32 = 16;

/// Newton steps that straighten a point, and the distance in pixels that may
/// be left after them.
const STRAIGHTEN_STEPS: usize = 12;
const STRAIGHTEN_TOLERANCE: f64 = 1e-3;

/// Radial distortion of the lens that scanned the film.
///
/// The lens puts a point at distance `r` from the frame center at
/// `r * (1 + curvature * r^2)`. The curvature is per square pixel, so one
/// value fits all scans of a camera, also after a rotation that changes the
/// size of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensDistortion {
    pub curvature: f64,
}

impl LensDistortion {
    pub const NONE: Self = Self { curvature: 0.0 };

    pub fn is_none(&self) -> bool {
        self.curvature == 0.0
    }

    /// Where the lens puts a straight point in a scan of `width` x `height`
    /// pixels. `None` where the model folds back into the frame, far outside
    /// of what a lens sees.
    #[inline]
    pub fn bend(&self, point: Point, width: u32, height: u32) -> Option<Point> {
        if self.is_none() {
            return Some(point);
        }
        let center = frame_center(width, height);
        let (dx, dy) = (point.x - center.x, point.y - center.y);
        let bend = self.curvature * (dx * dx + dy * dy);
        (1.0 + 3.0 * bend > 0.0)
            .then(|| Point::new(center.x + dx * (1.0 + bend), center.y + dy * (1.0 + bend)))
    }

    /// The inverse of [`bend`](Self::bend): where a point of the scan lies
    /// without the lens. `None` for a point that no straight point bends to.
    pub fn straighten(&self, point: Point, width: u32, height: u32) -> Option<Point> {
        if self.is_none() {
            return Some(point);
        }
        let center = frame_center(width, height);
        let (dx, dy) = (point.x - center.x, point.y - center.y);
        let bent = (dx * dx + dy * dy).sqrt();
        if bent == 0.0 {
            return Some(point);
        }
        let mut radius = bent;
        for _ in 0..STRAIGHTEN_STEPS {
            let squared = self.curvature * radius * radius;
            let slope = 1.0 + 3.0 * squared;
            if slope <= 0.0 {
                return None;
            }
            radius -= (radius * (1.0 + squared) - bent) / slope;
        }
        let ratio = radius / bent;
        let straight = Point::new(center.x + dx * ratio, center.y + dy * ratio);
        self.bend(straight, width, height)
            .filter(|again| again.distance(point) < STRAIGHTEN_TOLERANCE)
            .map(|_| straight)
    }

    /// Projects the edge of a frame through `homography`, clockwise from the
    /// top left. A frame without distortion needs only its corners.
    pub fn project_outline(
        &self,
        homography: &Homography,
        width: u32,
        height: u32,
    ) -> Option<Vec<Point>> {
        if self.is_none() {
            return homography.project_corners(width, height).map(Vec::from);
        }
        let w = width.saturating_sub(1) as f64;
        let h = height.saturating_sub(1) as f64;
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
        let mut outline = Vec::new();
        for (index, from) in corners.iter().enumerate() {
            let to = corners[(index + 1) % 4];
            for step in 0..OUTLINE_POINTS_PER_EDGE {
                let t = step as f64 / OUTLINE_POINTS_PER_EDGE as f64;
                let edge = Point::new(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                outline.push(homography.transform(self.straighten(edge, width, height)?)?);
            }
        }
        Some(outline)
    }
}

fn frame_center(width: u32, height: u32) -> Point {
    Point::new(
        width.saturating_sub(1) as f64 / 2.0,
        height.saturating_sub(1) as f64 / 2.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lens_bends_and_straightens_points_back() {
        for curvature in [-8e-10, 8e-10] {
            let lens = LensDistortion { curvature };
            let corner = Point::new(5999.0, 3999.0);
            let straight = lens.straighten(corner, 6000, 4000).unwrap();
            assert!(straight.distance(corner) > 20.0);
            assert_close(lens.bend(straight, 6000, 4000).unwrap(), corner, 1e-6);
            let center = Point::new(2999.5, 1999.5);
            assert_eq!(lens.bend(center, 6000, 4000), Some(center));
            assert_eq!(lens.straighten(center, 6000, 4000), Some(center));
        }
        let point = Point::new(-40.0, 9000.0);
        assert_eq!(LensDistortion::NONE.bend(point, 10, 10), Some(point));
        assert_eq!(LensDistortion::NONE.straighten(point, 10, 10), Some(point));
    }

    #[test]
    fn a_lens_never_folds_far_points_back_into_the_frame() {
        let lens = LensDistortion { curvature: -1e-6 };
        // Without the limit this point would land on the frame center.
        assert_eq!(lens.bend(Point::new(1050.0, 50.0), 101, 101), None);
        assert_eq!(lens.straighten(Point::new(1050.0, 50.0), 101, 101), None);
    }

    #[test]
    fn the_outline_of_a_bent_frame_bulges_past_its_corners() {
        let shift = Homography::translation(10.0, 20.0);
        let corners = shift.project_corners(601, 401).unwrap();
        assert_eq!(
            LensDistortion::NONE.project_outline(&shift, 601, 401),
            Some(corners.to_vec())
        );
        let lens = LensDistortion { curvature: 1e-7 };
        let outline = lens.project_outline(&shift, 601, 401).unwrap();
        let top = outline.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        assert!(top < outline[0].y - 0.5, "{top} against {:?}", outline[0]);
        assert!(top > corners[0].y);
    }

    fn assert_close(a: Point, b: Point, eps: f64) {
        assert!((a.x - b.x).abs() < eps, "{a:?} != {b:?}");
        assert!((a.y - b.y).abs() < eps, "{a:?} != {b:?}");
    }

    #[test]
    fn inverse_round_trip() {
        let h =
            Homography::from_rows([[1.2, 0.1, 10.0], [-0.05, 0.9, -4.0], [0.0002, 0.0001, 1.0]]);
        let inv = h.inverse().unwrap();
        let p = Point::new(123.0, 456.0);
        assert_close(inv.transform(h.transform(p).unwrap()).unwrap(), p, 1e-9);
    }

    #[test]
    fn composition_order_is_rhs_first() {
        let translate = Homography::translation(10.0, 20.0);
        let scale = Homography::scale(2.0, 2.0);
        let combined = translate.then(&scale);
        assert_close(
            combined.transform(Point::new(3.0, 4.0)).unwrap(),
            Point::new(16.0, 28.0),
            1e-9,
        );
    }

    #[test]
    fn corners_are_clockwise() {
        let corners = Homography::translation(5.0, 7.0)
            .project_corners(100, 50)
            .unwrap();
        assert_eq!(corners[0], Point::new(5.0, 7.0));
        assert_eq!(corners[2], Point::new(104.0, 56.0));
    }

    #[test]
    fn positive_rotation_is_clockwise_on_screen() {
        let rotated = Homography::rotation(90.0);
        assert_close(
            rotated.transform(Point::new(1.0, 0.0)).unwrap(),
            Point::new(0.0, 1.0),
            1e-9,
        );
    }

    #[test]
    fn singular_matrix_has_no_inverse() {
        let h = Homography::from_rows([[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 0.0, 1.0]]);
        assert!(h.inverse().is_none());
        assert_eq!(h.determinant(), 0.0);
    }

    #[test]
    fn a_dense_matrix_times_its_inverse_is_the_identity() {
        let h = Homography::from_rows([[2.0, 1.0, 5.0], [0.5, 3.0, -2.0], [0.25, 0.5, 1.0]]);
        for product in [h.then(&h.inverse().unwrap()), h.inverse().unwrap().then(&h)] {
            for (actual, expected) in product.m.iter().zip(Homography::identity().m) {
                assert!((actual - expected).abs() < 1e-12, "{product:?}");
            }
        }
    }

    #[test]
    fn determinants_scale_areas() {
        let h = Homography::from_rows([[2.0, 1.0, 5.0], [0.5, 3.0, -2.0], [0.25, 0.5, 1.0]]);
        assert_eq!(h.determinant(), 4.5);
        assert_eq!(
            Homography::scale(2.0, 3.0)
                .then(&Homography::rotation(30.0))
                .determinant()
                .round(),
            6.0
        );
    }

    #[test]
    fn points_and_transforms_know_when_they_are_finite() {
        assert_eq!(Point::new(1.0, 2.0).distance(Point::new(4.0, -2.0)), 5.0);
        assert!(Point::new(1.0, -2.0).is_finite());
        assert!(
            !Point::new(f64::NAN, 0.0).is_finite() && !Point::new(0.0, f64::INFINITY).is_finite()
        );
        assert!(Homography::rotation(10.0).is_finite());
        let mut broken = Homography::identity();
        broken.m[7] = f64::NAN;
        assert!(!broken.is_finite());

        let horizon = Homography::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, -1.0]]);
        assert_eq!(horizon.transform(Point::new(1.0, 5.0)), None);
        assert_eq!(horizon.transform(Point::new(1.0 + 1e-13, 5.0)), None);
        assert_eq!(horizon.transform(Point::new(f64::NAN, 5.0)), None);
        assert_eq!(
            horizon.transform(Point::new(2.0, 5.0)),
            Some(Point::new(2.0, 5.0))
        );
        let huge = Homography::scale(1e300, 1.0).then(&Homography::scale(1e300, 1.0));
        assert_eq!(huge.transform(Point::new(1.0, 1.0)), None);
        assert_eq!(
            Homography::scale(1.0, 1e300)
                .then(&Homography::scale(1.0, 1e300))
                .transform(Point::new(1.0, 1.0)),
            None
        );
    }
}
