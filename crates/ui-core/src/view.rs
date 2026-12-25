//! What the UI reads: rows of the roll, export entries and previews.

use std::sync::Arc;

pub use stitch_application::StitchState;
use stitch_domain::{ImageId, PanoramaId, RgbaImage, RollItem, RollList, StitchStage};

/// What the preview viewport is currently showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewTarget {
    Image(ImageId),
    /// The stitched result of the active panorama.
    Stitched,
}

/// Lifecycle of the current operation.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkbenchStatus {
    Empty,
    Ready(String),
    /// Frames are loading in the background.
    Loading {
        done: usize,
        total: usize,
    },
    /// Photos are written in the background.
    Exporting {
        done: usize,
        total: usize,
    },
    Busy {
        stage: StitchStage,
        fraction: Option<f32>,
        message: String,
    },
    Failed(String),
}

impl WorkbenchStatus {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Busy { .. } | Self::Loading { .. } | Self::Exporting { .. }
        )
    }
}

/// A frame as the sidebar shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRow {
    pub id: ImageId,
    pub number: usize,
    pub file_name: String,
    pub monochrome: bool,
}

/// A panorama as the sidebar shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PanoramaRow {
    pub id: PanoramaId,
    /// The user's name, or `FSC_` and the rank.
    pub name: String,
    pub named: bool,
    pub frames: Vec<FrameRow>,
    pub state: StitchState,
}

/// The roll as the sidebar shows it, in list order.
#[derive(Clone, Debug, PartialEq)]
pub struct RollView {
    pub name: String,
    /// The order of `panoramas` and `singles` among each other.
    pub list: RollList,
    pub panoramas: Vec<PanoramaRow>,
    pub singles: Vec<FrameRow>,
}

impl PanoramaRow {
    /// True when every frame of `frames` is in this panorama.
    pub fn contains_all(&self, frames: &[ImageId]) -> bool {
        frames
            .iter()
            .all(|id| self.frames.iter().any(|frame| frame.id == *id))
    }
}

impl RollView {
    pub fn panorama(&self, id: PanoramaId) -> Option<&PanoramaRow> {
        self.panoramas.iter().find(|row| row.id == id)
    }

    /// The panorama that holds `frame`, or `None` for a single photo.
    pub fn panorama_of(&self, frame: ImageId) -> Option<PanoramaId> {
        self.panoramas
            .iter()
            .find(|row| row.frames.iter().any(|row_frame| row_frame.id == frame))
            .map(|row| row.id)
    }

    pub fn frame(&self, id: ImageId) -> Option<&FrameRow> {
        self.panoramas
            .iter()
            .flat_map(|row| row.frames.iter())
            .chain(self.singles.iter())
            .find(|frame| frame.id == id)
    }
}

/// A file the roll export writes, or skips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportEntry {
    pub item: RollItem,
    pub file_name: String,
    /// False for a panorama that is not stitched yet.
    pub ready: bool,
    /// "Panorama" or "Frame 7".
    pub source: String,
}

/// Everything the viewport needs to draw a frame.
#[derive(Clone, Debug)]
pub struct PreviewInfo {
    pub image: Arc<RgbaImage>,
    pub label: String,
    pub revision: u64,
    /// Pixel size of the photo `image` shows, which can be larger.
    pub size: (u32, u32),
}

/// The photo as the viewer shows it, only without the crop, for the crop
/// viewport.
#[derive(Clone, Debug)]
pub struct CropPreview {
    pub image: Arc<RgbaImage>,
    pub label: String,
    pub revision: u64,
    /// Full pixel size of the rotated source.
    pub source_width: u32,
    pub source_height: u32,
    /// Full pixel size of the source before the rotation.
    pub photo_size: (u32, u32),
}

impl CropPreview {
    pub fn info(&self) -> PreviewInfo {
        PreviewInfo {
            image: self.image.clone(),
            label: self.label.clone(),
            revision: self.revision,
            size: (self.source_width, self.source_height),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;

    #[test]
    fn rows_are_found_by_frame_and_panorama() {
        let view = small_view();
        assert_eq!(
            view.panorama(PanoramaId(1)).map(|row| row.id),
            Some(PanoramaId(1))
        );
        assert_eq!(view.panorama(PanoramaId(2)), None);
        assert_eq!(view.panorama_of(ImageId(2)), Some(PanoramaId(1)));
        assert_eq!(view.panorama_of(ImageId(3)), None);
        assert_eq!(view.frame(ImageId(2)), Some(&frame(2)));
        assert_eq!(view.frame(ImageId(4)), Some(&frame(4)));
        assert_eq!(view.frame(ImageId(9)), None);
        let row = &view.panoramas[0];
        assert!(row.contains_all(&ids(&[2, 1])));
        assert!(row.contains_all(&[]));
        assert!(!row.contains_all(&ids(&[1, 3])));
    }
}
