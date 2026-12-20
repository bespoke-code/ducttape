//! Global transform refinement over every accepted image pair.
//!
//! Registering each image against a single parent chains the pairwise
//! homographies, so their small inconsistencies accumulate along the chain.
//! Two images that overlap directly can then land tens of pixels apart even
//! though their own pair estimate was accurate. This module solves all image
//! transforms at once against every accepted overlap, which distributes the
//! error instead of stacking it.

use nalgebra::{DMatrix, DVector};
use stitch_domain::{Homography, Point};

const MAX_ITERATIONS: usize = 60;
const POINTS_PER_LINK: usize = 220;
const INITIAL_DAMPING: f64 = 1e-3;

/// One accepted overlap: `homography` maps `query` coordinates into `target`
/// coordinates. `weight` reflects how much the pair should influence the fit.
#[derive(Clone, Copy, Debug)]
pub struct PairLink {
    pub query: usize,
    pub target: usize,
    pub homography: Homography,
    pub weight: f64,
}

struct Samples {
    query: usize,
    target: usize,
    points: Vec<Point>,
    expected: Vec<Point>,
    weight: f64,
}

/// Refines `initial` so every linked pair matches as closely as possible.
///
/// `sizes` holds each image's pixel dimensions. Image zero stays the reference.
/// The function returns the input unchanged when the links cannot be sampled.
pub(crate) fn refine_transforms(
    initial: &[Homography],
    sizes: &[(f64, f64)],
    links: &[PairLink],
) -> Vec<Homography> {
    let count = initial.len();
    if sizes.len() != count {
        return initial.to_vec();
    }
    let samples: Vec<Samples> = links
        .iter()
        .filter_map(|link| sample_link(link, sizes))
        .collect();
    if samples.is_empty() {
        return initial.to_vec();
    }

    let reference = initial[0];
    let mut transforms = initial.to_vec();
    let mut parameters = Vec::with_capacity((count - 1) * 8);
    for transform in &transforms[1..] {
        parameters.extend_from_slice(&from_homography(transform));
    }

    let mut damping = INITIAL_DAMPING;
    let mut base = residuals(&parameters, &reference, &samples, count);
    let mut cost = squared_sum(&base);
    for _ in 0..MAX_ITERATIONS {
        let jacobian = jacobian(&parameters, &reference, &samples, count, &base);
        let normal = jacobian.tr_mul(&jacobian);
        let descent = -jacobian.tr_mul(&DVector::from_column_slice(&base));
        let diagonal = normal.diagonal().map(|value| value.max(1e-12));
        let mut accepted = false;
        for _ in 0..8 {
            // Levenberg-Marquardt damping keeps the system positive definite,
            // so only non-finite residuals stop the factorization.
            let mut system = normal.clone();
            system.set_diagonal(&(normal.diagonal() + &diagonal * damping));
            let Some(step) = system.cholesky().map(|system| system.solve(&descent)) else {
                break;
            };
            let mut candidate = parameters.clone();
            for (value, delta) in candidate.iter_mut().zip(step.iter()) {
                *value += delta;
            }
            let candidate_residuals = residuals(&candidate, &reference, &samples, count);
            let candidate_cost = squared_sum(&candidate_residuals);
            if candidate_cost < cost {
                parameters = candidate;
                base = candidate_residuals;
                cost = candidate_cost;
                damping = (damping / 3.0).max(1e-9);
                accepted = true;
                break;
            }
            damping *= 10.0;
        }
        if !accepted {
            break;
        }
    }

    for (index, transform) in transforms.iter_mut().enumerate().skip(1) {
        let start = (index - 1) * 8;
        *transform = to_homography(&parameters[start..start + 8]);
    }
    transforms
}

fn sample_link(link: &PairLink, sizes: &[(f64, f64)]) -> Option<Samples> {
    let count = sizes.len();
    if link.query >= count || link.target >= count || link.query == link.target {
        return None;
    }
    let (query_width, query_height) = sizes[link.query];
    let (target_width, target_height) = sizes[link.target];
    let step = (query_width.max(query_height) / 48.0).max(1.0);

    let mut points = Vec::new();
    let mut expected = Vec::new();
    let mut y = 0.0;
    while y < query_height {
        let mut x = 0.0;
        while x < query_width {
            let point = Point::new(x, y);
            if let Some(mapped) = link.homography.transform(point) {
                if mapped.x >= 1.0
                    && mapped.y >= 1.0
                    && mapped.x < target_width - 1.0
                    && mapped.y < target_height - 1.0
                {
                    points.push(point);
                    expected.push(mapped);
                }
            }
            x += step;
        }
        y += step;
    }
    if points.len() < 12 {
        return None;
    }
    let stride = (points.len() / POINTS_PER_LINK).max(1);
    let points: Vec<Point> = points.iter().step_by(stride).copied().collect();
    let expected: Vec<Point> = expected.iter().step_by(stride).copied().collect();
    Some(Samples {
        query: link.query,
        target: link.target,
        points,
        expected,
        weight: link.weight.max(1e-6).sqrt(),
    })
}

