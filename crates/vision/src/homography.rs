//! RANSAC + normalized DLT homography estimation.

use std::collections::HashSet;

use nalgebra::DMatrix;
use stitch_domain::{
    CoreError, CoreResult, FeatureMatch, FeatureSet, Homography, HomographyEstimate,
    HomographyEstimator, Point, StitchOptions,
};

/// Robust estimator using a four-point minimal DLT inside RANSAC and a
/// least-squares refinement on the final inlier set.
#[derive(Clone, Debug)]
pub struct RansacHomographyEstimator {
    /// Seed for the deterministic pseudo-random sample order.
    pub seed: u64,
}

impl Default for RansacHomographyEstimator {
    fn default() -> Self {
        Self { seed: 0x5EED_51F7 }
    }
}

/// Offsets added to the configured seed. RANSAC is deterministic per seed, so
/// a failed attempt is retried with a different sample order instead of giving
/// up on a pair that another draw would register.
const RETRY_OFFSETS: [u64; 3] = [0, 0x2545_F491_4F6C_DD1D, 0x9E37_79B9_7F4A_7C15];

impl RansacHomographyEstimator {
    #[cfg(test)]
    fn with_seed(seed: u64) -> Self {
        Self { seed }
    }

    fn estimate_once(
        &self,
        query: &FeatureSet,
        train: &FeatureSet,
        matches: &[FeatureMatch],
        options: &StitchOptions,
        seed: u64,
    ) -> CoreResult<HomographyEstimate> {
        let mut source = Vec::with_capacity(matches.len());
        let mut destination = Vec::with_capacity(matches.len());
        for m in matches {
            let Some(query_feature) = query.features.get(m.query_index) else {
                continue;
            };
            let Some(train_feature) = train.features.get(m.train_index) else {
                continue;
            };
            source.push(Point::new(
                query_feature.keypoint.x as f64,
                query_feature.keypoint.y as f64,
            ));
            destination.push(Point::new(
                train_feature.keypoint.x as f64,
                train_feature.keypoint.y as f64,
            ));
        }

        if source.len() < 4 {
            return Err(CoreError::Homography(format!(
                "need at least 4 correspondences, got {}",
                source.len()
            )));
        }

        let (normalized_source, source_norm) = normalize_points(&source);
        let (normalized_destination, destination_norm) = normalize_points(&destination);
        let threshold = options.ransac_threshold.max(0.5);
        let threshold_squared = threshold * threshold;
        let sample_count = source.len();
        let iterations = options.ransac_iterations.max(100);

        let mut rng = SplitMix64::new(seed);
        let mut best_inliers: Vec<usize> = Vec::new();
        let mut best_homography: Option<Homography> = None;
        let mut required_iterations = iterations;
        let mut iteration = 0usize;

        while iteration < required_iterations {
            iteration += 1;
            let sample = rng.sample_distinct(4, sample_count);
            if sample.len() != 4 {
                continue;
            }
            if is_degenerate(&sample, &normalized_source)
                || is_degenerate(&sample, &normalized_destination)
            {
                continue;
            }

            let src: Vec<Point> = sample.iter().map(|&i| normalized_source[i]).collect();
            let dst: Vec<Point> = sample.iter().map(|&i| normalized_destination[i]).collect();
            let Some(h_normalized) = solve_dlt(&src, &dst) else {
                continue;
            };
            let Some(homography) = denormalize(&h_normalized, &source_norm, &destination_norm)
            else {
                continue;
            };

            let inliers = collect_inliers(&homography, &source, &destination, threshold_squared);
            if inliers.len() > best_inliers.len() {
                best_inliers = inliers;
                best_homography = Some(homography);
                // No later sample can beat a set that holds every point.
                if best_inliers.len() == sample_count {
                    break;
                }
                required_iterations =
                    adaptive_iterations(required_iterations, best_inliers.len(), sample_count);
            }
        }

        let mut homography = best_homography.ok_or_else(|| {
            CoreError::Homography("RANSAC did not find a valid transform".to_owned())
        })?;
        if best_inliers.len() < 4 {
            return Err(CoreError::Homography(
                "RANSAC found no geometrically consistent set".to_owned(),
            ));
        }

        // Refine twice on the inlier set. Only keep a refinement when its
        // accuracy gain outweighs the reprojection error it introduces.
        let mut best_score = fit_score(
            best_inliers.len(),
            compute_rms(&homography, &source, &destination, &best_inliers),
        );
        for _ in 0..2 {
            let src: Vec<Point> = best_inliers.iter().map(|&i| normalized_source[i]).collect();
            let dst: Vec<Point> = best_inliers
                .iter()
                .map(|&i| normalized_destination[i])
                .collect();
            let Some(h_normalized) = solve_dlt(&src, &dst) else {
                break;
            };
            let Some(refined) = denormalize(&h_normalized, &source_norm, &destination_norm) else {
                break;
            };
            let inliers = collect_inliers(&refined, &source, &destination, threshold_squared);
            if inliers.len() < 4 || !is_plausible(&refined, &source, &inliers) {
                break;
            }
            let refined_rms = compute_rms(&refined, &source, &destination, &inliers);
            let refined_score = fit_score(inliers.len(), refined_rms);
            if refined_score <= best_score {
                break;
            }
            homography = refined;
            best_inliers = inliers;
            best_score = refined_score;
        }

        if best_inliers.len() < options.min_inliers {
            return Err(CoreError::Homography(format!(
                "only {} inliers (minimum {})",
                best_inliers.len(),
                options.min_inliers
            )));
        }
        if !homography.is_finite() || homography.inverse().is_none() {
            return Err(CoreError::Homography(
                "estimated homography is not invertible".to_owned(),
            ));
        }
        if !is_plausible(&homography, &source, &best_inliers) {
            return Err(CoreError::Homography(
                "estimated homography is geometrically implausible".to_owned(),
            ));
        }

        let rms_error = compute_rms(&homography, &source, &destination, &best_inliers);
        let num_matches = matches.len();

        Ok(HomographyEstimate {
            homography,
            inliers: best_inliers,
            rms_error,
            num_matches,
        })
    }
}

