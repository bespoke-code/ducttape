//! In-memory and scripted implementations of every port.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nalgebra::DMatrix;
use stitch_domain::{
    Clock, CommandStatus, Compositor, CoreError, CoreResult, Descriptor, Feature, FeatureExtractor,
    FeatureMatch, FeatureMatcher, FeatureSet, GrayImage, Homography, HomographyEstimate,
    HomographyEstimator, ImageLocator, ImageRepository, Keypoint, LoadedImage, OverlapAligner,
    OverlapFit, PhotoMetadata, Point, Reach, RgbaImage, StitchOptions, TerminalCommand, WarpLayer,
    WarpOptions,
};

use crate::fixtures::pixel_near;

/// Memory-backed image repository.
#[derive(Default)]
pub struct InMemoryImageRepository {
    images: Mutex<HashMap<String, LoadedImage>>,
    saved: Mutex<Vec<String>>,
    metadata: Mutex<HashMap<String, PhotoMetadata>>,
}

impl InMemoryImageRepository {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, name: impl Into<String>, image: RgbaImage) {
        let name = name.into();
        let thumbnail = image.thumbnail(320);
        self.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image,
                thumbnail,
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
    }

    pub fn contains(&self, name: &str) -> bool {
        self.images.lock().unwrap().contains_key(name)
    }

    pub fn saved(&self) -> Vec<String> {
        self.saved.lock().unwrap().clone()
    }

    pub fn stored(&self, name: &str) -> Option<RgbaImage> {
        self.images
            .lock()
            .unwrap()
            .get(name)
            .map(|loaded| loaded.image.clone())
    }
}

impl ImageRepository for InMemoryImageRepository {
    fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
        let mut loaded = self
            .images
            .lock()
            .unwrap()
            .get(locator.as_str())
            .cloned()
            .ok_or_else(|| CoreError::NotFound(locator.as_str().to_owned()))?;
        if let Some(metadata) = self.metadata.lock().unwrap().get(locator.as_str()) {
            loaded.metadata = metadata.clone();
        }
        Ok(loaded)
    }

    fn save(&self, locator: &ImageLocator, image: &RgbaImage) -> CoreResult<()> {
        let name = locator.as_str().to_owned();
        self.saved.lock().unwrap().push(name.clone());
        let thumbnail = image.thumbnail(320);
        self.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: locator.clone(),
                name,
                image: image.clone(),
                thumbnail,
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        Ok(())
    }

    fn save_with_metadata(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
    ) -> CoreResult<()> {
        let name = locator.as_str().to_owned();
        let mut stored = self.metadata.lock().unwrap();
        match metadata {
            Some(metadata) => {
                stored.insert(name, metadata.clone());
            }
            None => {
                stored.remove(&name);
            }
        }
        drop(stored);
        self.save(locator, image)
    }
}

/// A deterministic feature extractor for contract and orchestration tests.
///
/// It is *not* scale/rotation invariant; use the real SIFT adapter when the test
/// is about registration quality. It produces well-formed, normalized features
/// at a regular grid and nothing on flat images.
#[derive(Clone, Debug, Default)]
pub struct InMemoryFeatureExtractor;

impl FeatureExtractor for InMemoryFeatureExtractor {
    fn extract(&self, image: &GrayImage) -> CoreResult<FeatureSet> {
        let first = image.data().first().copied().unwrap_or_default();
        if image
            .data()
            .iter()
            .all(|value| (value - first).abs() < 1e-4)
        {
            return Ok(FeatureSet::default());
        }
        let step = (image.width().min(image.height()) / 10).max(8);
        let mut features = Vec::new();
        let mut y = step / 2;
        while y < image.height() {
            let mut x = step / 2;
            while x < image.width() {
                if let Some(feature) = describe_grid_point(image, x, y) {
                    features.push(feature);
                }
                x += step;
            }
            y += step;
        }
        Ok(FeatureSet::new(features))
    }
}

fn describe_grid_point(image: &GrayImage, x: u32, y: u32) -> Option<Feature> {
    if x < 8 || y < 4 || x + 8 > image.width() || y + 4 > image.height() {
        return None;
    }
    let mut values = [0.0f32; 128];
    let mut sum = 0.0f32;
    for row in 0..8 {
        for column in 0..16 {
            let value = image.at(x - 8 + column as u32, y - 4 + row as u32);
            let index = row * 16 + column;
            values[index] = value;
            sum += value;
        }
    }
    let mean = sum / 128.0;
    let mut energy = 0.0f32;
    for value in &mut values {
        *value -= mean;
        energy += *value * *value;
    }
    if energy < 1e-7 {
        return None;
    }
    let mut descriptor = Descriptor::from_array(values);
    descriptor.normalize();
    Some(Feature {
        keypoint: Keypoint {
            x: x as f32,
            y: y as f32,
            scale: 2.0,
            orientation: 0.0,
            response: energy.sqrt(),
        },
        descriptor,
    })
}

