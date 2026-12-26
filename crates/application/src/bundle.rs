//! Global transform refinement over every accepted image pair.
//!
//! Registering each image against a single parent chains the pairwise
//! homographies, so their small inconsistencies accumulate along the chain.
//! Two images that overlap directly can then land tens of pixels apart even
//! though their own pair estimate was accurate. This module solves all image
//! transforms at once against every accepted overlap, which distributes the
//! error instead of stacking it.

use nalgebra::{DMatrix, DVector};
use stitch_domain::{Homography, LensDistortion, Point};

const MAX_ITERATIONS: usize = 60;
const POINTS_PER_LINK: usize = 220;
const INITIAL_DAMPING: f64 = 1e-3;
/// Distance in pixels from which a measured point counts less, as it probably
/// shows dust or another part of the grain.
const DOUBTFUL_DISTANCE: f64 = 2.0;
const REWEIGHT_ROUNDS: usize = 2;
/// The lens model must explain the points this much better than none.
const LENS_GAIN: f64 = 0.8;
/// Below this median distance in pixels there is nothing left to explain.
const EXACT_DISTANCE: f64 = 0.05;
/// Strongest bend at the frame edge that a scanning lens can have.
const MAX_LENS_BEND: f64 = 0.05;

/// One accepted overlap: `homography` maps `query` coordinates into `target`
/// coordinates. `weight` reflects how much the pair should influence the fit.
#[derive(Clone, Debug)]
pub struct PairLink {
    pub query: usize,
    pub target: usize,
    pub homography: Homography,
    pub weight: f64,
    /// Spots of the film found in both frames. Without them the homography
    /// stands for the overlap.
    pub points: Vec<(Point, Point)>,
}

impl PairLink {
    /// Whether the overlap was measured on the film.
    pub(crate) fn is_measured(&self) -> bool {
        !self.points.is_empty()
    }

    /// Both frames, the earlier one first.
    pub(crate) fn frames(&self) -> (usize, usize) {
        (self.query.min(self.target), self.query.max(self.target))
    }
}

struct Samples {
    query: usize,
    target: usize,
    points: Vec<Point>,
    expected: Vec<Point>,
    weight: f64,
    /// Whether the points show the bend of the lens. A homography stands for
    /// both scans as they are, so it says nothing about it.
    measured: bool,
    /// Trust in each point, from 0 to 1.
    trust: Vec<f64>,
    query_size: (u32, u32),
    target_size: (u32, u32),
}

/// Squared distance from the center to the longer edge of the first frame. It
/// turns the bend at that edge into the curvature of the lens.
fn edge_distance_squared(sizes: &[(f64, f64)]) -> f64 {
    (sizes[0].0.max(sizes[0].1) / 2.0).powi(2)
}

/// Moves the frames from `initial` so that every linked pair matches as closely
/// as possible, and finds the lens of the scanning camera.
///
/// `sizes` holds the pixel dimensions of each frame. The first frame stays the
/// reference. Links that cannot be sampled leave the frames unchanged.
///
/// The lens bends straight film by a few pixels, which no homography can
/// follow. All scans share one lens, so its curvature is one more unknown. It
/// takes points measured on the film to see it, and a lens that explains
/// nothing leaves the scans as they are.
pub(crate) fn fit_frames(
    initial: &[Homography],
    sizes: &[(f64, f64)],
    links: &[PairLink],
) -> (Vec<Homography>, LensDistortion) {
    let unchanged = (initial.to_vec(), LensDistortion::NONE);
    if sizes.len() != initial.len() {
        return unchanged;
    }
    let mut samples: Vec<Samples> = links
        .iter()
        .filter_map(|link| sample_link(link, sizes))
        .collect();
    if samples.is_empty() {
        return unchanged;
    }
    let reference = &initial[0];
    if !samples.iter().any(|sample| sample.measured) {
        let fitted = minimize(to_parameters(initial), reference, &samples, sizes);
        let transforms = build_transforms(&fitted, reference, initial.len());
        return (transforms, LensDistortion::NONE);
    }
    let (flat, flat_error) = fit_robustly(to_parameters(initial), reference, &mut samples, sizes);
    let transforms = build_transforms(&flat, reference, initial.len());
    if flat_error < EXACT_DISTANCE {
        return (transforms, LensDistortion::NONE);
    }
    let mut start = flat;
    start.push(0.0);
    let (bent, bent_error) = fit_robustly(start, reference, &mut samples, sizes);
    let bend = bent[bent.len() - 1];
    if bend.abs() > MAX_LENS_BEND || bent_error > flat_error * LENS_GAIN {
        return (transforms, LensDistortion::NONE);
    }
    (
        build_transforms(&bent, reference, initial.len()),
        LensDistortion {
            curvature: bend / edge_distance_squared(sizes),
        },
    )
}

