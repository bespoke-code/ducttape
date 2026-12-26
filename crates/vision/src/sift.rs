//! A dependency-free implementation of David Lowe's SIFT detector/descriptor.
//!
//! The implementation follows the classic four stages:
//!
//! 1. Gaussian scale space + difference-of-Gaussians,
//! 2. scale-space extrema with quadratic refinement and edge rejection,
//! 3. gradient-orientation assignment (possibly multiple per keypoint),
//! 4. a 128-bin rotation-normalized descriptor.
//!
//! It is intentionally an adapter: the application only sees the
//! [`FeatureExtractor`] port.

use std::f32::consts::PI;

use rayon::prelude::*;
use stitch_domain::{
    CoreError, CoreResult, Descriptor, Feature, FeatureExtractor, FeatureSet, GrayImage, Keypoint,
};

const TAU: f32 = 2.0 * PI;

/// SIFT parameters. Defaults are tuned for document/photo scans.
#[derive(Clone, Debug)]
pub struct SiftConfig {
    /// Scales per octave (Lowe uses 3).
    pub scales_per_octave: usize,
    /// Base blur sigma.
    pub sigma: f32,
    /// Blur already present in the input image.
    pub assumed_blur: f32,
    /// DoG contrast threshold on images normalized to 0..=1.
    pub contrast_threshold: f32,
    /// Edge response threshold (`r` in Lowe's paper, typically 10).
    pub edge_threshold: f32,
    /// Maximum number of retained keypoints.
    pub max_features: usize,
    /// Maximum number of octaves.
    pub max_octaves: usize,
}

impl Default for SiftConfig {
    fn default() -> Self {
        Self {
            scales_per_octave: 3,
            sigma: 1.6,
            assumed_blur: 0.5,
            contrast_threshold: 0.01,
            edge_threshold: 10.0,
            max_features: 6000,
            max_octaves: 6,
        }
    }
}

impl SiftConfig {
    fn sanitized(mut self) -> Self {
        self.scales_per_octave = self.scales_per_octave.clamp(1, 6);
        self.sigma = self.sigma.clamp(0.8, 4.0);
        self.assumed_blur = self.assumed_blur.clamp(0.0, self.sigma - 0.1);
        self.contrast_threshold = self.contrast_threshold.clamp(1e-5, 0.5);
        self.edge_threshold = self.edge_threshold.clamp(2.0, 50.0);
        self.max_features = self.max_features.clamp(32, 50_000);
        self.max_octaves = self.max_octaves.clamp(1, 12);
        self
    }
}

/// Production SIFT extractor.
#[derive(Clone, Debug, Default)]
pub struct SiftExtractor {
    config: SiftConfig,
}

impl SiftExtractor {
    pub fn new(config: SiftConfig) -> Self {
        Self {
            config: config.sanitized(),
        }
    }
}

impl FeatureExtractor for SiftExtractor {
    fn extract(&self, image: &GrayImage) -> CoreResult<FeatureSet> {
        if image.width() < 16 || image.height() < 16 {
            return Err(CoreError::FeatureExtraction(
                "SIFT needs an image of at least 16x16".to_owned(),
            ));
        }
        Ok(detect_and_describe(image, &self.config))
    }
}

#[derive(Clone)]
pub(crate) struct Plane {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) data: Vec<f32>,
}

impl Plane {
    fn from_gray(image: &GrayImage) -> Self {
        Self {
            width: image.width() as usize,
            height: image.height() as usize,
            data: image.data().to_vec(),
        }
    }

    fn at(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }

    fn at_clamped(&self, x: i32, y: i32) -> f32 {
        let x = x.clamp(0, self.width as i32 - 1) as usize;
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        self.at(x, y)
    }

    pub(crate) fn gaussian_blur(&self, sigma: f32) -> Self {
        if sigma <= 0.05 || self.width < 3 || self.height < 3 {
            return self.clone();
        }
        let radius = (3.0 * sigma).ceil() as i32;
        if radius < 1 {
            return self.clone();
        }
        let mut kernel = Vec::with_capacity((radius * 2 + 1) as usize);
        let mut sum = 0.0f32;
        for i in -radius..=radius {
            let value = (-(i * i) as f32 / (2.0 * sigma * sigma)).exp();
            kernel.push(value);
            sum += value;
        }
        for value in &mut kernel {
            *value /= sum;
        }

        // Horizontal pass, one row at a time.
        let mut horizontal = vec![0.0f32; self.data.len()];
        horizontal
            .par_chunks_mut(self.width)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, slot) in row.iter_mut().enumerate() {
                    let mut acc = 0.0;
                    for (k, weight) in kernel.iter().enumerate() {
                        let sx = x as i32 + k as i32 - radius;
                        acc += self.at_clamped(sx, y as i32) * weight;
                    }
                    *slot = acc;
                }
            });

        // Vertical pass.
        let mut output = vec![0.0f32; self.data.len()];
        output
            .par_chunks_mut(self.width)
            .enumerate()
            .for_each(|(y, row)| {
                for x in 0..self.width {
                    let mut acc = 0.0;
                    for (k, weight) in kernel.iter().enumerate() {
                        let sy = y as i32 + k as i32 - radius;
                        let sy = sy.clamp(0, self.height as i32 - 1) as usize;
                        acc += horizontal[sy * self.width + x] * weight;
                    }
                    row[x] = acc;
                }
            });

        Self {
            width: self.width,
            height: self.height,
            data: output,
        }
    }

    /// Averages 2x2 blocks and halves the resolution.
    fn downsample(&self) -> Self {
        let width = self.width / 2;
        let height = self.height / 2;
        let mut data = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let x0 = x * 2;
                let y0 = y * 2;
                data.push(
                    (self.at(x0, y0)
                        + self.at(x0 + 1, y0)
                        + self.at(x0, y0 + 1)
                        + self.at(x0 + 1, y0 + 1))
                        * 0.25,
                );
            }
        }
        Self {
            width,
            height,
            data,
        }
    }

    fn difference(&self, other: &Self) -> Self {
        let data = self
            .data
            .iter()
            .zip(other.data.iter())
            .map(|(a, b)| a - b)
            .collect();
        Self {
            width: self.width,
            height: self.height,
            data,
        }
    }
}

struct Octave {
    gaussian: Vec<Plane>,
    /// Difference-of-Gaussians between consecutive Gaussian planes.
    dog: Vec<Plane>,
    octave: usize,
}