/// Simple sequential ratio-test matcher.
#[derive(Clone, Copy, Debug, Default)]
pub struct InMemoryMatcher;

impl FeatureMatcher for InMemoryMatcher {
    fn match_features(
        &self,
        query: &FeatureSet,
        train: &FeatureSet,
        ratio: f32,
    ) -> Vec<FeatureMatch> {
        let mut matches = Vec::new();
        if train.len() < 2 {
            return matches;
        }
        for (query_index, feature) in query.iter().enumerate() {
            let mut best = f32::INFINITY;
            let mut second = f32::INFINITY;
            let mut best_index = 0;
            for (train_index, candidate) in train.iter().enumerate() {
                let distance = squared_distance(&feature.descriptor, &candidate.descriptor);
                if distance < best {
                    second = best;
                    best = distance;
                    best_index = train_index;
                } else if distance < second {
                    second = distance;
                }
            }
            if best.is_finite() && second.is_finite() && second > 0.0 {
                let best = best.sqrt();
                let second = second.sqrt();
                if best < ratio * second {
                    matches.push(FeatureMatch::new(query_index, best_index, best));
                }
            }
        }
        matches
    }
}

/// Exact DLT estimator without RANSAC.
///
/// This is a genuine (if simple) implementation suitable for clean
/// correspondences. Outlier robustness is covered by the production adapter's
/// extra tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct InMemoryHomographyEstimator;

impl HomographyEstimator for InMemoryHomographyEstimator {
    fn estimate(
        &self,
        query: &FeatureSet,
        train: &FeatureSet,
        matches: &[FeatureMatch],
        options: &StitchOptions,
    ) -> CoreResult<HomographyEstimate> {
        if matches.len() < 4 {
            return Err(CoreError::Homography(
                "at least four correspondences are required".to_owned(),
            ));
        }
        let mut source_points = Vec::with_capacity(matches.len());
        let mut target_points = Vec::with_capacity(matches.len());
        let mut valid = Vec::with_capacity(matches.len());
        for (match_index, m) in matches.iter().enumerate() {
            let (Some(a), Some(b)) = (
                query.features.get(m.query_index),
                train.features.get(m.train_index),
            ) else {
                continue;
            };
            source_points.push(Point::new(a.keypoint.x as f64, a.keypoint.y as f64));
            target_points.push(Point::new(b.keypoint.x as f64, b.keypoint.y as f64));
            valid.push(match_index);
        }
        if source_points.len() < 4 {
            return Err(CoreError::Homography(
                "at least four valid correspondences are required".to_owned(),
            ));
        }

        let (normalized_source, source_norm) = normalize(&source_points);
        let (normalized_target, target_norm) = normalize(&target_points);
        let h_normalized = solve(&normalized_source, &normalized_target)?;
        let homography = target_norm
            .inverse()
            .ok_or_else(|| CoreError::Homography("singular normalization".to_owned()))?
            .then(&h_normalized)
            .then(&source_norm);
        if !homography.is_finite() {
            return Err(CoreError::Homography("non-finite transform".to_owned()));
        }

        let threshold = options.ransac_threshold.max(0.5);
        let threshold_squared = threshold * threshold;
        let mut inliers = Vec::new();
        let mut squared_error = 0.0;
        for index in 0..source_points.len() {
            if let Some(projected) = homography.transform(source_points[index]) {
                let error = projected.distance(target_points[index]);
                if error * error <= threshold_squared {
                    inliers.push(valid[index]);
                    squared_error += error * error;
                }
            }
        }
        if inliers.len() < options.min_inliers {
            return Err(CoreError::Homography(format!(
                "only {} inliers",
                inliers.len()
            )));
        }
        let rms_error = (squared_error / inliers.len() as f64).sqrt();
        Ok(HomographyEstimate {
            homography,
            inliers,
            rms_error,
            num_matches: matches.len(),
        })
    }
}

