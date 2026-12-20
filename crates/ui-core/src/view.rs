//! What the UI reads: rows of the roll, export entries and previews.

use std::sync::Arc;

use stitch_domain::{ImageId, PanoramaId, RgbaImage, RollItem, StitchStage};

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
    Busy {
        stage: StitchStage,
        fraction: Option<f32>,
        message: String,
    },
    Failed(String),
}

impl WorkbenchStatus {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Busy { .. } | Self::Loading { .. })
    }
}

/// Where a panorama is in the stitching process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StitchState {
    #[default]
    NotStitched,
    Queued,
    Stitching,
    Stitched,
    /// The message is for logs and the debug view only.
    Failed(String),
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

/// The roll in list order: panoramas, then single photos.
#[derive(Clone, Debug, PartialEq)]
pub struct RollView {
    pub name: String,
    pub panoramas: Vec<PanoramaRow>,
    pub singles: Vec<FrameRow>,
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