/// Fits the parameters while points far from the common result lose weight.
/// Returns the median distance of the measured points as well.
fn fit_robustly(
    mut parameters: Vec<f64>,
    reference: &Homography,
    samples: &mut [Samples],
    sizes: &[(f64, f64)],
) -> (Vec<f64>, f64) {
    for sample in samples.iter_mut() {
        sample.trust.fill(1.0);
    }
    let mut error = f64::INFINITY;
    for _ in 0..REWEIGHT_ROUNDS {
        parameters = minimize(parameters, reference, samples, sizes);
        for sample in samples.iter_mut() {
            sample.trust.fill(1.0);
        }
        let offsets = residuals(&parameters, reference, samples, sizes);
        let mut rest = offsets.as_slice();
        let mut distances = Vec::with_capacity(offsets.len() / 2);
        for sample in samples.iter_mut() {
            let (own, others) = rest.split_at(sample.points.len() * 2);
            rest = others;
            for (trust, offset) in sample.trust.iter_mut().zip(own.as_chunks::<2>().0) {
                let distance = offset[0].hypot(offset[1]) / sample.weight;
                let ratio = distance / DOUBTFUL_DISTANCE;
                *trust = 1.0 / (1.0 + ratio * ratio);
                if sample.measured {
                    distances.push(distance);
                }
            }
        }
        distances.sort_by(f64::total_cmp);
        error = distances.get(distances.len() / 2).copied().unwrap_or(0.0);
    }
    (parameters, error)
}

fn to_parameters(transforms: &[Homography]) -> Vec<f64> {
    transforms[1..].iter().flat_map(from_homography).collect()
}