fn solve(source: &[Point], target: &[Point]) -> CoreResult<Homography> {
    // A four-point system is 8x9; pad it so the thin SVD exposes all nine
    // right singular vectors, including the nullspace direction.
    let mut matrix = DMatrix::<f64>::zeros((source.len() * 2).max(9), 9);
    for (index, (a, b)) in source.iter().zip(target).enumerate() {
        let row = index * 2;
        matrix[(row, 0)] = -a.x;
        matrix[(row, 1)] = -a.y;
        matrix[(row, 2)] = -1.0;
        matrix[(row, 6)] = b.x * a.x;
        matrix[(row, 7)] = b.x * a.y;
        matrix[(row, 8)] = b.x;
        matrix[(row + 1, 3)] = -a.x;
        matrix[(row + 1, 4)] = -a.y;
        matrix[(row + 1, 5)] = -1.0;
        matrix[(row + 1, 6)] = b.y * a.x;
        matrix[(row + 1, 7)] = b.y * a.y;
        matrix[(row + 1, 8)] = b.y;
    }
    let svd = matrix.svd(true, true);
    let v_t = svd
        .v_t
        .ok_or_else(|| CoreError::Homography("SVD failed".to_owned()))?;
    if v_t.ncols() < 9 {
        return Err(CoreError::Homography(
            "SVD produced too few columns".to_owned(),
        ));
    }
    let row = v_t.row(v_t.nrows() - 1);
    let mut values = [0.0f64; 9];
    for (index, value) in row.iter().enumerate() {
        values[index] = *value;
    }
    let homography = Homography { m: values };
    if homography.is_finite() {
        Ok(homography)
    } else {
        Err(CoreError::Homography("non-finite transform".to_owned()))
    }
}