fn residuals(
    parameters: &[f64],
    reference: &Homography,
    samples: &[Samples],
    count: usize,
) -> Vec<f64> {
    let transforms = build_transforms(parameters, reference, count);
    let inverses: Vec<Option<Homography>> = transforms
        .iter()
        .map(|transform| transform.inverse())
        .collect();
    let mut residuals = Vec::with_capacity(samples.iter().map(|s| s.points.len() * 2).sum());
    for sample in samples {
        let query = &transforms[sample.query];
        let Some(target_inverse) = inverses[sample.target].as_ref() else {
            residuals.resize(residuals.len() + sample.points.len() * 2, 0.0);
            continue;
        };
        for (point, expected) in sample.points.iter().zip(sample.expected.iter()) {
            let predicted = query
                .transform(*point)
                .and_then(|mapped| target_inverse.transform(mapped));
            match predicted {
                Some(predicted) => {
                    residuals.push((predicted.x - expected.x) * sample.weight);
                    residuals.push((predicted.y - expected.y) * sample.weight);
                }
                None => {
                    residuals.push(0.0);
                    residuals.push(0.0);
                }
            }
        }
    }
    residuals
}

fn jacobian(
    parameters: &[f64],
    reference: &Homography,
    samples: &[Samples],
    count: usize,
    base: &[f64],
) -> DMatrix<f64> {
    let columns = parameters.len();
    let mut matrix = DMatrix::zeros(base.len(), columns);
    for column in 0..columns {
        let epsilon = 1e-7 * (1.0 + parameters[column].abs());
        let mut perturbed = parameters.to_vec();
        perturbed[column] += epsilon;
        let shifted = residuals(&perturbed, reference, samples, count);
        for (row, value) in shifted.iter().enumerate() {
            matrix[(row, column)] = (value - base[row]) / epsilon;
        }
    }
    matrix
}

fn squared_sum(values: &[f64]) -> f64 {
    values.iter().map(|value| value * value).sum()
}

fn build_transforms(parameters: &[f64], reference: &Homography, count: usize) -> Vec<Homography> {
    let mut transforms = Vec::with_capacity(count);
    transforms.push(*reference);
    for index in 1..count {
        let start = (index - 1) * 8;
        transforms.push(to_homography(&parameters[start..start + 8]));
    }
    transforms
}

fn from_homography(homography: &Homography) -> [f64; 8] {
    let m = &homography.m;
    let scale = if m[8].abs() < 1e-12 { 1.0 } else { m[8] };
    [
        m[0] / scale,
        m[1] / scale,
        m[2] / scale,
        m[3] / scale,
        m[4] / scale,
        m[5] / scale,
        m[6] / scale,
        m[7] / scale,
    ]
}