fn build_scale_space(image: &GrayImage, config: &SiftConfig) -> Vec<Octave> {
    let s = config.scales_per_octave;
    let base_sigma = (config.sigma * config.sigma - config.assumed_blur * config.assumed_blur)
        .max(0.01)
        .sqrt();
    let mut base = Plane::from_gray(image).gaussian_blur(base_sigma);
    let mut octaves = Vec::new();

    for octave_index in 0..config.max_octaves {
        if base.width < 16 || base.height < 16 {
            break;
        }
        let mut gaussian = Vec::with_capacity(s + 3);
        gaussian.push(base.clone());
        for level in 1..(s + 3) {
            let previous_sigma = config.sigma * 2.0f32.powf((level - 1) as f32 / s as f32);
            let current_sigma = config.sigma * 2.0f32.powf(level as f32 / s as f32);
            let incremental = (current_sigma * current_sigma - previous_sigma * previous_sigma)
                .max(0.0)
                .sqrt();
            let next = gaussian[level - 1].gaussian_blur(incremental);
            gaussian.push(next);
        }
        let dog: Vec<Plane> = gaussian
            .windows(2)
            .map(|pair| pair[0].difference(&pair[1]))
            .collect();
        let next_base = gaussian[s].downsample();
        octaves.push(Octave {
            gaussian,
            dog,
            octave: octave_index,
        });
        if next_base.width < 16 || next_base.height < 16 {
            break;
        }
        base = next_base;
    }
    octaves
}

fn detect_and_describe(image: &GrayImage, config: &SiftConfig) -> FeatureSet {
    let octaves = build_scale_space(image, config);
    let mut features = Vec::new();

    for octave in &octaves {
        for layer in 1..=config.scales_per_octave {
            let height = octave.dog[layer].height;
            // Rows are independent, so they run in parallel. Collecting in
            // row order keeps the feature list identical to a serial scan.
            let rows: Vec<Vec<Feature>> = (1..height.saturating_sub(1))
                .into_par_iter()
                .map(|y| detect_row(octave, layer, y, config))
                .collect();
            features.extend(rows.into_iter().flatten());
        }
    }

    features.sort_by(|a, b| b.keypoint.response.total_cmp(&a.keypoint.response));
    features.truncate(config.max_features);
    FeatureSet::new(features)
}

/// Finds, refines and describes the scale-space extrema of one DoG row.
fn detect_row(octave: &Octave, layer: usize, y: usize, config: &SiftConfig) -> Vec<Feature> {
    let s = config.scales_per_octave;
    let scale_factor = (1usize << octave.octave) as f32;
    let below = &octave.dog[layer - 1];
    let current = &octave.dog[layer];
    let above = &octave.dog[layer + 1];
    let mut features = Vec::new();

    for x in 1..current.width.saturating_sub(1) {
        let center = current.at(x, y);
        if center.abs() < config.contrast_threshold {
            continue;
        }
        if !is_extremum(below, current, above, x, y, center) {
            continue;
        }
        if is_edge_response(current, x, y, config.edge_threshold) {
            continue;
        }

        let Some((rx, ry, rlayer)) =
            refine_extremum(octave, layer, x, y, config.contrast_threshold)
        else {
            continue;
        };

        let local_sigma = config.sigma * 2.0f32.powf(rlayer / s as f32);
        let gaussian_index =
            (rlayer.round() as usize).clamp(1, octave.gaussian.len().saturating_sub(1));
        let plane = &octave.gaussian[gaussian_index];
        let xi = rx.round() as i32;
        let yi = ry.round() as i32;
        if xi <= 0 || yi <= 0 || xi >= plane.width as i32 - 1 || yi >= plane.height as i32 - 1 {
            continue;
        }

        for orientation in orientation_histogram(plane, xi, yi, local_sigma) {
            let Some(descriptor) = describe(plane, xi, yi, local_sigma, orientation) else {
                continue;
            };
            // Each 2x2 average moves pixel centres by half a pixel, so map
            // through centres, not corners.
            features.push(Feature {
                keypoint: Keypoint {
                    x: (rx + 0.5) * scale_factor - 0.5,
                    y: (ry + 0.5) * scale_factor - 0.5,
                    scale: local_sigma * scale_factor,
                    orientation,
                    response: center.abs(),
                },
                descriptor,
            });
        }
    }
    features
}

#[inline]
fn is_extremum(
    below: &Plane,
    current: &Plane,
    above: &Plane,
    x: usize,
    y: usize,
    center: f32,
) -> bool {
    let mut positive = center > 0.0;
    let mut negative = center < 0.0;
    for (di, plane) in [below, current, above].iter().enumerate() {
        for dy in -1..=1i32 {
            for dx in -1..=1i32 {
                if di == 1 && dx == 0 && dy == 0 {
                    continue;
                }
                let value = plane.at_clamped(x as i32 + dx, y as i32 + dy);
                if positive && value >= center {
                    positive = false;
                }
                if negative && value <= center {
                    negative = false;
                }
                if !positive && !negative {
                    return false;
                }
            }
        }
    }
    positive || negative
}

fn is_edge_response(plane: &Plane, x: usize, y: usize, edge_threshold: f32) -> bool {
    let dxx = plane.at(x + 1, y) - 2.0 * plane.at(x, y) + plane.at(x - 1, y);
    let dyy = plane.at(x, y + 1) - 2.0 * plane.at(x, y) + plane.at(x, y - 1);
    let dxy = (plane.at(x + 1, y + 1) - plane.at(x + 1, y - 1) - plane.at(x - 1, y + 1)
        + plane.at(x - 1, y - 1))
        * 0.25;
    let trace = dxx + dyy;
    let determinant = dxx * dyy - dxy * dxy;
    if determinant <= 0.0 || !determinant.is_finite() {
        return true;
    }
    trace * trace / determinant >= (edge_threshold + 1.0) * (edge_threshold + 1.0) / edge_threshold
}

