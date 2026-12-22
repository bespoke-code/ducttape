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

    /// What dropping `dragged` on `target` does, or `None` when the drop
    /// changes nothing.
    pub fn drop_effect(&self, target: DropTarget, dragged: &[ImageId]) -> Option<DropEffect> {
        if dragged.is_empty() {
            return None;
        }
        match target {
            DropTarget::Single(id) | DropTarget::FrameIn(id, _) if dragged.contains(&id) => None,
            DropTarget::Single(id) => {
                let mut frames = Vec::with_capacity(dragged.len() + 1);
                frames.push(id);
                frames.extend_from_slice(dragged);
                Some(DropEffect::NewPanorama(frames))
            }
            DropTarget::FrameIn(_, id) | DropTarget::Panorama(id) => {
                let row = self.panorama(id)?;
                (!row.contains_all(dragged))
                    .then(|| DropEffect::AddToPanorama(dragged.to_vec(), id))
            }
            DropTarget::Singles => {
                let frames: Vec<ImageId> = dragged
                    .iter()
                    .copied()
                    .filter(|id| self.panorama_of(*id).is_some())
                    .collect();
                (!frames.is_empty()).then_some(DropEffect::MakeSingle(frames))
            }
        }
    }
}

/// Where the user drops frames in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// A single photo.
    Single(ImageId),
    /// A frame of a panorama.
    FrameIn(ImageId, PanoramaId),
    /// The row of a panorama.
    Panorama(PanoramaId),
    /// The single photos section.
    Singles,
}

/// What a drop does with the dragged frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropEffect {
    /// The target photo, then the dragged frames, become a new panorama.
    NewPanorama(Vec<ImageId>),
    AddToPanorama(Vec<ImageId>, PanoramaId),
    /// The dragged frames that are in a panorama become single photos.
    MakeSingle(Vec<ImageId>),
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

    fn frame(id: u64) -> FrameRow {
        FrameRow {
            id: ImageId(id),
            number: id as usize,
            file_name: format!("scan_{id}.tif"),
            monochrome: false,
        }
    }

    fn view() -> RollView {
        RollView {
            name: "Roll 12".to_owned(),
            panoramas: vec![PanoramaRow {
                id: PanoramaId(1),
                name: "FSC_001".to_owned(),
                named: false,
                frames: vec![frame(1), frame(2)],
                state: StitchState::NotStitched,
            }],
            singles: vec![frame(3), frame(4)],
        }
    }

    fn ids(values: &[u64]) -> Vec<ImageId> {
        values.iter().map(|v| ImageId(*v)).collect()
    }

    #[test]
    fn rows_are_found_by_frame_and_panorama() {
        let view = view();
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

    #[test]
    fn drop_on_single_photo_makes_new_panorama_with_target_first() {
        assert_eq!(
            view().drop_effect(DropTarget::Single(ImageId(3)), &ids(&[4, 1])),
            Some(DropEffect::NewPanorama(ids(&[3, 4, 1])))
        );
    }

    #[test]
    fn drop_on_itself_does_nothing() {
        assert_eq!(
            view().drop_effect(DropTarget::Single(ImageId(3)), &ids(&[4, 3])),
            None
        );
        assert_eq!(
            view().drop_effect(
                DropTarget::FrameIn(ImageId(1), PanoramaId(1)),
                &ids(&[3, 1])
            ),
            None
        );
    }

    #[test]
    fn drop_on_panorama_or_its_frame_adds_to_it() {
        let expected = Some(DropEffect::AddToPanorama(ids(&[3, 1]), PanoramaId(1)));
        assert_eq!(
            view().drop_effect(DropTarget::Panorama(PanoramaId(1)), &ids(&[3, 1])),
            expected
        );
        assert_eq!(
            view().drop_effect(
                DropTarget::FrameIn(ImageId(2), PanoramaId(1)),
                &ids(&[3, 1])
            ),
            expected
        );
    }

    #[test]
    fn drop_on_own_or_unknown_panorama_does_nothing() {
        assert_eq!(
            view().drop_effect(DropTarget::Panorama(PanoramaId(1)), &ids(&[1, 2])),
            None
        );
        assert_eq!(
            view().drop_effect(DropTarget::Panorama(PanoramaId(7)), &ids(&[3])),
            None
        );
        assert_eq!(
            view().drop_effect(DropTarget::FrameIn(ImageId(2), PanoramaId(7)), &ids(&[3])),
            None
        );
    }

    #[test]
    fn drop_on_single_photos_takes_only_panorama_frames_out() {
        assert_eq!(
            view().drop_effect(DropTarget::Singles, &ids(&[2, 3, 1])),
            Some(DropEffect::MakeSingle(ids(&[2, 1])))
        );
        assert_eq!(view().drop_effect(DropTarget::Singles, &ids(&[3])), None);
    }

    #[test]
    fn empty_drag_does_nothing() {
        for target in [
            DropTarget::Single(ImageId(3)),
            DropTarget::FrameIn(ImageId(2), PanoramaId(1)),
            DropTarget::Panorama(PanoramaId(1)),
            DropTarget::Singles,
        ] {
            assert_eq!(view().drop_effect(target, &[]), None);
        }
    }
}