impl HomographyEstimator for RansacHomographyEstimator {
    fn estimate(
        &self,
        query: &FeatureSet,
        train: &FeatureSet,
        matches: &[FeatureMatch],
        options: &StitchOptions,
    ) -> CoreResult<HomographyEstimate> {
        let mut last_error = None;
        for offset in RETRY_OFFSETS {
            let seed = self.seed.wrapping_add(offset);
            match self.estimate_once(query, train, matches, options, seed) {
                Ok(estimate) => return Ok(estimate),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error
            .unwrap_or_else(|| CoreError::Homography("no transform could be estimated".to_owned())))
    }
}

/// Lowers the RANSAC iteration count to what a 99.9% chance of drawing one
/// all-inlier sample needs at the current inlier ratio, but not below 100.
fn adaptive_iterations(required: usize, inliers: usize, samples: usize) -> usize {
    let ratio = inliers as f64 / samples as f64;
    if ratio <= 0.05 {
        return required;
    }
    let success = 0.999f64;
    let probability = ratio.powi(4);
    if probability >= 1.0 {
        return required;
    }
    let estimate = ((1.0 - success).ln() / (1.0 - probability).ln()).ceil() as usize;
    required.min(estimate.max(100)).max(50)
}

fn compute_rms(
    homography: &Homography,
    source: &[Point],
    destination: &[Point],
    inliers: &[usize],
) -> f64 {
    let mut squared_error = 0.0;
    let mut count = 0usize;
    for &index in inliers {
        if let Some(projected) = homography.transform(source[index]) {
            let error = projected.distance(destination[index]);
            squared_error += error * error;
            count += 1;
        }
    }
    if count == 0 {
        return f64::INFINITY;
    }
    (squared_error / count as f64).sqrt()
}

/// More inliers are better, but not at the price of a much worse fit.
fn fit_score(inliers: usize, rms: f64) -> f64 {
    inliers as f64 / (1.0 + rms.max(0.0))
}

fn solve_dlt(source: &[Point], destination: &[Point]) -> Option<Homography> {
    if source.len() != destination.len() || source.len() < 4 {
        return None;
    }
    // Pad to at least 9 rows so the thin SVD exposes all nine right singular
    // vectors. With only four correspondences the 8x9 system has a
    // one-dimensional nullspace that would otherwise be missing from `v_t`.
    let rows = (source.len() * 2).max(9);
    let mut matrix = DMatrix::<f64>::zeros(rows, 9);
    for (index, (src, dst)) in source.iter().zip(destination).enumerate() {
        let row = index * 2;
        matrix[(row, 0)] = -src.x;
        matrix[(row, 1)] = -src.y;
        matrix[(row, 2)] = -1.0;
        matrix[(row, 6)] = dst.x * src.x;
        matrix[(row, 7)] = dst.x * src.y;
        matrix[(row, 8)] = dst.x;

        matrix[(row + 1, 3)] = -src.x;
        matrix[(row + 1, 4)] = -src.y;
        matrix[(row + 1, 5)] = -1.0;
        matrix[(row + 1, 6)] = dst.y * src.x;
        matrix[(row + 1, 7)] = dst.y * src.y;
        matrix[(row + 1, 8)] = dst.y;
    }

    let svd = matrix.svd(true, true);
    let v_t = svd.v_t?;
    if v_t.ncols() < 9 {
        return None;
    }
    let row = v_t.row(v_t.nrows() - 1);
    let mut values = [0.0f64; 9];
    for (index, value) in row.iter().enumerate() {
        values[index] = *value;
    }
    let homography = Homography { m: values };
    if !homography.is_finite() || homography.determinant().abs() < 1e-12 {
        return None;
    }
    Some(homography)
}

/// Hartley normalization: translate the centroid to the origin and scale the
/// mean distance to sqrt(2).
fn normalize_points(points: &[Point]) -> (Vec<Point>, Homography) {
    let count = points.len().max(1) as f64;
    let cx = points.iter().map(|p| p.x).sum::<f64>() / count;
    let cy = points.iter().map(|p| p.y).sum::<f64>() / count;
    let mean_distance = points
        .iter()
        .map(|p| ((p.x - cx).powi(2) + (p.y - cy).powi(2)).sqrt())
        .sum::<f64>()
        / count;
    let scale = if mean_distance > 1e-9 {
        2.0f64.sqrt() / mean_distance
    } else {
        1.0
    };
    let transform = Homography::from_rows([
        [scale, 0.0, -scale * cx],
        [0.0, scale, -scale * cy],
        [0.0, 0.0, 1.0],
    ]);
    let normalized = points
        .iter()
        .map(|&point| transform.transform(point).unwrap_or(point))
        .collect();
    (normalized, transform)
}

fn denormalize(
    normalized: &Homography,
    source_norm: &Homography,
    destination_norm: &Homography,
) -> Option<Homography> {
    let destination_inverse = destination_norm.inverse()?;
    let homography = destination_inverse.then(normalized).then(source_norm);
    if homography.is_finite() {
        Some(homography)
    } else {
        None
    }
}

fn collect_inliers(
    homography: &Homography,
    source: &[Point],
    destination: &[Point],
    threshold_squared: f64,
) -> Vec<usize> {
    let mut inliers = Vec::new();
    for index in 0..source.len() {
        let Some(projected) = homography.transform(source[index]) else {
            continue;
        };
        let dx = projected.x - destination[index].x;
        let dy = projected.y - destination[index].y;
        if dx * dx + dy * dy <= threshold_squared {
            inliers.push(index);
        }
    }
    inliers
}

/// Rejects transforms that flip, compress or shear the image far beyond what
/// overlapping camera scans can produce. The bounds are intentionally generous:
/// they keep perspective alignment working while filtering false matches that
/// happen to satisfy the reprojection threshold.
fn is_plausible(homography: &Homography, source: &[Point], inliers: &[usize]) -> bool {
    let Some((min_x, max_x, min_y, max_y)) = inlier_bounds(source, inliers) else {
        return false;
    };
    let width = (max_x - min_x).max(1.0);
    let height = (max_y - min_y).max(1.0);
    let corners = [
        Point::new(min_x, min_y),
        Point::new(max_x, min_y),
        Point::new(max_x, max_y),
        Point::new(min_x, max_y),
    ];
    let mut mapped = [Point::default(); 4];
    for (index, corner) in corners.into_iter().enumerate() {
        let Some(point) = homography.transform(corner) else {
            return false;
        };
        mapped[index] = point;
    }
    outline_is_plausible(&mapped, width, height)
}

/// Checks the mapped outline of a `width` x `height` box, its corners in the
/// order top left, top right, bottom right, bottom left.
fn outline_is_plausible(mapped: &[Point; 4], width: f64, height: f64) -> bool {
    // A non-positive signed area means the frame outline was mirrored by the
    // projective term.
    let area = polygon_area(mapped);
    if area < 1.0 {
        return false;
    }
    let mapped_area_ratio = area / (width * height);
    if !(0.10..=12.0).contains(&mapped_area_ratio) {
        return false;
    }

    let edges = [
        mapped[0].distance(mapped[1]) / width,
        mapped[2].distance(mapped[3]) / width,
        mapped[1].distance(mapped[2]) / height,
        mapped[0].distance(mapped[3]) / height,
    ];
    if edges.iter().any(|edge| !(0.20..=5.0).contains(edge)) {
        return false;
    }
    let horizontal_scale = (edges[0] + edges[1]) * 0.5;
    let vertical_scale = (edges[2] + edges[3]) * 0.5;
    let anisotropy = (horizontal_scale / vertical_scale.max(1e-9))
        .max(vertical_scale / horizontal_scale.max(1e-9));
    if anisotropy > 3.0 {
        return false;
    }
    let opposite_edge_ratio = (edges[0] / edges[1].max(1e-9))
        .max(edges[1] / edges[0].max(1e-9))
        .max(edges[2] / edges[3].max(1e-9))
        .max(edges[3] / edges[2].max(1e-9));
    opposite_edge_ratio <= 3.5
}

fn inlier_bounds(source: &[Point], inliers: &[usize]) -> Option<(f64, f64, f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &index in inliers {
        let point = source.get(index).copied()?;
        min_x = min_x.min(point.x);
        max_x = max_x.max(point.x);
        min_y = min_y.min(point.y);
        max_y = max_y.max(point.y);
    }
    (min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite())
        .then_some((min_x, max_x, min_y, max_y))
}

fn polygon_area(points: &[Point; 4]) -> f64 {
    0.5 * ((points[0].x * points[1].y - points[1].x * points[0].y)
        + (points[1].x * points[2].y - points[2].x * points[1].y)
        + (points[2].x * points[3].y - points[3].x * points[2].y)
        + (points[3].x * points[0].y - points[0].x * points[3].y))
}

fn is_degenerate(sample: &[usize], points: &[Point]) -> bool {
    for i in 0..sample.len() {
        for j in (i + 1)..sample.len() {
            for k in (j + 1)..sample.len() {
                let a = points[sample[i]];
                let b = points[sample[j]];
                let c = points[sample[k]];
                let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
                if area.abs() < 1e-8 {
                    return true;
                }
            }
        }
    }
    false
}

/// Deterministic SplitMix64 with the tiny helpers RANSAC needs.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn sample_distinct(&mut self, count: usize, range: usize) -> Vec<usize> {
        if count > range {
            return Vec::new();
        }
        let mut seen = HashSet::with_capacity(count);
        let mut result = Vec::with_capacity(count);
        let mut attempts = 0;
        while result.len() < count && attempts < range * 8 {
            attempts += 1;
            let index = (self.next_u64() % range as u64) as usize;
            if seen.insert(index) {
                result.push(index);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stitch_domain::{Descriptor, Feature, Keypoint, StitchOptions};

    fn feature_set(points: &[Point]) -> FeatureSet {
        FeatureSet::new(
            points
                .iter()
                .map(|point| Feature {
                    keypoint: Keypoint {
                        x: point.x as f32,
                        y: point.y as f32,
                        scale: 2.0,
                        orientation: 0.0,
                        response: 1.0,
                    },
                    descriptor: Descriptor::from_slice(&[0.1; 128]).unwrap(),
                })
                .collect(),
        )
    }

    fn matches(count: usize) -> Vec<FeatureMatch> {
        (0..count).map(|i| FeatureMatch::new(i, i, 1.0)).collect()
    }

    #[test]
    fn recovers_known_transform_with_outliers() {
        let transform = Homography::from_rows([
            [1.1, -0.15, 25.0],
            [0.12, 1.05, -10.0],
            [0.0002, -0.0001, 1.0],
        ]);
        let mut source_points = Vec::new();
        let mut destination_points = Vec::new();
        for y in 0..8 {
            for x in 0..8 {
                let point = Point::new(30.0 + x as f64 * 24.0, 20.0 + y as f64 * 21.0);
                source_points.push(point);
                destination_points.push(transform.transform(point).unwrap());
            }
        }
        // Corrupt 20% of the correspondences.
        for index in (0..destination_points.len()).step_by(5) {
            destination_points[index].x += 90.0;
            destination_points[index].y -= 70.0;
        }

        let query = FeatureSet::new(
            source_points
                .iter()
                .map(|point| Feature {
                    keypoint: Keypoint {
                        x: point.x as f32,
                        y: point.y as f32,
                        scale: 2.0,
                        orientation: 0.0,
                        response: 1.0,
                    },
                    descriptor: Descriptor::from_slice(&[0.1; 128]).unwrap(),
                })
                .collect(),
        );
        let train = FeatureSet::new(
            destination_points
                .iter()
                .map(|point| Feature {
                    keypoint: Keypoint {
                        x: point.x as f32,
                        y: point.y as f32,
                        scale: 2.0,
                        orientation: 0.0,
                        response: 1.0,
                    },
                    descriptor: Descriptor::from_slice(&[0.1; 128]).unwrap(),
                })
                .collect(),
        );
        let all_matches: Vec<FeatureMatch> = (0..source_points.len())
            .map(|i| FeatureMatch::new(i, i, 1.0))
            .collect();
        let options = StitchOptions {
            min_inliers: 20,
            ..StitchOptions::default()
        };
        let estimate = RansacHomographyEstimator::default()
            .estimate(&query, &train, &all_matches, &options)
            .unwrap();
        assert!(estimate.inliers.len() > 50);
        let probe = Point::new(80.0, 60.0);
        let actual = estimate.homography.transform(probe).unwrap();
        let expected = transform.transform(probe).unwrap();
        assert!(actual.distance(expected) < 1.0);
        assert!(estimate.rms_error < 1.0);
    }

    #[test]
    fn rejects_too_few_points() {
        let set = feature_set(&[Point::new(0.0, 0.0), Point::new(1.0, 0.0)]);
        let error = RansacHomographyEstimator::default()
            .estimate(&set, &set, &matches(2), &StitchOptions::default())
            .unwrap_err();
        assert!(matches!(error, CoreError::Homography(_)));
    }

    #[test]
    fn rejects_random_correspondences() {
        // Use a deterministic PRNG instead of modular arithmetic: linear
        // congruential sequences can accidentally satisfy an exact
        // homography, which would make this test assert the wrong thing.
        let mut rng = SplitMix64::new(0xC0FF_EE12);
        let mut random_point = |scale_x: f64, scale_y: f64| {
            let x = (rng.next_u64() % 100_000) as f64 / 100_000.0;
            let y = (rng.next_u64() % 100_000) as f64 / 100_000.0;
            Point::new(x * scale_x, y * scale_y)
        };
        let source: Vec<Point> = (0..60).map(|_| random_point(311.0, 271.0)).collect();
        let destination: Vec<Point> = (0..60)
            .map(|_| {
                let point = random_point(307.0, 263.0);
                Point::new(point.x + 500.0, point.y)
            })
            .collect();
        let query = feature_set(&source);
        let train = feature_set(&destination);
        let options = StitchOptions {
            min_inliers: 6,
            ransac_threshold: 1.0,
            ransac_iterations: 100,
            ..StitchOptions::default()
        };
        assert!(RansacHomographyEstimator::default()
            .estimate(&query, &train, &matches(60), &options)
            .is_err());
    }

    #[test]
    fn retries_all_seeds_recover_a_known_transform() {
        let transform = Homography::from_rows([
            [1.05, -0.08, 37.0],
            [0.06, 1.03, -19.0],
            [0.0001, -0.00005, 1.0],
        ]);
        let source: Vec<Point> = (0..8)
            .flat_map(|y| {
                (0..8).map(move |x| Point::new(40.0 + x as f64 * 28.0, 30.0 + y as f64 * 26.0))
            })
            .collect();
        let destination: Vec<Point> = source
            .iter()
            .map(|point| transform.transform(*point).unwrap())
            .collect();
        let query = feature_set(&source);
        let train = feature_set(&destination);
        let all_matches: Vec<FeatureMatch> = (0..source.len())
            .map(|i| FeatureMatch::new(i, i, 1.0))
            .collect();
        let options = StitchOptions {
            min_inliers: 30,
            ..StitchOptions::default()
        };
        for seed in [1, 2, 3] {
            let estimate = RansacHomographyEstimator::with_seed(seed)
                .estimate(&query, &train, &all_matches, &options)
                .unwrap_or_else(|error| panic!("seed {seed} failed: {error}"));
            let probe = Point::new(90.0, 70.0);
            let actual = estimate.homography.transform(probe).unwrap();
            let expected = transform.transform(probe).unwrap();
            assert!(
                actual.distance(expected) < 1.0,
                "seed {seed}: {actual:?} != {expected:?}"
            );
        }
    }

    fn assert_rejected(transform: Homography) {
        let source: Vec<Point> = (0..8)
            .flat_map(|y| {
                (0..8).map(move |x| Point::new(40.0 + x as f64 * 30.0, 30.0 + y as f64 * 28.0))
            })
            .collect();
        let destination: Vec<Point> = source
            .iter()
            .map(|point| transform.transform(*point).unwrap())
            .collect();
        let query = feature_set(&source);
        let train = feature_set(&destination);
        let all_matches: Vec<FeatureMatch> = (0..source.len())
            .map(|i| FeatureMatch::new(i, i, 1.0))
            .collect();
        let result = RansacHomographyEstimator::default().estimate(
            &query,
            &train,
            &all_matches,
            &StitchOptions::default(),
        );
        assert!(
            matches!(result, Err(CoreError::Homography(_))),
            "unexpected success: {:?}",
            result.map(|estimate| estimate.homography)
        );
    }

    // A false match set can be perfectly consistent with a homography that
    // mirrors or wildly distorts the scan. It must not be accepted just
    // because RANSAC found many inliers.
    #[test]
    fn rejects_an_anisotropic_stretch() {
        assert_rejected(Homography::from_rows([
            [0.33, 0.0, 275.0],
            [0.0, 4.58, 500.0],
            [0.0, 0.0, 1.0],
        ]));
    }

    #[test]
    fn rejects_a_mirrored_transform() {
        assert_rejected(Homography::from_rows([
            [-1.0, 0.0, 400.0],
            [0.0, 1.0, 10.0],
            [0.0, 0.0, 1.0],
        ]));
    }

    #[test]
    fn sample_contains_distinct_indices() {
        let mut rng = SplitMix64::new(3);
        for _ in 0..100 {
            let sample = rng.sample_distinct(4, 10);
            let set: HashSet<_> = sample.iter().copied().collect();
            assert_eq!(sample.len(), 4);
            assert_eq!(set.len(), 4);
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn assert_same_homography(actual: &Homography, expected: &Homography) {
        for (a, e) in actual.m.iter().zip(expected.m) {
            assert!(
                (a / actual.m[8] - e / expected.m[8]).abs() < 1e-6,
                "{actual:?} != {expected:?}"
            );
        }
    }

    fn projective() -> Homography {
        Homography::from_rows([
            [1.05, -0.08, 37.0],
            [0.06, 1.03, -19.0],
            [0.0001, -0.00005, 1.0],
        ])
    }

    fn grid(columns: usize, rows: usize) -> Vec<Point> {
        (0..rows)
            .flat_map(|y| {
                (0..columns)
                    .map(move |x| Point::new(40.0 + x as f64 * 30.0, 30.0 + y as f64 * 25.0))
            })
            .collect()
    }

    fn estimate_points(
        source: &[Point],
        destination: &[Point],
        all_matches: &[FeatureMatch],
        options: &StitchOptions,
    ) -> CoreResult<HomographyEstimate> {
        RansacHomographyEstimator::default().estimate(
            &feature_set(source),
            &feature_set(destination),
            all_matches,
            options,
        )
    }

    #[test]
    fn four_exact_correspondences_are_enough() {
        let source = [
            Point::new(10.0, 10.0),
            Point::new(110.0, 10.0),
            Point::new(110.0, 90.0),
            Point::new(10.0, 90.0),
        ];
        let destination: Vec<Point> = source
            .iter()
            .map(|point| projective().transform(*point).unwrap())
            .collect();
        let options = StitchOptions {
            min_inliers: 4,
            ..StitchOptions::default()
        };
        let estimate = estimate_points(&source, &destination, &matches(4), &options).unwrap();
        assert_eq!(estimate.inliers, vec![0, 1, 2, 3]);
        assert_eq!(estimate.num_matches, 4);
        assert!(estimate.rms_error < 1e-4, "rms {}", estimate.rms_error);
        assert_same_homography(&estimate.homography, &projective());
    }

    #[test]
    fn matches_to_missing_features_are_skipped_but_counted() {
        let source = grid(4, 1);
        let destination: Vec<Point> = source
            .iter()
            .map(|point| projective().transform(*point).unwrap())
            .chain([Point::new(0.0, 0.0)])
            .collect();
        let source = [source, grid(4, 2)[4..].to_vec()].concat();
        let options = StitchOptions {
            min_inliers: 4,
            ..StitchOptions::default()
        };
        // Index 9 exists in neither set; index 4 has no train feature.
        let mut with_missing = matches(4);
        with_missing.push(FeatureMatch::new(9, 9, 1.0));
        with_missing.push(FeatureMatch::new(5, 9, 1.0));
        let source_square = [
            Point::new(10.0, 10.0),
            Point::new(110.0, 10.0),
            Point::new(110.0, 90.0),
            Point::new(10.0, 90.0),
        ];
        let destination_square: Vec<Point> = source_square
            .iter()
            .map(|point| projective().transform(*point).unwrap())
            .collect();
        let estimate =
            estimate_points(&source_square, &destination_square, &with_missing, &options).unwrap();
        assert_eq!(estimate.inliers, vec![0, 1, 2, 3]);
        assert_eq!(estimate.num_matches, 6);

        let three_found = [matches(3), vec![FeatureMatch::new(9, 9, 1.0)]].concat();
        assert!(estimate_points(&source, &destination, &three_found, &options).is_err());
    }

    #[test]
    fn inlier_count_must_reach_the_minimum() {
        let source = grid(5, 5);
        let mut destination: Vec<Point> = source
            .iter()
            .map(|point| projective().transform(*point).unwrap())
            .collect();
        // The last five correspondences are false matches.
        for (offset, point) in destination[20..].iter_mut().enumerate() {
            point.x += 60.0 + offset as f64 * 17.0;
            point.y -= 45.0 + offset as f64 * 11.0;
        }
        let at_minimum = StitchOptions {
            min_inliers: 20,
            ..StitchOptions::default()
        };
        let estimate = estimate_points(&source, &destination, &matches(25), &at_minimum).unwrap();
        assert_eq!(estimate.inliers, (0..20).collect::<Vec<_>>());
        assert_eq!(estimate.num_matches, 25);
        assert!(estimate.rms_error < 1e-4, "rms {}", estimate.rms_error);

        let above_minimum = StitchOptions {
            min_inliers: 21,
            ..StitchOptions::default()
        };
        assert!(estimate_points(&source, &destination, &matches(25), &above_minimum).is_err());
    }

    #[test]
    fn reprojection_threshold_separates_inliers() {
        let source = grid(5, 4);
        let mut destination: Vec<Point> = source
            .iter()
            .map(|point| projective().transform(*point).unwrap())
            .collect();
        // With the default threshold of 4 px, 3.5 px of error is an inlier and
        // 4.5 px is not.
        destination[7].x += 3.5;
        destination[12].y -= 4.5;
        let estimate = estimate_points(
            &source,
            &destination,
            &matches(20),
            &StitchOptions::default(),
        )
        .unwrap();
        let expected: Vec<usize> = (0..20).filter(|&index| index != 12).collect();
        assert_eq!(estimate.inliers, expected);
        assert!(estimate.rms_error > 0.1 && estimate.rms_error < 1.0);
    }

    #[test]
    fn adaptive_iterations_follow_the_inlier_ratio() {
        // ln(0.001) / ln(1 - 0.5^4) = 107.03
        assert_eq!(adaptive_iterations(2500, 50, 100), 108);
        // ln(0.001) / ln(1 - 0.3^4) = 849.9
        assert_eq!(adaptive_iterations(2500, 30, 100), 850);
        assert_eq!(adaptive_iterations(2500, 90, 100), 100);
        assert_eq!(adaptive_iterations(80, 50, 100), 80);
        assert_eq!(adaptive_iterations(2500, 5, 100), 2500);
        assert_eq!(adaptive_iterations(2500, 100, 100), 2500);
    }

    #[test]
    fn rms_covers_only_the_inliers() {
        let identity = Homography::identity();
        let source = [
            Point::new(0.0, 0.0),
            Point::new(1.0, 1.0),
            Point::new(5.0, 5.0),
        ];
        let destination = [
            Point::new(3.0, 0.0),
            Point::new(1.0, 5.0),
            Point::new(0.0, 0.0),
        ];
        assert!(close(
            compute_rms(&identity, &source, &destination, &[0, 1]),
            12.5f64.sqrt()
        ));
        assert!(close(
            compute_rms(&identity, &source, &destination, &[1]),
            4.0
        ));
        assert_eq!(
            compute_rms(&identity, &source, &destination, &[]),
            f64::INFINITY
        );
        let to_infinity =
            Homography::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]]);
        assert_eq!(
            compute_rms(&to_infinity, &source, &destination, &[0, 1]),
            f64::INFINITY
        );
    }

    #[test]
    fn fit_score_trades_inliers_against_error() {
        assert!(close(fit_score(10, 1.0), 5.0));
        assert!(close(fit_score(12, 0.5), 8.0));
        assert!(close(fit_score(10, -3.0), 10.0));
    }

    #[test]
    fn dlt_solves_four_and_more_correspondences() {
        let transform =
            Homography::from_rows([[1.2, 0.1, 0.3], [-0.2, 0.9, -0.4], [0.05, -0.03, 1.0]]);
        let source = [
            Point::new(-1.0, -1.0),
            Point::new(1.2, -0.9),
            Point::new(0.8, 1.1),
            Point::new(-1.1, 0.7),
            Point::new(0.1, 0.2),
            Point::new(-0.4, 0.9),
            Point::new(0.6, -0.3),
            Point::new(1.4, 0.4),
        ];
        let destination: Vec<Point> = source
            .iter()
            .map(|point| transform.transform(*point).unwrap())
            .collect();
        for count in [4, 8] {
            let solved = solve_dlt(&source[..count], &destination[..count]).unwrap();
            assert_same_homography(&solved, &transform);
        }
        assert!(solve_dlt(&source[..3], &destination[..3]).is_none());
        assert!(solve_dlt(&source[..5], &destination[..4]).is_none());
    }

    #[test]
    fn normalization_centres_points_at_a_mean_distance_of_sqrt_2() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(4.0, 0.0),
            Point::new(0.0, 4.0),
            Point::new(4.0, 4.0),
        ];
        let (normalized, transform) = normalize_points(&points);
        let expected = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
        for (point, (x, y)) in normalized.iter().zip(expected) {
            assert!(close(point.x, x) && close(point.y, y), "{point:?}");
        }
        let wanted = [0.5, 0.0, -1.0, 0.0, 0.5, -1.0, 0.0, 0.0, 1.0];
        for (a, e) in transform.m.iter().zip(wanted) {
            assert!(close(*a, e), "{transform:?}");
        }

