//! Registration: finds where every frame lies in the panorama.
//!
//! Matched features place the frames. Where they are too few, the film grain
//! in the overlap decides if one of them is right, and the last resort is the
//! place that the user gave the frame by hand. The film of every overlap then
//! moves all frames to their exact places.

use stitch_domain::{
    CoreError, CoreResult, Homography, ImageId, LensDistortion, PairDiagnostics, Point,
    ProgressSink, Reach, StitchOptions, StitchProgress, StitchStage,
};

use crate::bundle::{fit_error, fit_frames, PairLink};
use crate::config::StitchingConfig;
use crate::features::{FeatureService, FrameFeatures};
use crate::film::{FilmScan, FilmService};
use crate::frames::StitchFrame;

/// Share of the smaller frame that two frames must have in common before
/// their overlap is evaluated.
const MIN_OVERLAP: f64 = 0.02;
/// Neighbours that every frame is matched with. The other frames follow only
/// if none of these fits.
const LIKELY_NEIGHBOURS: usize = 2;

/// Where every frame of a panorama lies.
pub(crate) struct Registration {
    /// Straightened frame coordinates -> coordinates of the first frame.
    pub(crate) transforms: Vec<Homography>,
    pub(crate) lens: LensDistortion,
    /// The overlaps that hold the frames in place.
    pub(crate) links: Vec<PairLink>,
    pub(crate) pairs: Vec<PairDiagnostics>,
    pub(crate) features_per_image: Vec<usize>,
    /// Frames that stay where the user placed them.
    pub(crate) placed_by_hand: Vec<ImageId>,
}

/// What the services need to know about the frames of one panorama.
struct Frames<'a> {
    images: &'a [StitchFrame],
    features: Vec<FrameFeatures>,
    scans: Vec<FilmScan>,
    options: &'a StitchOptions,
}

/// Registers the frames of a panorama. A clone is cheap.
#[derive(Clone)]
pub struct RegistrationService {
    features: FeatureService,
    film: FilmService,
}

impl RegistrationService {
    pub fn new(features: FeatureService, film: FilmService) -> Self {
        Self { features, film }
    }

    pub(crate) fn configure(&mut self, config: StitchingConfig) {
        self.film.configure(config);
    }

    /// `manual[i]` is where the user placed frame `i`, in coordinates of the
    /// first frame. It counts only for a frame that no features register.
    pub(crate) fn register(
        &self,
        images: &[StitchFrame],
        manual: &[Option<Homography>],
        options: &StitchOptions,
        progress: &dyn ProgressSink,
    ) -> CoreResult<Registration> {
        let features = self.features.extract(images, options, progress)?;
        progress.report(StitchProgress::new(
            StitchStage::EstimatingTransforms,
            0,
            images.len() - 1,
            "Registering images",
        ));
        let frames = Frames {
            images,
            features,
            scans: self.film.scans(images),
            options,
        };
        let mut found = self.find_transforms(&frames, manual, progress)?;
        self.move_hand_placed(&frames, &mut found);
        self.link_overlaps(&frames, &mut found);
        Ok(fit(&frames, found))
    }