fn normalize(points: &[Point]) -> (Vec<Point>, Homography) {
    let count = points.len().max(1) as f64;
    let cx = points.iter().map(|p| p.x).sum::<f64>() / count;
    let cy = points.iter().map(|p| p.y).sum::<f64>() / count;
    let mean = points
        .iter()
        .map(|p| ((p.x - cx).powi(2) + (p.y - cy).powi(2)).sqrt())
        .sum::<f64>()
        / count;
    let scale = if mean > 1e-9 {
        2.0f64.sqrt() / mean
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

/// Aligner that tries every whole-pixel shift near the rough placement and
/// compares the frames on a coarse grid of pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct InMemoryOverlapAligner;

const ALIGNER_REACH: i32 = 12;
const ALIGNER_STEP: usize = 5;

impl OverlapAligner for InMemoryOverlapAligner {
    fn align(
        &self,
        query: &GrayImage,
        target: &GrayImage,
        rough: &Homography,
        _reach: Reach,
    ) -> Option<OverlapFit> {
        let shifts = (-ALIGNER_REACH..=ALIGNER_REACH)
            .flat_map(|y| (-ALIGNER_REACH..=ALIGNER_REACH).map(move |x| (x, y)));
        let (homography, correlation) = shifts
            .map(|(x, y)| Homography::translation(x as f64, y as f64).then(rough))
            .map(|placement| {
                let pairs = shared_pixels(query, target, &placement);
                (placement, correlation(&pairs))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        let points = grid(query)
            .filter_map(|point| {
                let mapped = homography.transform(point)?;
                pixel_near(target, mapped).map(|_| (point, mapped))
            })
            .collect();
        (correlation > 0.6).then_some(OverlapFit { homography, points })
    }
}

fn grid(image: &GrayImage) -> impl Iterator<Item = Point> {
    let (width, height) = (image.width(), image.height());
    (0..height).step_by(ALIGNER_STEP).flat_map(move |y| {
        (0..width)
            .step_by(ALIGNER_STEP)
            .map(move |x| Point::new(x as f64, y as f64))
    })
}

fn shared_pixels(query: &GrayImage, target: &GrayImage, placement: &Homography) -> Vec<(f64, f64)> {
    grid(query)
        .filter_map(|point| {
            let mapped = placement.transform(point)?;
            let value = pixel_near(target, mapped)?;
            Some((
                f64::from(query.at(point.x as u32, point.y as u32)),
                f64::from(value),
            ))
        })
        .collect()
}

fn correlation(pairs: &[(f64, f64)]) -> f64 {
    let count = pairs.len() as f64;
    let mean_a = pairs.iter().map(|pair| pair.0).sum::<f64>() / count;
    let mean_b = pairs.iter().map(|pair| pair.1).sum::<f64>() / count;
    let (mut both, mut a, mut b) = (0.0, 0.0, 0.0);
    for pair in pairs {
        let (x, y) = (pair.0 - mean_a, pair.1 - mean_b);
        both += x * y;
        a += x * x;
        b += y * y;
    }
    if pairs.len() < 20 || a < 1e-9 || b < 1e-9 {
        return 0.0;
    }
    both / (a * b).sqrt()
}

/// Sequential compositor with the same semantics as the production adapter but
/// without rayon, feathering or focus weighting.
#[derive(Clone, Copy, Debug, Default)]
pub struct InMemoryCompositor;

impl Compositor for InMemoryCompositor {
    fn composite(&self, layers: &[WarpLayer], options: &WarpOptions) -> CoreResult<RgbaImage> {
        if layers.is_empty() {
            return Err(CoreError::EmptyRoll);
        }
        let width = options.canvas_width.max(1);
        let height = options.canvas_height.max(1);
        let mut accum = vec![0.0f32; width as usize * height as usize * 3];
        let mut weights = vec![0.0f32; width as usize * height as usize];

        for layer in layers {
            let inverse = layer
                .homography
                .inverse()
                .ok_or_else(|| CoreError::Compositing(format!("'{}' is singular", layer.name)))?;
            for y in 0..height {
                for x in 0..width {
                    let Some(source) =
                        inverse
                            .transform(Point::new(x as f64, y as f64))
                            .and_then(|straight| {
                                layer
                                    .lens
                                    .bend(straight, layer.image.width(), layer.image.height())
                            })
                    else {
                        continue;
                    };
                    let Some(color) = layer.image.sample_bilinear(source.x, source.y) else {
                        continue;
                    };
                    let alpha = color[3] as f32 / 255.0;
                    if alpha <= 0.0 {
                        continue;
                    }
                    let index = y as usize * width as usize + x as usize;
                    let toned = layer.color.map([color[0], color[1], color[2]]);
                    accum[index * 3] += toned[0] as f32 * alpha;
                    accum[index * 3 + 1] += toned[1] as f32 * alpha;
                    accum[index * 3 + 2] += toned[2] as f32 * alpha;
                    weights[index] += alpha;
                }
            }
        }

        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for index in 0..width as usize * height as usize {
            let weight = weights[index];
            if weight <= 1e-8 {
                continue;
            }
            pixels[index * 4] = (accum[index * 3] / weight).round().clamp(0.0, 255.0) as u8;
            pixels[index * 4 + 1] = (accum[index * 3 + 1] / weight).round().clamp(0.0, 255.0) as u8;
            pixels[index * 4 + 2] = (accum[index * 3 + 2] / weight).round().clamp(0.0, 255.0) as u8;
            pixels[index * 4 + 3] = 255;
        }
        RgbaImage::new(width, height, pixels)
    }
}

/// Deterministic clock with manual advancing.
#[derive(Clone, Debug, Default)]
pub struct FakeClock {
    now: Arc<Mutex<u64>>,
}

impl FakeClock {
    pub fn new(start: u64) -> Self {
        Self {
            now: Arc::new(Mutex::new(start)),
        }
    }

    pub fn advance(&self, milliseconds: u64) {
        *self.now.lock().unwrap() += milliseconds;
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        *self.now.lock().unwrap()
    }
}

/// A command that is only a status.
pub struct InMemoryTerminalCommand {
    status: Mutex<CommandStatus>,
    program_stays: bool,
    cancel: bool,
}

impl InMemoryTerminalCommand {
    pub fn new(status: CommandStatus) -> Self {
        Self {
            status: Mutex::new(status),
            program_stays: true,
            cancel: false,
        }
    }

    #[must_use]
    pub fn with_moving_program(self) -> Self {
        Self {
            program_stays: false,
            ..self
        }
    }

    /// The user cancels each change.
    #[must_use]
    pub fn with_cancel(self) -> Self {
        Self {
            cancel: true,
            ..self
        }
    }

    fn change(&self, from: &CommandStatus, to: CommandStatus) -> CoreResult<()> {
        let mut status = self.status.lock().unwrap();
        if *status != *from {
            return Err(CoreError::InvalidValue(format!("{status:?}")));
        }
        if !self.cancel {
            *status = to;
        }
        Ok(())
    }
}

impl TerminalCommand for InMemoryTerminalCommand {
    fn status(&self) -> CoreResult<CommandStatus> {
        Ok(self.status.lock().unwrap().clone())
    }

    fn program_stays(&self) -> bool {
        self.program_stays
    }

    fn link(&self) -> CoreResult<()> {
        self.change(&CommandStatus::Missing, CommandStatus::Linked)
    }

    fn unlink(&self) -> CoreResult<()> {
        self.change(&CommandStatus::Linked, CommandStatus::Missing)
    }
}

fn squared_distance(a: &Descriptor, b: &Descriptor) -> f32 {
    let pairs = a.values.iter().zip(&b.values);
    pairs.map(|(a, b)| (a - b) * (a - b)).sum()
}