fn to_homography(parameters: &[f64]) -> Homography {
    Homography::from_rows([
        [parameters[0], parameters[1], parameters[2]],
        [parameters[3], parameters[4], parameters[5]],
        [parameters[6], parameters[7], 1.0],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: (f64, f64) = (400.0, 300.0);

    fn link(query: usize, target: usize, homography: Homography) -> PairLink {
        PairLink {
            query,
            target,
            homography,
            weight: 1.0,
        }
    }

    fn origin_of(transform: &Homography) -> Point {
        transform.transform(Point::new(0.0, 0.0)).unwrap()
    }

    /// Three frames in a row, 100 pixels apart, with every overlap measured.
    fn row_of_three() -> [PairLink; 3] {
        [
            link(1, 0, Homography::translation(100.0, 0.0)),
            link(2, 1, Homography::translation(100.0, 0.0)),
            link(2, 0, Homography::translation(200.0, 0.0)),
        ]
    }

    #[test]
    fn refinement_moves_a_drifted_frame_onto_its_overlaps() {
        let drifted =
            Homography::from_rows([[1.02, 0.01, 230.0], [-0.01, 0.99, 12.0], [1e-5, 0.0, 1.0]]);
        let initial = [
            Homography::identity(),
            Homography::translation(100.0, 0.0),
            drifted,
        ];
        let refined = refine_transforms(&initial, &[FRAME; 3], &row_of_three());
        assert_eq!(refined[0], initial[0], "the reference frame stays");
        for (frame, expected) in [(1, 100.0), (2, 200.0)] {
            let origin = origin_of(&refined[frame]);
            assert!(
                (origin.x - expected).abs() < 1e-3,
                "frame {frame}: {origin:?}"
            );
            assert!(origin.y.abs() < 1e-3, "frame {frame}: {origin:?}");
            let corner = refined[frame].transform(Point::new(399.0, 299.0)).unwrap();
            assert!(
                (corner.x - expected - 399.0).abs() < 1e-3,
                "frame {frame}: {corner:?}"
            );
        }
    }

    #[test]
    fn transforms_that_cannot_be_refined_come_back_unchanged() {
        let initial = [Homography::identity(), Homography::translation(130.0, 0.0)];
        let overlap = [link(1, 0, Homography::translation(100.0, 0.0))];
        let apart = [link(1, 0, Homography::translation(5000.0, 0.0))];
        assert_eq!(
            refine_transforms(&initial[..1], &[FRAME], &overlap),
            initial[..1]
        );
        assert_eq!(refine_transforms(&initial, &[FRAME; 2], &[]), initial);
        assert_eq!(refine_transforms(&initial, &[FRAME], &overlap), initial);
        assert_eq!(refine_transforms(&initial, &[FRAME; 2], &apart), initial);
        assert_ne!(refine_transforms(&initial, &[FRAME; 2], &overlap), initial);
    }

    #[test]
    fn link_samples_stay_inside_both_frames() {
        // The shift puts grid points just inside the far target edges.
        let shift = Homography::translation(97.5, 18.5);
        let samples = sample_link(
            &PairLink {
                weight: 4.0,
                ..link(1, 0, shift)
            },
            &[FRAME, (500.0, 400.0)],
        )
        .unwrap();
        assert_eq!((samples.query, samples.target, samples.weight), (1, 0, 2.0));
        // A 500 px side gives a grid step of 500 / 48 px. Of its 48 x 39 points,
        // 29 x 27 land inside the target; every third of those is kept.
        assert_eq!(samples.points.len(), (29 * 27usize).div_ceil(3));
        for (point, expected) in samples.points.iter().zip(&samples.expected) {
            assert!(point.x < 500.0 && point.y < 400.0, "{point:?}");
            assert_eq!(shift.transform(*point), Some(*expected));
            assert!(
                expected.x >= 1.0 && expected.x < FRAME.0 - 1.0,
                "{expected:?}"
            );
            assert!(
                expected.y >= 1.0 && expected.y < FRAME.1 - 1.0,
                "{expected:?}"
            );
        }
        // Corner overlaps hold fewer than the twelve points a fit needs.
        let corner = |x: f64, y: f64| Homography::translation(x, y);
        assert!(sample_link(&link(0, 0, shift), &[FRAME]).is_none());
        assert!(sample_link(&link(2, 0, shift), &[FRAME; 2]).is_none());
        assert!(sample_link(&link(0, 2, shift), &[FRAME; 2]).is_none());
        assert!(sample_link(&link(1, 0, corner(390.0, 290.0)), &[FRAME; 2]).is_none());
        let three_by_four = sample_link(&link(1, 0, corner(380.0, 270.0)), &[FRAME; 2]).unwrap();
        assert_eq!(three_by_four.points.len(), 12);
        assert!(sample_link(&link(1, 0, corner(-385.0, -280.0)), &[FRAME; 2]).is_none());
    }

    #[test]
    fn residuals_measure_weighted_pixel_offsets() {
        let reference = Homography::identity();
        let samples = [sample_link(
            &PairLink {
                weight: 9.0,
                ..link(1, 0, Homography::translation(100.0, 0.0))
            },
            &[FRAME; 2],
        )
        .unwrap()];
        let offset = |x: f64, y: f64| from_homography(&Homography::translation(x, y)).to_vec();

        let exact = residuals(&offset(100.0, 0.0), &reference, &samples, 2);
        assert_eq!(exact.len(), samples[0].points.len() * 2);
        assert!(exact.iter().all(|value| value.abs() < 1e-9));

        let off = residuals(&offset(101.0, -2.0), &reference, &samples, 2);
        assert!(off
            .chunks(2)
            .all(|pair| (pair[0] - 3.0).abs() < 1e-9 && (pair[1] + 6.0).abs() < 1e-9));
        assert!((squared_sum(&off) - 45.0 * samples[0].points.len() as f64).abs() < 1e-6);

        // A target that cannot be inverted contributes zeros of the right length.
        let singular = residuals(
            &[0.0; 8],
            &reference,
            &[sample_link(
                &link(0, 1, Homography::translation(-100.0, 0.0)),
                &[FRAME; 2],
            )
            .unwrap()],
            2,
        );
        assert_eq!(singular, vec![0.0; exact.len()]);
    }

    #[test]
    fn parameters_are_the_homography_normalized_to_unit_scale() {
        let rows = [[2.0, 0.4, 60.0], [-0.2, 1.8, 30.0], [0.002, 0.004, 2.0]];
        let parameters = from_homography(&Homography::from_rows(rows));
        assert_eq!(parameters, [1.0, 0.2, 30.0, -0.1, 0.9, 15.0, 0.001, 0.002]);
        assert_eq!(
            to_homography(&parameters),
            Homography::from_rows(rows.map(|row| row.map(|value| value / 2.0)))
        );
        let degenerate = [[3.0, 0.0, 5.0], [0.0, 3.0, 7.0], [0.0, 0.0, 0.0]];
        assert_eq!(
            from_homography(&Homography::from_rows(degenerate)),
            [3.0, 0.0, 5.0, 0.0, 3.0, 7.0, 0.0, 0.0]
        );
    }
}