    /// Gives every frame a first place, one after the other.
    fn find_transforms(
        &self,
        frames: &Frames,
        manual: &[Option<Homography>],
        progress: &dyn ProgressSink,
    ) -> CoreResult<Found> {
        let images = frames.images;
        let mut found = Found {
            transforms: vec![Homography::identity()],
            parents: vec![None],
            by_hand: Vec::new(),
            links: Vec::new(),
            pairs: Vec::new(),
        };
        for index in 1..images.len() {
            progress.report(StitchProgress::new(
                StitchStage::Matching,
                index,
                images.len() - 1,
                format!("Matching {}", images[index].name),
            ));
            // The previous frame and the first one are the likely neighbours.
            let mut candidates: Vec<usize> = (0..index).rev().collect();
            candidates[1..].rotate_right(usize::from(index > 1));

            let link = self
                .match_neighbours(frames, index, &candidates, &mut found)
                .or_else(|| {
                    let link = self.confirm_guess(frames, index, &candidates)?;
                    found.links.push(link.clone());
                    Some(link)
                });
            let (transform, parent) = match link {
                Some(link) => (
                    found.transforms[link.target].then(&link.homography),
                    Some(link.target),
                ),
                None => {
                    let placement = manual
                        .get(index)
                        .copied()
                        .flatten()
                        .filter(Homography::is_finite)
                        .ok_or_else(|| CoreError::NotEnoughOverlap(images[index].name.clone()))?;
                    found.by_hand.push(index);
                    (placement, None)
                }
            };
            found.transforms.push(transform);
            found.parents.push(parent);
        }
        Ok(found)
    }

    /// Matches a frame with its likely neighbours, then with the others until
    /// one fits. Returns the link with the most inliers.
    fn match_neighbours(
        &self,
        frames: &Frames,
        index: usize,
        candidates: &[usize],
        found: &mut Found,
    ) -> Option<PairLink> {
        let mut best: Option<(usize, PairLink)> = None;
        for (attempt, &target) in candidates.iter().enumerate() {
            if attempt >= LIKELY_NEIGHBOURS && best.is_some() {
                break;
            }
            let Some(link) = self.match_pair(frames, index, target, found) else {
                continue;
            };
            let pair = found.pairs.len() - 1;
            let inliers = |pair: usize| found.pairs[pair].num_inliers;
            if best
                .as_ref()
                .is_none_or(|(best, _)| inliers(pair) > inliers(*best))
            {
                best = Some((pair, link));
            }
        }
        let (pair, link) = best?;
        found.pairs[pair].used_for_alignment = true;
        Some(link)
    }

    fn match_pair(
        &self,
        frames: &Frames,
        query: usize,
        target: usize,
        found: &mut Found,
    ) -> Option<PairLink> {
        let (pair, link) = self.features.evaluate(
            frames.images,
            &frames.features,
            query,
            target,
            frames.options,
        );
        found.pairs.push(pair);
        found.links.extend(link.clone());
        link
    }

    /// Finds a frame that has too few matches, if the film proves its place.
    fn confirm_guess(
        &self,
        frames: &Frames,
        index: usize,
        candidates: &[usize],
    ) -> Option<PairLink> {
        if frames.scans.is_empty() {
            return None;
        }
        candidates.iter().find_map(|&target| {
            let guess = self.features.guess(
                frames.images,
                &frames.features,
                index,
                target,
                frames.options,
            )?;
            self.measure(frames, &guess, (index, target), Reach::Far)
        })
    }

    fn measure(
        &self,
        frames: &Frames,
        rough: &Homography,
        (query, target): (usize, usize),
        reach: Reach,
    ) -> Option<PairLink> {
        self.film
            .measure(frames.images, &frames.scans, rough, query, target, reach)
    }

    /// Moves the frames that the user placed by hand onto the film they share
    /// with their neighbours.
    fn move_hand_placed(&self, frames: &Frames, found: &mut Found) {
        let images = frames.images;
        let mut waiting = found.by_hand.clone();
        while !waiting.is_empty() {
            let index = waiting.remove(0);
            let mut neighbours: Vec<(usize, f64)> = (0..images.len())
                .filter(|other| {
                    *other != index && !waiting.contains(other) && !found.follows(*other, index)
                })
                .map(|other| (other, found.overlap(images, index, other)))
                .filter(|(_, overlap)| *overlap >= MIN_OVERLAP)
                .collect();
            neighbours.sort_by(|a, b| b.1.total_cmp(&a.1));
            let link = neighbours.iter().find_map(|&(target, _)| {
                let rough = found.between(index, target)?;
                self.measure(frames, &rough, (index, target), Reach::Far)
            });
            if let Some(link) = link {
                found.move_onto(&link);
                found.replace_link(link);
            }
        }
    }