/// Fits a quadratic in (x, y, layer) and iterates until the offset is below
/// half a pixel. Returns refined (x, y, layer) in octave coordinates.
fn refine_extremum(
    octave: &Octave,
    layer: usize,
    x: usize,
    y: usize,
    contrast_threshold: f32,
) -> Option<(f32, f32, f32)> {
    let max_layer = octave.dog.len() - 2;
    let mut xi = x as i32;
    let mut yi = y as i32;
    let mut li = layer as i32;

    for _ in 0..6 {
        if li < 1 || li as usize > max_layer {
            return None;
        }
        let plane = &octave.dog[li as usize];
        if xi < 1 || yi < 1 || xi >= plane.width as i32 - 1 || yi >= plane.height as i32 - 1 {
            return None;
        }
        let below = &octave.dog[(li - 1) as usize];
        let above = &octave.dog[(li + 1) as usize];

        let center = plane.at(xi as usize, yi as usize);
        let gx = (plane.at((xi + 1) as usize, yi as usize)
            - plane.at((xi - 1) as usize, yi as usize))
            * 0.5;
        let gy = (plane.at(xi as usize, (yi + 1) as usize)
            - plane.at(xi as usize, (yi - 1) as usize))
            * 0.5;
        let gs = (above.at(xi as usize, yi as usize) - below.at(xi as usize, yi as usize)) * 0.5;

        let dxx = plane.at((xi + 1) as usize, yi as usize) - 2.0 * center
            + plane.at((xi - 1) as usize, yi as usize);
        let dyy = plane.at(xi as usize, (yi + 1) as usize) - 2.0 * center
            + plane.at(xi as usize, (yi - 1) as usize);
        let dss =
            above.at(xi as usize, yi as usize) - 2.0 * center + below.at(xi as usize, yi as usize);
        let dxy = (plane.at((xi + 1) as usize, (yi + 1) as usize)
            - plane.at((xi + 1) as usize, (yi - 1) as usize)
            - plane.at((xi - 1) as usize, (yi + 1) as usize)
            + plane.at((xi - 1) as usize, (yi - 1) as usize))
            * 0.25;
        let dxs = (above.at((xi + 1) as usize, yi as usize)
            - above.at((xi - 1) as usize, yi as usize)
            - below.at((xi + 1) as usize, yi as usize)
            + below.at((xi - 1) as usize, yi as usize))
            * 0.25;
        let dys = (above.at(xi as usize, (yi + 1) as usize)
            - above.at(xi as usize, (yi - 1) as usize)
            - below.at(xi as usize, (yi + 1) as usize)
            + below.at(xi as usize, (yi - 1) as usize))
            * 0.25;

        let det = dxx * (dyy * dss - dys * dys) - dxy * (dxy * dss - dys * dxs)
            + dxs * (dxy * dys - dyy * dxs);
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        let ox = -(inv
            * (gx * (dyy * dss - dys * dys) - dxy * (gy * dss - dys * gs)
                + dxs * (gy * dys - dyy * gs)));
        let oy = -(inv
            * (dxx * (gy * dss - dys * gs) - gx * (dxy * dss - dys * dxs)
                + dxs * (dxy * gs - gy * dxs)));
        let os = -(inv
            * (dxx * (dyy * gs - gy * dys) - dxy * (dxy * gs - gy * dxs)
                + gx * (dxy * dys - dyy * dxs)));

        if ox.abs() <= 0.5 && oy.abs() <= 0.5 && os.abs() <= 0.5 {
            let contrast = center + 0.5 * (gx * ox + gy * oy + gs * os);
            if contrast.abs() < contrast_threshold {
                return None;
            }
            return Some((xi as f32 + ox, yi as f32 + oy, li as f32 + os));
        }

        xi += ox.round() as i32;
        yi += oy.round() as i32;
        li += os.round() as i32;
    }
    None
}

fn orientation_histogram(plane: &Plane, x: i32, y: i32, sigma: f32) -> Vec<f32> {
    let mut histogram = orientation_votes(plane, x, y, sigma);
    smooth_orientations(&mut histogram);
    orientation_peaks(&histogram)
}

/// Gradient magnitudes around (x, y) in 36 bins of 10 degrees, weighted by a
/// Gaussian with 1.5 times the keypoint sigma.
fn orientation_votes(plane: &Plane, x: i32, y: i32, sigma: f32) -> [f32; 36] {
    let radius = (3.0 * 1.5 * sigma).round().max(1.0) as i32;
    let mut histogram = [0.0f32; 36];
    let gaussian_weight = 2.0 * (1.5 * sigma) * (1.5 * sigma);

    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let px = x + dx;
            let py = y + dy;
            if px <= 0 || py <= 0 || px >= plane.width as i32 - 1 || py >= plane.height as i32 - 1 {
                continue;
            }
            let gx =
                plane.at((px + 1) as usize, py as usize) - plane.at((px - 1) as usize, py as usize);
            let gy =
                plane.at(px as usize, (py + 1) as usize) - plane.at(px as usize, (py - 1) as usize);
            let magnitude = (gx * gx + gy * gy).sqrt();
            if magnitude <= 0.0 {
                continue;
            }
            let weight = (-((dx * dx + dy * dy) as f32) / gaussian_weight).exp();
            add_orientation_vote(&mut histogram, gy.atan2(gx), magnitude * weight);
        }
    }
    histogram
}

/// Splits a vote for `angle` in -PI..=PI linearly between the two nearest
/// bins; bin `i` is centred on `i * 10` degrees from -PI.
fn add_orientation_vote(histogram: &mut [f32; 36], angle: f32, vote: f32) {
    let position = (angle + PI) / TAU * 36.0;
    let bin = position.floor() as i32;
    let fraction = position - bin as f32;
    let b0 = bin.rem_euclid(36) as usize;
    let b1 = (b0 + 1) % 36;
    histogram[b0] += vote * (1.0 - fraction);
    histogram[b1] += vote * fraction;
}

/// Two passes of a centred binomial kernel. An off-centre kernel would shift
/// every peak and bias the reported orientation.
fn smooth_orientations(histogram: &mut [f32; 36]) {
    for _ in 0..2 {
        let previous = *histogram;
        for i in 0..36 {
            histogram[i] = (previous[(i + 34) % 36]
                + 4.0 * previous[(i + 35) % 36]
                + 6.0 * previous[i]
                + 4.0 * previous[(i + 1) % 36]
                + previous[(i + 2) % 36])
                / 16.0;
        }
    }
}