/// Levenberg-Marquardt over the transforms of all frames but the first. One
/// more parameter at the end is the bend of the lens at the frame edge.
fn minimize(
    mut parameters: Vec<f64>,
    reference: &Homography,
    samples: &[Samples],
    sizes: &[(f64, f64)],
) -> Vec<f64> {
    let mut damping = INITIAL_DAMPING;
    let mut base = residuals(&parameters, reference, samples, sizes);
    let mut cost = squared_sum(&base);
    for _ in 0..MAX_ITERATIONS {
        let jacobian = jacobian(&parameters, reference, samples, sizes, &base);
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
            let candidate_residuals = residuals(&candidate, reference, samples, sizes);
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

    parameters
}

fn sample_link(link: &PairLink, sizes: &[(f64, f64)]) -> Option<Samples> {
    let count = sizes.len();
    if link.query >= count || link.target >= count || link.query == link.target {
        return None;
    }
    let (query_width, query_height) = sizes[link.query];
    let (target_width, target_height) = sizes[link.target];
    let collect = |points: Vec<Point>, expected: Vec<Point>| Samples {
        query: link.query,
        target: link.target,
        trust: vec![1.0; points.len()],
        points,
        expected,
        weight: link.weight.max(1e-6).sqrt(),
        measured: link.is_measured(),
        query_size: (query_width as u32, query_height as u32),
        target_size: (target_width as u32, target_height as u32),
    };
    if !link.points.is_empty() {
        let (points, expected) = link.points.iter().copied().unzip();
        return Some(collect(points, expected));
    }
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
    Some(collect(points, expected))
}

/// Where the target shows the film that the query shows at `point`. Each frame
/// comes with its size, and the target with the inverse of its transform.
fn predict(
    point: Point,
    (query, query_size): (&Homography, (u32, u32)),
    (target_inverse, target_size): (&Homography, (u32, u32)),
    lens: LensDistortion,
) -> Option<Point> {
    let straight = lens.straighten(point, query_size.0, query_size.1)?;
    let mapped = target_inverse.transform(query.transform(straight)?)?;
    lens.bend(mapped, target_size.0, target_size.1)
}

/// Root mean square distance in pixels that a fit leaves between the measured
/// points of an overlap.
pub(crate) fn fit_error(
    link: &PairLink,
    transforms: &[Homography],
    lens: LensDistortion,
    sizes: &[(f64, f64)],
) -> f64 {
    let size = |frame: usize| (sizes[frame].0 as u32, sizes[frame].1 as u32);
    let Some(target_inverse) = transforms[link.target].inverse() else {
        return 0.0;
    };
    let query = (&transforms[link.query], size(link.query));
    let target = (&target_inverse, size(link.target));
    let squares: f64 = link
        .points
        .iter()
        .filter_map(|(from, to)| Some(predict(*from, query, target, lens)?.distance(*to).powi(2)))
        .sum();
    (squares / link.points.len().max(1) as f64).sqrt()
}

fn residuals(
    parameters: &[f64],
    reference: &Homography,
    samples: &[Samples],
    sizes: &[(f64, f64)],
) -> Vec<f64> {
    let count = sizes.len();
    let bend = parameters.get((count - 1) * 8).copied().unwrap_or(0.0);
    let lens = LensDistortion {
        curvature: bend / edge_distance_squared(sizes),
    };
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
        let lens = if sample.measured {
            lens
        } else {
            LensDistortion::NONE
        };
        let points = sample.points.iter().zip(&sample.expected);
        for ((point, expected), trust) in points.zip(&sample.trust) {
            let weight = sample.weight * trust.sqrt();
            match predict(
                *point,
                (query, sample.query_size),
                (target_inverse, sample.target_size),
                lens,
            ) {
                Some(predicted) => {
                    residuals.push((predicted.x - expected.x) * weight);
                    residuals.push((predicted.y - expected.y) * weight);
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
    sizes: &[(f64, f64)],
    base: &[f64],
) -> DMatrix<f64> {
    let columns = parameters.len();
    let mut matrix = DMatrix::zeros(base.len(), columns);
    for column in 0..columns {
        let epsilon = 1e-7 * (1.0 + parameters[column].abs());
        let mut perturbed = parameters.to_vec();
        perturbed[column] += epsilon;
        let shifted = residuals(&perturbed, reference, samples, sizes);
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
            points: Vec::new(),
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
        let refined = fit_frames(&initial, &[FRAME; 3], &row_of_three()).0;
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
            fit_frames(&initial[..1], &[FRAME], &overlap).0,
            initial[..1]
        );
        assert_eq!(fit_frames(&initial, &[FRAME; 2], &[]).0, initial);
        assert_eq!(fit_frames(&initial, &[FRAME], &overlap).0, initial);
        assert_eq!(fit_frames(&initial, &[FRAME; 2], &apart).0, initial);
        assert_ne!(fit_frames(&initial, &[FRAME; 2], &overlap).0, initial);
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

        let exact = residuals(&offset(100.0, 0.0), &reference, &samples, &[FRAME; 2]);
        assert_eq!(exact.len(), samples[0].points.len() * 2);
        assert!(exact.iter().all(|value| value.abs() < 1e-9));

        let off = residuals(&offset(101.0, -2.0), &reference, &samples, &[FRAME; 2]);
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
            &[FRAME; 2],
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

    /// Film spots that two frames share when `lens` bends both scans.
    fn film_link(place: &Homography, lens: LensDistortion) -> PairLink {
        let (width, height) = (FRAME.0 as u32, FRAME.1 as u32);
        let points = (0..200)
            .map(|index| Point::new((index % 20) as f64 * 14.0, (index / 20) as f64 * 29.0))
            .filter_map(|film| {
                let to = place.transform(film)?;
                Some((
                    lens.bend(film, width, height)?,
                    lens.bend(to, width, height)?,
                ))
            })
            .collect();
        PairLink {
            points,
            ..link(1, 0, *place)
        }
    }

    #[test]
    fn measured_overlaps_reveal_the_lens() {
        let place = Homography::from_rows([
            [0.999, -0.011, 110.0],
            [0.012, 1.001, 6.0],
            [2e-6, -3e-6, 1.0],
        ]);
        let lens = LensDistortion {
            curvature: 0.02 / 200.0f64.powi(2),
        };
        let mut link = film_link(&place, lens);
        // Dust in one scan, far from where the film says.
        for (_, to) in link.points.iter_mut().step_by(12) {
            to.x += 9.0;
        }
        let rough = [Homography::identity(), Homography::translation(105.0, 9.0)];
        let (fitted, found) = fit_frames(&rough, &[FRAME; 2], std::slice::from_ref(&link));
        assert!(
            (found.curvature / lens.curvature - 1.0).abs() < 0.05,
            "{found:?}"
        );
        // One point in twelve is 9 px off, all others fit.
        let error = fit_error(&link, &fitted, found, &[FRAME; 2]);
        assert!((error - 9.0 / 12.0f64.sqrt()).abs() < 0.2, "{error}");
        for corner in [Point::new(0.0, 0.0), Point::new(280.0, 270.0)] {
            let expected = place.transform(corner).unwrap();
            let actual = fitted[1].transform(corner).unwrap();
            assert!(actual.distance(expected) < 0.2, "{actual:?} {expected:?}");
        }
    }

    #[test]
    fn an_overlap_without_measured_points_does_not_hide_the_lens() {
        let lens = LensDistortion {
            curvature: 0.02 / 200.0f64.powi(2),
        };
        let place = Homography::translation(110.0, 6.0);
        let measured = film_link(&place, lens);
        let matched = link(2, 1, Homography::translation(0.0, 90.0));
        let rough = [Homography::identity(), place, place];
        let (_, found) = fit_frames(&rough, &[FRAME; 3], &[measured, matched]);
        assert!(
            (found.curvature / lens.curvature - 1.0).abs() < 0.05,
            "{found:?}"
        );
    }

    #[test]
    fn a_fit_without_a_reason_for_a_lens_has_none() {
        let place = Homography::translation(110.0, 6.0);
        let rough = [Homography::identity(), Homography::translation(105.0, 9.0)];
        let straight = film_link(&place, LensDistortion::NONE);
        let (fitted, lens) = fit_frames(&rough, &[FRAME; 2], &[straight]);
        assert!(lens.is_none(), "{lens:?}");
        assert!((origin_of(&fitted[1]).x - 110.0).abs() < 1e-3);

        // Features leave no measured points, so they cannot tell a lens.
        let (fitted, lens) = fit_frames(&rough, &[FRAME; 2], &[link(1, 0, place)]);
        assert!(lens.is_none());
        assert!((origin_of(&fitted[1]).x - 110.0).abs() < 1e-3);
        assert_eq!(
            fit_frames(&rough, &[FRAME; 2], &[]),
            (rough.to_vec(), LensDistortion::NONE)
        );
    }
}