    /// Links every overlap of the panorama, because the compositor blends all
    /// of them. The features help where the film shows nothing.
    fn link_overlaps(&self, frames: &Frames, found: &mut Found) {
        let images = frames.images;
        for target in 0..images.len() {
            for query in (target + 1)..images.len() {
                let mut links = found.links.iter();
                if links.any(|link| link.is_measured() && link.frames() == (target, query))
                    || found.overlap(images, query, target) < MIN_OVERLAP
                {
                    continue;
                }
                let anchored = anchored_frames(images.len(), &found.links);
                let reach = if anchored[query] && anchored[target] {
                    Reach::Near
                } else {
                    Reach::Far
                };
                let link = found
                    .between(query, target)
                    .and_then(|rough| self.measure(frames, &rough, (query, target), reach));
                let ids = (images[query].id, images[target].id);
                if let Some(link) = link {
                    found.replace_link(link);
                } else if !found.pairs.iter().any(|pair| (pair.from, pair.to) == ids) {
                    self.match_pair(frames, query, target, found);
                }
            }
        }
    }
}

/// Fits all frames at once to their overlaps.
fn fit(frames: &Frames, mut found: Found) -> Registration {
    let images = frames.images;
    let anchored = anchored_frames(images.len(), &found.links);
    let placed_by_hand = found
        .by_hand
        .iter()
        .filter(|&&index| !anchored[index])
        .map(|&index| images[index].id)
        .collect();
    let sizes: Vec<(f64, f64)> = images
        .iter()
        .map(|image| (image.width() as f64, image.height() as f64))
        .collect();
    let (transforms, lens) = fit_frames(&found.transforms, &sizes, &found.links);
    for link in found.links.iter().filter(|link| link.is_measured()) {
        let (from, to) = (images[link.query].id, images[link.target].id);
        found.pairs.retain(|pair| {
            (pair.from, pair.to) != (from, to) && (pair.from, pair.to) != (to, from)
        });
        found.pairs.push(PairDiagnostics {
            from,
            to,
            num_matches: link.points.len(),
            num_inliers: link.points.len(),
            rms_error: fit_error(link, &transforms, lens, &sizes),
            accepted: true,
            used_for_alignment: true,
        });
    }
    Registration {
        transforms,
        lens,
        links: found.links,
        pairs: found.pairs,
        features_per_image: frames.features.iter().map(FrameFeatures::len).collect(),
        placed_by_hand,
    }
}

/// What the features and the placements by hand say about a panorama.
struct Found {
    transforms: Vec<Homography>,
    /// The frame that each frame was registered against.
    parents: Vec<Option<usize>>,
    by_hand: Vec<usize>,
    links: Vec<PairLink>,
    pairs: Vec<PairDiagnostics>,
}

impl Found {
    /// Whether `frame` got its place from `ancestor`, also through others.
    fn follows(&self, frame: usize, ancestor: usize) -> bool {
        let mut parent = self.parents[frame];
        while let Some(index) = parent {
            if index == ancestor {
                return true;
            }
            parent = self.parents[index];
        }
        false
    }

    fn overlap(&self, images: &[StitchFrame], first: usize, second: usize) -> f64 {
        overlap_fraction(
            &self.transforms[first],
            &self.transforms[second],
            &images[first],
            &images[second],
        )
    }

    /// Where `query` lies on `target`.
    fn between(&self, query: usize, target: usize) -> Option<Homography> {
        Some(
            self.transforms[target]
                .inverse()?
                .then(&self.transforms[query]),
        )
    }

    /// Lets a measured overlap stand for its frames in place of their matches.
    fn replace_link(&mut self, link: PairLink) {
        self.links.retain(|other| other.frames() != link.frames());
        self.links.push(link);
    }

