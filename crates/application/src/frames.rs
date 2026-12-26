//! Frames at full size for the time of one stitch.

use std::sync::Arc;

use rayon::prelude::*;
use stitch_domain::{CoreResult, ImageId, RgbaImage, SourceImage};

/// A frame decoded for one stitch and turned by its rotation. The full
/// pixels live only while the stitch runs.
#[derive(Clone, Debug)]
pub struct StitchFrame {
    pub id: ImageId,
    pub name: String,
    pub image: Arc<RgbaImage>,
}

impl StitchFrame {
    pub fn width(&self) -> u32 {
        self.image.width()
    }

    pub fn height(&self) -> u32 {
        self.image.height()
    }
}

/// Decodes every frame once for the whole stitch and applies its rotation.
/// Frames kept on disk are read again here, so the decodes run in parallel.
pub(crate) fn decode_frames(
    images: &[SourceImage],
    rotations: &[f32],
) -> CoreResult<Vec<StitchFrame>> {
    images
        .par_iter()
        .enumerate()
        .map(|(index, image)| {
            let degrees = rotations.get(index).copied().unwrap_or(0.0);
            let decoded = image.scan.decode()?;
            Ok(StitchFrame {
                id: image.id,
                name: image.name.clone(),
                image: if stitch_domain::rotation_is_identity(degrees) {
                    decoded
                } else {
                    Arc::new(decoded.rotated(degrees))
                },
            })
        })
        .collect()
}
