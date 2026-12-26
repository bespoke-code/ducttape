//! Measures how two frames lie on each other by the film they share.

use std::sync::Arc;

use rayon::prelude::*;
use stitch_domain::{GrayImage, Homography, OverlapAligner, OverlapFit, Reach};

use crate::bundle::PairLink;
use crate::config::StitchingConfig;
use crate::frames::StitchFrame;

/// Longest side of the frames when their film is compared, in pixels. The
/// grain is still sharp at this size.
const FILM_SIZE: u32 = 3000;

/// Lines up frames on their film. A clone is cheap.
#[derive(Clone)]
pub struct FilmService {
    aligner: Arc<dyn OverlapAligner>,
    config: StitchingConfig,
}

impl FilmService {
    pub fn new(aligner: Arc<dyn OverlapAligner>) -> Self {
        Self {
            aligner,
            config: StitchingConfig::default(),
        }
    }

    pub(crate) fn configure(&mut self, config: StitchingConfig) {
        self.config = config;
    }

    /// The frames at the size at which [`measure`](Self::measure) compares
    /// them. Empty when the user turned the film alignment off.
    pub(crate) fn scans(&self, images: &[StitchFrame]) -> Vec<FilmScan> {
        if !self.config.film_alignment {
            return Vec::new();
        }
        let scan = |frame| FilmScan::new(frame, FILM_SIZE);
        images.par_iter().map(scan).collect()
    }

    /// Measures the overlap of two frames. `rough` is where `query` lies on
    /// `target` at the start, and `reach` tells how exact that is.
    pub(crate) fn measure(
        &self,
        images: &[StitchFrame],
        scans: &[FilmScan],
        rough: &Homography,
        query: usize,
        target: usize,
        reach: Reach,
    ) -> Option<PairLink> {
        let (from, to) = (scans.get(query)?, scans.get(target)?);
        let fit = self.aligner.align(
            &from.gray,
            &to.gray,
            &to.shrink.then(rough).then(&from.shrink.inverse()?),
            reach,
        );
        let Some(fit) = fit else {
            log::debug!(
                "{} does not line up with {} on the film",
                images[query].name,
                images[target].name
            );
            return None;
        };
        let fit = at_source_size(&fit, from, to)?;
        Some(PairLink {
            query,
            target,
            homography: fit.homography,
            weight: fit.points.len() as f64,
            points: fit.points,
        })
    }
}

/// A frame at the size at which its pixels are compared.
pub(crate) struct FilmScan {
    gray: GrayImage,
    /// Frame coordinates -> coordinates of `gray`.
    shrink: Homography,
}

impl FilmScan {
    fn new(frame: &StitchFrame, size: u32) -> Self {
        let gray = frame.image.resized_to_fit(size).to_gray();
        let scale_x = gray.width() as f64 / frame.width() as f64;
        let scale_y = gray.height() as f64 / frame.height() as f64;
        // Resizing keeps the outer edges of the pixels in place.
        let shrink = Homography::translation((scale_x - 1.0) / 2.0, (scale_y - 1.0) / 2.0)
            .then(&Homography::scale(scale_x, scale_y));
        Self { gray, shrink }
    }
}

fn at_source_size(fit: &OverlapFit, query: &FilmScan, target: &FilmScan) -> Option<OverlapFit> {
    let (grow_query, grow_target) = (query.shrink.inverse()?, target.shrink.inverse()?);
    Some(OverlapFit {
        homography: grow_target.then(&fit.homography).then(&query.shrink),
        points: fit
            .points
            .iter()
            .filter_map(|(from, to)| {
                Some((grow_query.transform(*from)?, grow_target.transform(*to)?))
            })
            .collect(),
    })
}