    /// Puts the query of `link` where the overlap says, with every frame that
    /// was registered against it.
    fn move_onto(&mut self, link: &PairLink) {
        let Some(before) = self.transforms[link.query].inverse() else {
            return;
        };
        let after = self.transforms[link.target].then(&link.homography);
        let correction = after.then(&before);
        for index in 0..self.transforms.len() {
            if index != link.query && self.follows(index, link.query) {
                self.transforms[index] = correction.then(&self.transforms[index]);
            }
        }
        self.transforms[link.query] = after;
    }
}

/// The frames that a chain of overlaps holds in place against the first frame.
fn anchored_frames(count: usize, links: &[PairLink]) -> Vec<bool> {
    let mut anchored = vec![false; count];
    anchored[0] = true;
    // The longest chain has one link less than there are frames.
    for _ in 1..count {
        for link in links {
            if anchored[link.query] || anchored[link.target] {
                anchored[link.query] = true;
                anchored[link.target] = true;
            }
        }
    }
    anchored
}

fn overlap_fraction(
    first: &Homography,
    second: &Homography,
    first_image: &StitchFrame,
    second_image: &StitchFrame,
) -> f64 {
    let (Some(first_corners), Some(second_corners)) = (
        first.project_corners(first_image.width(), first_image.height()),
        second.project_corners(second_image.width(), second_image.height()),
    ) else {
        return 0.0;
    };
    let first_box = bounds(&first_corners);
    let second_box = bounds(&second_corners);
    let width = (first_box.2.min(second_box.2) - first_box.0.max(second_box.0)).max(0.0);
    let height = (first_box.3.min(second_box.3) - first_box.1.max(second_box.1)).max(0.0);
    let intersection = width * height;
    let first_area = (first_box.2 - first_box.0) * (first_box.3 - first_box.1);
    let second_area = (second_box.2 - second_box.0) * (second_box.3 - second_box.1);
    let smaller = first_area.min(second_area);
    if smaller <= 0.0 {
        0.0
    } else {
        intersection / smaller
    }
}

fn bounds(corners: &[Point; 4]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    for point in corners {
        min_x = min_x.min(point.x);
        min_y = min_y.min(point.y);
        max_x = max_x.max(point.x);
        max_y = max_y.max(point.y);
    }
    (min_x, min_y, max_x, max_y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use stitch_domain::RgbaImage;

    #[test]
    fn overlap_is_measured_against_the_smaller_frame() {
        let frame = |id, width, height| StitchFrame {
            id: ImageId(id),
            name: String::new(),
            image: Arc::new(RgbaImage::from_fn(width, height, |_, _| [0; 4])),
        };
        let (wide, small) = (frame(1, 201, 101), frame(2, 51, 51));
        let identity = Homography::identity();
        let at = |x, y| Homography::translation(x, y);
        assert_eq!(
            overlap_fraction(&identity, &at(100.0, 0.0), &wide, &wide),
            0.5
        );
        assert_eq!(
            overlap_fraction(&identity, &at(100.0, 25.0), &wide, &small),
            1.0
        );
        assert_eq!(
            overlap_fraction(&identity, &at(175.0, 75.0), &wide, &small),
            0.25
        );
        assert_eq!(
            overlap_fraction(&identity, &at(-25.0, -25.0), &wide, &small),
            0.25
        );
        assert_eq!(
            overlap_fraction(&identity, &at(300.0, 0.0), &wide, &small),
            0.0
        );
        assert_eq!(
            overlap_fraction(&at(100.0, 25.0), &identity, &small, &wide),
            1.0
        );
        let flat = frame(3, 1, 51);
        assert_eq!(overlap_fraction(&identity, &identity, &wide, &flat), 0.0);
        let horizon = Homography::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.02, 0.0, -1.0]]);
        assert_eq!(overlap_fraction(&identity, &horizon, &wide, &small), 0.0);
    }
}
