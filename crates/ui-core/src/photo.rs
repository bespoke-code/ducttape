//! What every photo of the roll has: a frame and a stitched panorama alike.

use stitch_domain::{EditSettings, PhotoMetadata};

/// What the user does with one photo. A panorama has a stitch besides: see
/// [`crate::stitching::Stitch`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Photo {
    pub(crate) edits: EditSettings,
    pub(crate) metadata: PhotoMetadata,
}
