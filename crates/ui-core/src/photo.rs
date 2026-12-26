//! What every photo of the roll has, a frame and a panorama alike, and what a
//! panorama has besides.

use std::sync::Arc;

use stitch_application::StitchState;
use stitch_domain::{
    EditSettings, ImagePlacement, PhotoMetadata, RgbaImage, Scan, StitchDiagnostics,
};

/// What the user does with one photo. A panorama has a [`Stitch`] besides.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Photo {
    pub(crate) edits: EditSettings,
    pub(crate) metadata: PhotoMetadata,
}

/// What a panorama has besides its [`Photo`]: the result of the
/// stitch and how far it is.
#[derive(Clone, Debug, Default)]
pub(crate) struct Stitch {
    pub(crate) result: Option<StitchedPanorama>,
    pub(crate) state: StitchState,
}

impl Stitch {
    pub(crate) fn invalidate(&mut self) {
        self.result = None;
        self.state = StitchState::NotStitched;
    }

    /// The state without the worker that stitches it or will do so.
    pub(crate) fn stop(&mut self) {
        if matches!(self.state, StitchState::Queued | StitchState::Stitching) {
            self.state = if self.result.is_some() {
                StitchState::Stitched
            } else {
                StitchState::NotStitched
            };
        }
    }
}

/// A stitched panorama. Its scan keeps the full image on disk and only a
/// preview in memory, as for frames.
#[derive(Clone, Debug)]
pub struct StitchedPanorama {
    pub scan: Scan,
    /// Stays in memory and shows while the preview decodes.
    pub thumbnail: Arc<RgbaImage>,
    pub placements: Vec<ImagePlacement>,
    pub diagnostics: StitchDiagnostics,
}

/// Camera and lens the user entered, carried over to new images because
/// they rarely change between frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Gear {
    pub(crate) camera: String,
    pub(crate) lens: String,
}

impl Gear {
    pub(crate) fn of(metadata: &PhotoMetadata) -> Self {
        Self {
            camera: metadata.camera.clone(),
            lens: metadata.lens.clone(),
        }
    }

    pub(crate) fn fill(&self, metadata: &mut PhotoMetadata) {
        if !self.camera.trim().is_empty() {
            metadata.camera.clone_from(&self.camera);
        }
        if !self.lens.trim().is_empty() {
            metadata.lens.clone_from(&self.lens);
        }
    }
}