        let (normalized, transform) = normalize_points(&[Point::new(3.0, -2.0); 3]);
        assert!(normalized
            .iter()
            .all(|point| close(point.x, 0.0) && close(point.y, 0.0)));
        let wanted = [1.0, 0.0, -3.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0];
        for (a, e) in transform.m.iter().zip(wanted) {
            assert!(close(*a, e), "{transform:?}");
        }
    }

    #[test]
    fn denormalization_undoes_both_normalizations() {
        let source_norm =
            Homography::from_rows([[2.0, 0.0, -1.0], [0.0, 2.0, 3.0], [0.0, 0.0, 1.0]]);
        let destination_norm =
            Homography::from_rows([[0.5, 0.0, 4.0], [0.0, 0.5, -2.0], [0.0, 0.0, 1.0]]);
        let normalized =
            Homography::from_rows([[1.0, 0.2, 0.5], [-0.1, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        let homography = denormalize(&normalized, &source_norm, &destination_norm).unwrap();
        let point = Point::new(7.0, -3.0);
        let actual = destination_norm
            .transform(homography.transform(point).unwrap())
            .unwrap();
        let expected = normalized
            .transform(source_norm.transform(point).unwrap())
            .unwrap();
        assert!(
            actual.distance(expected) < 1e-9,
            "{actual:?} != {expected:?}"
        );

        let singular = Homography::from_rows([[0.0; 3]; 3]);
        assert!(denormalize(&normalized, &source_norm, &singular).is_none());
    }

    #[test]
    fn inliers_are_within_the_threshold() {
        let identity = Homography::identity();
        let source = [Point::new(1.0, 1.0); 6];
        let destination = [
            Point::new(3.0, 1.0),  // 4.00: on the threshold
            Point::new(2.5, 1.0),  // 2.25
            Point::new(1.0, -1.1), // 4.41
            Point::new(2.0, 2.0),  // 2.00
            Point::new(-0.5, 1.0), // 2.25
            Point::new(3.0, 2.0),  // 5.00
        ];
        assert_eq!(
            collect_inliers(&identity, &source, &destination, 4.0),
            vec![0, 1, 3, 4]
        );
    }

    #[test]
    fn inlier_bounds_span_only_the_inliers() {
        let source = [
            Point::new(3.0, 4.0),
            Point::new(-1.0, 7.0),
            Point::new(5.0, -2.0),
            Point::new(100.0, 100.0),
        ];
        assert_eq!(
            inlier_bounds(&source, &[0, 1, 2]),
            Some((-1.0, 5.0, -2.0, 7.0))
        );
        assert_eq!(inlier_bounds(&source, &[]), None);
        assert_eq!(inlier_bounds(&source, &[0, 4]), None);
    }

    #[test]
    fn polygon_area_is_signed() {
        let outline = [
            Point::new(1.0, 1.0),
            Point::new(5.0, 2.0),
            Point::new(4.0, 6.0),
            Point::new(0.0, 4.0),
        ];
        assert!(close(polygon_area(&outline), 15.5));
        let reversed = [outline[3], outline[2], outline[1], outline[0]];
        assert!(close(polygon_area(&reversed), -15.5));
    }

    fn rectangle(width: f64, height: f64) -> [Point; 4] {
        [
            Point::new(0.0, 0.0),
            Point::new(width, 0.0),
            Point::new(width, height),
            Point::new(0.0, height),
        ]
    }

    /// Top edge `top`, bottom edge `bottom`, both centred, 128 apart.
    fn trapezoid(top: f64, bottom: f64) -> [Point; 4] {
        [
            Point::new(64.0 - top / 2.0, 0.0),
            Point::new(64.0 + top / 2.0, 0.0),
            Point::new(64.0 + bottom / 2.0, 128.0),
            Point::new(64.0 - bottom / 2.0, 128.0),
        ]
    }

    fn transposed(outline: [Point; 4]) -> [Point; 4] {
        // Swapping x and y mirrors, so the corner order changes too.
        let swap = |point: Point| Point::new(point.y, point.x);
        [
            swap(outline[0]),
            swap(outline[3]),
            swap(outline[2]),
            swap(outline[1]),
        ]
    }

    #[test]
    fn outline_plausibility_limits() {
        let plausible = |outline: [Point; 4]| outline_is_plausible(&outline, 128.0, 128.0);
        assert!(plausible(rectangle(128.0, 128.0)));
        let square = rectangle(128.0, 128.0);
        assert!(
            !plausible([square[0], square[3], square[2], square[1]]),
            "mirrored"
        );
        // Mapped area ratio of 0.09 and 0.1024.
        assert!(!plausible(rectangle(38.4, 38.4)));
        assert!(plausible(rectangle(40.96, 40.96)));
        // An edge longer than five times its source.
        assert!(!plausible(rectangle(704.0, 256.0)));
        assert!(plausible(rectangle(627.2, 256.0)));
        // Anisotropy of exactly 3, of 2.5 and above 3, in both directions.
        assert!(plausible(rectangle(384.0, 128.0)));
        assert!(plausible(rectangle(384.0, 153.6)));
        assert!(!plausible(rectangle(409.6, 128.0)));
        assert!(!plausible(rectangle(128.0, 409.6)));
        // Opposite edges at a ratio of exactly 3.5 and of 3.75, on each side.
        for outline in [trapezoid(224.0, 64.0), trapezoid(64.0, 224.0)] {
            assert!(plausible(outline));
            assert!(plausible(transposed(outline)));
        }
        for outline in [trapezoid(240.0, 64.0), trapezoid(64.0, 240.0)] {
            assert!(!plausible(outline));
            assert!(!plausible(transposed(outline)));
        }
    }

    #[test]
    fn plausibility_uses_the_inlier_box() {
        let source = [
            Point::new(10.0, 20.0),
            Point::new(110.0, 20.0),
            Point::new(110.0, 70.0),
            Point::new(10.0, 70.0),
            Point::new(900.0, 900.0),
        ];
        let inliers = [0, 1, 2, 3];
        let scale = |factor: f64| {
            Homography::from_rows([[factor, 0.0, 0.0], [0.0, factor, 0.0], [0.0, 0.0, 1.0]])
        };
        assert!(is_plausible(&Homography::identity(), &source, &inliers));
        // Mapped area ratio of 0.1024 and 0.09.
        assert!(is_plausible(&scale(0.32), &source, &inliers));
        assert!(!is_plausible(&scale(0.3), &source, &inliers));
        assert!(!is_plausible(&Homography::identity(), &source, &[]));
        // The bottom right corner maps to infinity.
        let horizon = Homography::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-0.01, 0.0, 1.1]]);
        assert!(!is_plausible(&horizon, &source, &inliers));
    }

    #[test]
    fn three_collinear_points_make_a_sample_degenerate() {
        let collinear_last = [
            Point::new(0.0, 7.0),
            Point::new(1.0, 1.0),
            Point::new(2.0, 3.0),
            Point::new(3.0, 5.0),
        ];
        assert!(is_degenerate(&[0, 1, 2, 3], &collinear_last));
        assert!(is_degenerate(&[1, 2, 3], &collinear_last));
        assert!(!is_degenerate(&[0, 1, 2], &collinear_last));
        let general = [
            Point::new(1.0, 1.0),
            Point::new(5.0, 2.0),
            Point::new(4.0, 6.0),
            Point::new(0.0, 4.0),
        ];
        assert!(!is_degenerate(&[0, 1, 2, 3], &general));
    }

    #[test]
    fn split_mix_matches_the_reference_sequence() {
        let mut rng = SplitMix64::new(0);
        assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(rng.next_u64(), 0x6E78_9E6A_A1B9_65F4);
    }

    #[test]
    fn samples_cover_a_small_range_and_refuse_a_too_small_one() {
        let mut rng = SplitMix64::new(11);
        let mut sample = rng.sample_distinct(4, 4);
        sample.sort_unstable();
        assert_eq!(sample, vec![0, 1, 2, 3]);
        assert!(rng.sample_distinct(5, 4).is_empty());
    }
}
