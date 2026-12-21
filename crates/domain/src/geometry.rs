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

#[cfg(test)]
mod tests {
    use super::*;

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