/// Angles in -PI..PI of every local peak within 80% of the highest bin, each
/// refined with a parabola through the peak and its neighbours.
fn orientation_peaks(histogram: &[f32; 36]) -> Vec<f32> {
    let max = histogram.iter().copied().fold(0.0f32, f32::max);
    if max <= 0.0 {
        return Vec::new();
    }
    let mut orientations = Vec::new();
    for i in 0..36 {
        let value = histogram[i];
        let previous = histogram[(i + 35) % 36];
        let next = histogram[(i + 1) % 36];
        if value > previous && value >= next && value >= 0.8 * max {
            let denominator = previous - 2.0 * value + next;
            let offset = if denominator.abs() > 1e-9 {
                (0.5 * (previous - next) / denominator).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            // Linear voting centres bin `i` on position `i`, not `i + 0.5`.
            let angle = (i as f32 + offset) * TAU / 36.0 - PI;
            orientations.push((angle + PI).rem_euclid(TAU) - PI);
        }
    }
    orientations
}

fn describe(plane: &Plane, x: i32, y: i32, sigma: f32, orientation: f32) -> Option<Descriptor> {
    let histogram = descriptor_histogram(plane, x, y, sigma, orientation)?;
    let mut descriptor = Descriptor::from_array(histogram);
    if descriptor.normalize() <= f32::EPSILON {
        return None;
    }
    for value in &mut descriptor.values {
        *value = value.min(0.2);
    }
    descriptor.normalize();
    Some(descriptor)
}

/// Accumulates the 4x4x8 gradient histogram before normalization.
///
/// Lowe weights every sample with a Gaussian whose sigma is half the
/// descriptor width. Gradients far from the keypoint are the most affected by
/// small registration errors, so the window keeps them from dominating.
fn descriptor_histogram(
    plane: &Plane,
    x: i32,
    y: i32,
    sigma: f32,
    orientation: f32,
) -> Option<[f32; 128]> {
    let bins = 4usize;
    let orientation_bins = 8usize;
    let hist_width = 3.0 * sigma;
    let radius = (hist_width * 2.0f32.sqrt() * (bins as f32 + 1.0) * 0.5).round() as i32;
    if radius < 1 {
        return None;
    }
    let cos = orientation.cos();
    let sin = orientation.sin();
    let window_sigma = bins as f32 * 0.5;
    let window_scale = -1.0 / (2.0 * window_sigma * window_sigma);
    let mut histogram = [0.0f32; 128];

    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let px = x + dx;
            let py = y + dy;
            if px <= 0 || py <= 0 || px >= plane.width as i32 - 1 || py >= plane.height as i32 - 1 {
                continue;
            }
            let rotated_col = (dx as f32 * cos + dy as f32 * sin) / hist_width;
            let rotated_row = (-dx as f32 * sin + dy as f32 * cos) / hist_width;
            let col_bin = rotated_col + bins as f32 * 0.5 - 0.5;
            let row_bin = rotated_row + bins as f32 * 0.5 - 0.5;
            if row_bin <= -1.0
                || row_bin >= bins as f32
                || col_bin <= -1.0
                || col_bin >= bins as f32
            {
                continue;
            }

            let gx =
                plane.at((px + 1) as usize, py as usize) - plane.at((px - 1) as usize, py as usize);
            let gy =
                plane.at(px as usize, (py + 1) as usize) - plane.at(px as usize, (py - 1) as usize);
            let window =
                ((rotated_col * rotated_col + rotated_row * rotated_row) * window_scale).exp();
            let magnitude = (gx * gx + gy * gy).sqrt() * window;
            if magnitude <= 0.0 {
                continue;
            }
            let angle = gy.atan2(gx);
            let relative = (angle - orientation).rem_euclid(TAU);
            let orientation_bin = relative / TAU * orientation_bins as f32;
            if !orientation_bin.is_finite() {
                continue;
            }

            let row0 = row_bin.floor() as i32;
            let col0 = col_bin.floor() as i32;
            let ori0 = orientation_bin.floor() as i32;
            let fr = row_bin - row0 as f32;
            let fc = col_bin - col0 as f32;
            let fo = orientation_bin - ori0 as f32;

            for dr in 0..2 {
                let row = row0 + dr;
                if row < 0 || row >= bins as i32 {
                    continue;
                }
                let wr = if dr == 0 { 1.0 - fr } else { fr };
                for dc in 0..2 {
                    let col = col0 + dc;
                    if col < 0 || col >= bins as i32 {
                        continue;
                    }
                    let wc = if dc == 0 { 1.0 - fc } else { fc };
                    for dor in 0..2 {
                        let ori = (ori0 + dor).rem_euclid(orientation_bins as i32) as usize;
                        let wo = if dor == 0 { 1.0 - fo } else { fo };
                        let index = (row as usize * bins + col as usize) * orientation_bins + ori;
                        histogram[index] += magnitude * wr * wc * wo;
                    }
                }
            }
        }
    }

    Some(histogram)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::homography::RansacHomographyEstimator;
    use crate::matcher::RatioMatcher;
    use stitch_domain::{
        FeatureMatcher, GrayImage, Homography, HomographyEstimator, RgbaImage, StitchOptions,
    };

    fn texture(width: u32, height: u32, seed: u64) -> RgbaImage {
        let mut state = seed;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f32 / (1u64 << 53) as f32
        };
        // Low-frequency blobs plus fine structure gives SIFT stable features at
        // several scales.
        let mut blobs = Vec::new();
        for _ in 0..70 {
            blobs.push((
                random() * width as f32,
                random() * height as f32,
                6.0 + random() * 40.0,
                random(),
            ));
        }
        RgbaImage::from_fn(width, height, |x, y| {
            let mut value = 0.5;
            for (bx, by, radius, brightness) in &blobs {
                let dx = x as f32 - bx;
                let dy = y as f32 - by;
                let d = (dx * dx + dy * dy).sqrt();
                if d < *radius {
                    value += (brightness - 0.5) * (1.0 - d / radius) * 0.9;
                }
            }
            value += 0.08 * ((x as f32 * 0.37).sin() * (y as f32 * 0.29).cos());
            let v = (value.clamp(0.0, 1.0) * 255.0) as u8;
            [v, v, v, 255]
        })
    }

    fn warp(input: &RgbaImage, homography: &Homography, width: u32, height: u32) -> RgbaImage {
        let inverse = homography.inverse().unwrap();
        RgbaImage::from_fn(width, height, |x, y| {
            inverse
                .transform(stitch_domain::Point::new(x as f64, y as f64))
                .and_then(|p| input.sample_bilinear(p.x, p.y))
                .unwrap_or([20, 20, 20, 255])
        })
    }

    #[test]
    fn detects_and_normalizes_features() {
        let image = texture(320, 240, 7);
        let gray = image.to_gray();
        let features = SiftExtractor::default().extract(&gray).unwrap();
        assert!(features.len() > 80, "only {} features", features.len());
        for feature in features.iter() {
            assert!(feature.keypoint.x >= 0.0 && feature.keypoint.x < 320.0);
            assert!(feature.keypoint.y >= 0.0 && feature.keypoint.y < 240.0);
            assert!(feature.keypoint.scale > 0.0);
            let mut descriptor = feature.descriptor;
            let length = descriptor.normalize();
            assert!((length - 1.0).abs() <= 1e-3, "{length}");
        }
    }

    #[test]
    fn parallel_extraction_matches_a_single_thread() {
        let gray = texture(320, 240, 19).to_gray();
        let extractor = SiftExtractor::default();
        let serial = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| extractor.extract(&gray).unwrap());
        let parallel = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap()
            .install(|| extractor.extract(&gray).unwrap());
        assert!(serial.len() > 50, "only {} features", serial.len());
        assert_eq!(serial, parallel);
    }

    #[test]
    fn recovers_rotation_and_scale_transform() {
        let source = texture(360, 280, 3);
        let transform = Homography::translation(40.0, 30.0).then(&Homography::from_rows([
            [1.15, -0.22, 0.0],
            [0.22, 1.15, 0.0],
            [0.0, 0.0, 1.0],
        ]));
        let target = warp(&source, &transform, 360, 280);

        let extractor = SiftExtractor::default();
        let a = extractor.extract(&source.to_gray()).unwrap();
        let b = extractor.extract(&target.to_gray()).unwrap();
        let matches = RatioMatcher.match_features(&a, &b, 0.8);
        assert!(matches.len() > 20, "matches: {}", matches.len());

        // Matches map source->target; the estimator returns source->target.
        let estimate = RansacHomographyEstimator::default()
            .estimate(&a, &b, &matches, &StitchOptions::default())
            .unwrap();
        assert!(estimate.inliers.len() > 15);
        let expected = [
            stitch_domain::Point::new(30.0, 40.0),
            stitch_domain::Point::new(300.0, 60.0),
            stitch_domain::Point::new(250.0, 250.0),
        ];
        for point in expected {
            let actual = estimate.homography.transform(point).unwrap();
            let wanted = transform.transform(point).unwrap();
            assert!(
                actual.distance(wanted) < 4.0,
                "expected {wanted:?}, got {actual:?} (inliers {})",
                estimate.inliers.len()
            );
        }
    }

    #[test]
    fn orientation_follows_the_dominant_gradient() {
        for degrees in [-150.0f32, -60.0, 0.0, 35.0, 120.0, 175.0] {
            let angle = degrees.to_radians();
            let (sin, cos) = angle.sin_cos();
            let plane = Plane {
                width: 64,
                height: 64,
                data: (0..64 * 64)
                    .map(|index| {
                        let x = (index % 64) as f32 - 32.0;
                        let y = (index / 64) as f32 - 32.0;
                        0.5 + 0.004 * (x * cos + y * sin)
                    })
                    .collect(),
            };
            let orientations = orientation_histogram(&plane, 32, 32, 2.0);
            assert_eq!(orientations.len(), 1, "{degrees}°: {orientations:?}");
            let error = (orientations[0] - angle + PI).rem_euclid(TAU) - PI;
            assert!(
                error.abs() < 3f32.to_radians(),
                "{degrees}° reported as {}°",
                orientations[0].to_degrees()
            );
        }
    }

    #[test]
    fn keypoints_from_coarse_octaves_keep_their_position() {
        // A bright disc is detected in a downsampled octave. Its keypoint must
        // land on the disc centre in input coordinates, not half a coarse
        // pixel away.
        let (cx, cy) = (100.0f32, 90.0f32);
        let image = GrayImage::from_fn(200, 180, |x, y| {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            0.2 + 0.6 * (-(dx * dx + dy * dy) / (2.0 * 9.0 * 9.0)).exp()
        });
        let features = SiftExtractor::default().extract(&image).unwrap();
        let coarse: Vec<_> = features
            .iter()
            .filter(|feature| feature.keypoint.scale > 6.0)
            .collect();
        assert!(!coarse.is_empty(), "no coarse keypoint on the disc");
        for feature in coarse {
            let error =
                ((feature.keypoint.x - cx).powi(2) + (feature.keypoint.y - cy).powi(2)).sqrt();
            assert!(
                error < 0.75,
                "keypoint at ({}, {}) is {error:.2} px off",
                feature.keypoint.x,
                feature.keypoint.y
            );
        }
    }

    #[test]
    fn descriptor_window_favours_gradients_near_the_keypoint() {
        // A uniform gradient gives every sample the same magnitude, so the
        // cell totals show the weight of the window alone.
        let plane = Plane {
            width: 96,
            height: 96,
            data: (0..96 * 96)
                .map(|index| 0.2 + 0.005 * (index % 96) as f32)
                .collect(),
        };
        let histogram = descriptor_histogram(&plane, 48, 48, 4.0, 0.0).unwrap();
        let cell = |row: usize, column: usize| -> f32 {
            histogram[(row * 4 + column) * 8..(row * 4 + column + 1) * 8]
                .iter()
                .sum()
        };
        let centre = (cell(1, 1) + cell(1, 2) + cell(2, 1) + cell(2, 2)) / 4.0;
        let corner = (cell(0, 0) + cell(0, 3) + cell(3, 0) + cell(3, 3)) / 4.0;
        let ratio = corner / centre;
        // Without a window the ratio is 1. Cell centres sit 0.5 and 1.5 bins
        // from the keypoint on each axis, so a window with a sigma of two
        // bins gives about exp(-0.5).
        assert!(
            (0.55..0.68).contains(&ratio),
            "corner/centre weight ratio was {ratio:.3}"
        );
    }

    #[test]
    fn too_small_images_are_rejected() {
        let image = GrayImage::from_fn(8, 8, |_, _| 0.5);
        assert!(SiftExtractor::default().extract(&image).is_err());
    }

    fn plane_from_fn(width: usize, height: usize, f: impl Fn(f32, f32) -> f32) -> Plane {
        Plane {
            width,
            height,
            data: (0..width * height)
                .map(|index| f((index % width) as f32, (index / width) as f32))
                .collect(),
        }
    }

    fn assert_histogram(actual: &[f32; 36], expected: &[f32; 36]) {
        for (bin, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!((a - e).abs() < 1e-5, "bin {bin}: {a} != {e}\n{actual:?}");
        }
    }

    #[test]
    fn orientation_votes_weight_gradients_by_distance() {
        // Two bright pixels on a dark plane. Each gives its four neighbours a
        // gradient of 0.5 pointing at it. The keypoint is at (12, 11) with a
        // sigma of 2: a Gaussian weight of exp(-d² / 18) and a radius of 9.
        let plane = plane_from_fn(24, 24, |x, y| match (x as i32, y as i32) {
            (10, 10) | (21, 11) => 0.5,
            _ => 0.0,
        });
        let mut expected = [0.0f32; 36];
        let weight = |squared_distance: f32| 0.5 * (-squared_distance / 18.0).exp();
        // Bins: 0 is -180 degrees, 9 is -90, 18 is 0 and 27 is 90.
        expected[18] += weight(10.0); // (9, 10)
        expected[0] += weight(2.0); // (11, 10)
        expected[27] += weight(8.0); // (10, 9)
        expected[9] += weight(4.0); // (10, 11)
        expected[18] += weight(64.0); // (20, 11)
        expected[27] += weight(82.0); // (21, 10)
        expected[9] += weight(82.0); // (21, 12); (22, 11) is outside the radius
        assert_histogram(&orientation_votes(&plane, 12, 11, 2.0), &expected);
    }

    #[test]
    fn orientation_votes_split_between_neighbouring_bins() {
        let mut histogram = [0.0f32; 36];
        add_orientation_vote(&mut histogram, 9.25 / 36.0 * TAU - PI, 2.0);
        add_orientation_vote(&mut histogram, 35.5 / 36.0 * TAU - PI, 1.0);
        add_orientation_vote(&mut histogram, PI, 4.0);
        let mut expected = [0.0f32; 36];
        expected[9] = 1.5;
        expected[10] = 0.5;
        expected[35] = 0.5;
        expected[0] = 0.5 + 4.0;
        assert_histogram(&histogram, &expected);
    }

    #[test]
    fn orientation_smoothing_is_a_centred_binomial() {
        let mut histogram = [0.0f32; 36];
        histogram[1] = 256.0;
        smooth_orientations(&mut histogram);
        let mut expected = [0.0f32; 36];
        for (offset, value) in [1.0, 8.0, 28.0, 56.0, 70.0, 56.0, 28.0, 8.0, 1.0]
            .into_iter()
            .enumerate()
        {
            expected[(offset + 33) % 36] = value;
        }
        assert_histogram(&histogram, &expected);
    }

    fn peaks(bins: &[(usize, f32)]) -> Vec<f32> {
        let mut histogram = [0.0f32; 36];
        for &(bin, value) in bins {
            histogram[bin] = value;
        }
        orientation_peaks(&histogram)
            .into_iter()
            .map(f32::to_degrees)
            .collect()
    }

    fn assert_degrees(actual: &[f32], expected: &[f32]) {
        assert_eq!(actual.len(), expected.len(), "{actual:?} != {expected:?}");
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < 1e-3, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn orientation_peaks_are_refined_with_a_parabola() {
        assert_degrees(&peaks(&[(8, 5.0), (9, 10.0), (10, 5.0)]), &[-90.0]);
        // Offset 0.5 * (4 - 8) / (4 - 20 + 8) = 0.25 bins.
        assert_degrees(&peaks(&[(17, 4.0), (18, 10.0), (19, 8.0)]), &[2.5]);
        // A plateau reports its first bin, half a bin towards the second.
        assert_degrees(&peaks(&[(5, 10.0), (6, 10.0)]), &[-125.0]);
        // Offset -1/6 bin from -180 degrees wraps to the positive end.
        assert_degrees(
            &peaks(&[(35, 6.0), (0, 10.0), (1, 2.0)]),
            &[180.0 - 10.0 / 6.0],
        );
        assert!(peaks(&[]).is_empty());
    }

    #[test]
    fn secondary_orientation_peaks_need_80_percent_of_the_highest() {
        assert_degrees(&peaks(&[(3, 10.0), (30, 8.0)]), &[-150.0, 120.0]);
        assert_degrees(&peaks(&[(3, 10.0), (30, 7.9)]), &[-150.0]);
    }

    /// A DoG stack of four layers that is an exact quadratic in (x, y,
    /// layer) with its maximum of 0.05 at `peak`.
    fn quadratic_octave(peak: (f32, f32, f32)) -> Octave {
        let (x0, y0, s0) = peak;
        let dog = (0..4)
            .map(|layer| {
                let s = layer as f32 - s0;
                plane_from_fn(24, 24, |x, y| {
                    let (x, y) = (x - x0, y - y0);
                    0.05 - (0.02 * x * x + 0.03 * y * y + 0.025 * s * s + 0.01 * x * y
                        - 0.008 * x * s
                        + 0.006 * y * s)
                })
            })
            .collect();
        Octave {
            gaussian: Vec::new(),
            dog,
            octave: 0,
        }
    }

    #[test]
    fn refinement_finds_the_quadratic_peak() {
        // (peak, start pixel, start layer, found)
        let cases = [
            ((10.3, 9.8, 1.2), (10, 10), 1, true),
            ((10.3, 9.8, 1.2), (12, 8), 1, true),
            // Layers 1 and 2 have DoG layers on both sides.
            ((10.3, 9.8, 2.2), (10, 10), 1, true),
            ((10.3, 9.8, 0.6), (10, 10), 1, true),
            ((10.3, 9.8, 3.4), (10, 10), 1, false),
            ((10.3, 9.8, 0.3), (10, 10), 1, false),
            // Pixels 1 to 22 have neighbours on both sides.
            ((0.6, 9.8, 1.2), (2, 10), 1, true),
            ((0.4, 9.8, 1.2), (2, 10), 1, false),
            ((22.3, 9.8, 1.2), (21, 10), 1, true),
            ((23.3, 9.8, 1.2), (21, 10), 1, false),
            ((10.3, 0.6, 1.2), (10, 2), 1, true),
            ((10.3, 0.4, 1.2), (10, 2), 1, false),
            ((10.3, 22.3, 1.2), (10, 21), 1, true),
            ((10.3, 23.3, 1.2), (10, 21), 1, false),
        ];
        for (peak, (x, y), layer, found) in cases {
            let refined = refine_extremum(&quadratic_octave(peak), layer, x, y, 0.01);
            match refined {
                Some((rx, ry, rs)) if found => assert!(
                    (rx - peak.0).abs() < 1e-3
                        && (ry - peak.1).abs() < 1e-3
                        && (rs - peak.2).abs() < 1e-3,
                    "{peak:?} from ({x}, {y}, {layer}) refined to ({rx}, {ry}, {rs})"
                ),
                None if !found => {}
                other => panic!("{peak:?} from ({x}, {y}, {layer}): {other:?}"),
            }
        }
    }

    #[test]
    fn refinement_tests_the_contrast_at_the_peak() {
        // The pixel holds 0.0473; the fitted peak holds 0.05.
        let octave = quadratic_octave((10.3, 9.8, 1.2));
        assert!(refine_extremum(&octave, 1, 10, 10, 0.049).is_some());
        assert!(refine_extremum(&octave, 1, 10, 10, 0.051).is_none());
    }

    #[test]
    fn refinement_rejects_a_flat_neighbourhood() {
        let octave = Octave {
            gaussian: Vec::new(),
            dog: (0..4).map(|_| plane_from_fn(24, 24, |_, _| 0.3)).collect(),
            octave: 0,
        };
        assert!(refine_extremum(&octave, 1, 10, 10, 0.01).is_none());
    }

    #[test]
    fn images_need_16_pixels_on_each_side() {
        let extract = |width, height| {
            SiftExtractor::default().extract(&GrayImage::from_fn(width, height, |_, _| 0.5))
        };
        assert!(extract(16, 16).is_ok());
        assert!(extract(15, 40).is_err());
        assert!(extract(40, 15).is_err());
    }

    #[test]
    fn blur_spreads_an_impulse_as_a_gaussian() {
        // Sigma 1 gives a radius of 3, which stays inside the 9x9 plane.
        let plane = plane_from_fn(9, 9, |x, y| if x == 4.0 && y == 4.0 { 1.0 } else { 0.0 });
        let blurred = plane.gaussian_blur(1.0);
        let sum: f32 = (-3..=3).map(|i| (-(i * i) as f32 / 2.0).exp()).sum();
        let kernel = |i: i32| (-(i * i) as f32 / 2.0).exp() / sum;
        for y in 0..9 {
            for x in 0..9 {
                let (dx, dy) = (x as i32 - 4, y as i32 - 4);
                let expected = if dx.abs() <= 3 && dy.abs() <= 3 {
                    kernel(dx) * kernel(dy)
                } else {
                    0.0
                };
                let actual = blurred.at(x, y);
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "({x}, {y}): {actual} != {expected}"
                );
            }
        }
    }

    #[test]
    fn blur_repeats_the_border_pixels() {
        let sum: f32 = (-3..=3).map(|i| (-(i * i) as f32 / 2.0).exp()).sum();
        let kernel = |i: i32| (-(i * i) as f32 / 2.0).exp() / sum;
        // At the first pixel of a ramp from 0, the samples left of the border
        // repeat 0 and the samples right of it count 1, 2 and 3.
        let at_border: f32 = (1..=3).map(|i| kernel(i) * i as f32).sum();
        let horizontal = plane_from_fn(8, 8, |x, _| x).gaussian_blur(1.0);
        let vertical = plane_from_fn(8, 8, |_, y| y).gaussian_blur(1.0);
        for i in 0..8 {
            assert!((horizontal.at(0, i) - at_border).abs() < 1e-5);
            assert!((vertical.at(i, 0) - at_border).abs() < 1e-5);
            assert!((horizontal.at(7, i) - (7.0 - at_border)).abs() < 1e-5);
            assert!((vertical.at(i, 7) - (7.0 - at_border)).abs() < 1e-5);
        }
    }

    #[test]
    fn blur_keeps_tiny_sigmas_and_planes() {
        let plane = plane_from_fn(5, 5, |x, y| x * 0.1 + y * y * 0.01);
        assert_eq!(plane.gaussian_blur(0.05).data, plane.data);
        let narrow = plane_from_fn(2, 5, |x, y| x * 0.1 + y * y * 0.01);
        assert_eq!(narrow.gaussian_blur(1.0).data, narrow.data);
        let flat = plane_from_fn(5, 2, |x, y| x * 0.1 + y * 0.01);
        assert_eq!(flat.gaussian_blur(1.0).data, flat.data);
    }

    #[test]
    fn downsampling_averages_2x2_blocks() {
        let plane = plane_from_fn(5, 3, |x, y| x + 10.0 * y);
        let half = plane.downsample();
        assert_eq!((half.width, half.height), (2, 1));
        assert_eq!(half.data, vec![5.5, 7.5]);
    }

    #[test]
    fn scale_space_halves_each_octave() {
        let image = GrayImage::from_fn(128, 32, |x, y| ((x * 7 + y * 13) % 17) as f32 / 17.0);
        let config = SiftConfig::default();
        let octaves = build_scale_space(&image, &config);
        let sizes: Vec<_> = octaves
            .iter()
            .map(|octave| {
                (
                    octave.octave,
                    octave.gaussian[0].width,
                    octave.gaussian[0].height,
                )
            })
            .collect();
        assert_eq!(sizes, vec![(0, 128, 32), (1, 64, 16)]);
        for octave in &octaves {
            assert_eq!(octave.gaussian.len(), config.scales_per_octave + 3);
            assert_eq!(octave.dog.len(), config.scales_per_octave + 2);
            for (index, dog) in octave.dog.iter().enumerate() {
                let expected = octave.gaussian[index].difference(&octave.gaussian[index + 1]);
                assert_eq!(dog.data, expected.data);
            }
        }
        let next_base = octaves[0].gaussian[config.scales_per_octave].downsample();
        assert_eq!(octaves[1].gaussian[0].data, next_base.data);

        let one_octave = SiftConfig {
            max_octaves: 1,
            ..SiftConfig::default()
        };
        assert_eq!(build_scale_space(&image, &one_octave).len(), 1);
        let tall = GrayImage::from_fn(32, 128, |x, y| ((x * 7 + y * 13) % 17) as f32 / 17.0);
        assert_eq!(build_scale_space(&tall, &config).len(), 2);
    }

    #[test]
    fn scale_space_levels_follow_the_sigma_schedule() {
        // An impulse blurred to sigma has a variance of sigma². The input
        // already holds 0.5 of blur, and the 3-sigma kernels drop about 3%.
        let image = GrayImage::from_fn(64, 64, |x, y| if x == 32 && y == 32 { 1.0 } else { 0.0 });
        let config = SiftConfig::default();
        let octave = &build_scale_space(&image, &config)[0];
        for (level, plane) in octave.gaussian.iter().enumerate() {
            let (mut total, mut variance) = (0.0f32, 0.0f32);
            for y in 0..64 {
                for x in 0..64 {
                    let value = plane.at(x, y);
                    total += value;
                    variance += value * (x as f32 - 32.0).powi(2);
                }
            }
            let sigma = 1.6 * 2.0f32.powf(level as f32 / 3.0);
            let expected = sigma * sigma - 0.25;
            let actual = variance / total;
            assert!(
                (actual / expected - 0.97).abs() < 0.03,
                "level {level}: variance {actual}, expected {expected}"
            );
        }
    }

    #[test]
    fn extrema_beat_all_26_neighbours() {
        let planes = |center: f32, neighbour: Option<(usize, usize, usize, f32)>| {
            let mut planes: Vec<Plane> = (0..3).map(|_| plane_from_fn(3, 3, |_, _| 0.1)).collect();
            planes[1].data[4] = center;
            if let Some((layer, x, y, value)) = neighbour {
                planes[layer].data[y * 3 + x] = value;
            }
            planes
        };
        let extremum = |planes: &[Plane]| {
            is_extremum(&planes[0], &planes[1], &planes[2], 1, 1, planes[1].data[4])
        };
        assert!(extremum(&planes(0.5, None)));
        assert!(extremum(&planes(-0.5, None)));
        assert!(!extremum(&planes(0.0, None)));
        assert!(!extremum(&planes(0.1, None)));
        for layer in 0..3 {
            for (x, y) in [(0, 0), (2, 1), (1, 2)] {
                assert!(!extremum(&planes(0.5, Some((layer, x, y, 0.5)))));
                assert!(!extremum(&planes(-0.5, Some((layer, x, y, -0.5)))));
                assert!(extremum(&planes(0.5, Some((layer, x, y, 0.49)))));
            }
        }
        // The centres of the outer layers count too.
        assert!(!extremum(&planes(0.5, Some((0, 1, 1, 0.6)))));
        assert!(!extremum(&planes(0.5, Some((2, 1, 1, 0.6)))));
    }

    #[test]
    fn edge_test_compares_the_principal_curvatures() {
        // Hessian of -(a x² + b y² + c x y) plus a slope and an offset, which
        // must not change the result: dxx = -2a, dyy = -2b, dxy = -c. With an
        // edge threshold of 10 the limit of trace² / det is 12.1.
        let edge = |a: f32, b: f32, c: f32| {
            let plane = plane_from_fn(5, 5, |x, y| {
                let (x, y) = (x - 2.0, y - 2.0);
                0.5 + 0.3 * x - 0.2 * y - (a * x * x + b * y * y + c * x * y)
            });
            is_edge_response(&plane, 2, 2, 10.0)
        };
        assert!(!edge(1.0, 1.0, 0.0)); // ratio 4
        assert!(!edge(1.0, 0.12, 0.0)); // ratio 10.45
        assert!(edge(1.0, 0.08, 0.0)); // ratio 14.58
        assert!(!edge(0.12, 1.0, 0.0)); // ratio 10.45
        assert!(edge(1.0, 0.2, 0.6)); // ratio 13.09; 7.2 without the cross term
        assert!(edge(1.0, -1.0, 0.0)); // saddle
        assert!(edge(1.0, 0.0, 0.0)); // ridge
        let undefined = plane_from_fn(5, 5, |_, _| f32::NAN);
        assert!(is_edge_response(&undefined, 2, 2, 10.0));
    }

    #[test]
    fn descriptor_bins_follow_position_and_relative_angle() {
        // One bright pixel at (21, 19) next to a keypoint at (20, 20). With a
        // sigma of 2/3 a cell is 2 px wide, cell centres fall on odd offsets,
        // and the window weight is exp(-(col² + row²) / 8) in cells.
        let plane = plane_from_fn(
            40,
            40,
            |x, y| if x == 21.0 && y == 19.0 { 1.0 } else { 0.0 },
        );
        let index = |row: usize, col: usize, ori: usize| (row * 4 + col) * 8 + ori;
        let near = 0.5 * (-0.25f32 / 8.0).exp();
        let far = 0.5 * (-1.25f32 / 8.0).exp();

        let mut upright = [0.0f32; 128];
        // (20, 19): gradient towards 0 degrees.
        upright[index(1, 1, 0)] += near;
        upright[index(1, 2, 0)] += near;
        // (22, 19): towards 180 degrees.
        upright[index(1, 2, 4)] += far;
        upright[index(1, 3, 4)] += far;
        // (21, 18): towards 90 degrees.
        upright[index(0, 2, 2)] += far;
        upright[index(1, 2, 2)] += far;
        // (21, 20): towards -90 degrees.
        upright[index(1, 2, 6)] += near;
        upright[index(2, 2, 6)] += near;

        let mut rotated = [0.0f32; 128];
        // Rotated by 90 degrees: columns follow y, rows follow -x, and
        // angles count from 90 degrees.
        rotated[index(1, 1, 6)] += near;
        rotated[index(2, 1, 6)] += near;
        rotated[index(0, 1, 2)] += far;
        rotated[index(1, 1, 2)] += far;
        rotated[index(1, 0, 0)] += far;
        rotated[index(1, 1, 0)] += far;
        rotated[index(1, 1, 4)] += near;
        rotated[index(1, 2, 4)] += near;

        for (orientation, expected) in [(0.0, upright), (PI / 2.0, rotated)] {
            let actual = descriptor_histogram(&plane, 20, 20, 2.0 / 3.0, orientation).unwrap();
            for (bin, (a, e)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    (a - e).abs() < 1e-4,
                    "orientation {orientation}, bin {bin}: {a} != {e}"
                );
            }
        }
    }
}
