//! Roll aggregate: the frames of one film roll, grouped into panoramas or kept
//! as single photos.

use std::path::Path;
use std::sync::Arc;

use crate::error::{CoreError, CoreResult};
use crate::image::RgbaImage;
use crate::metadata::PhotoMetadata;
use crate::naming::{self, UNTITLED_ROLL};
use crate::ports::LoadedImage;
use crate::scan::Scan;

/// Most frames stitched into one panorama.
pub const MAX_PANORAMA_FRAMES: usize = 16;

/// Stable identifier of a frame inside a roll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ImageId(pub u64);

impl std::fmt::Display for ImageId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// A UI- and platform-neutral reference to an image.
///
/// Native builds use filesystem paths, the web build uses URLs and tests use
/// arbitrary keys. The domain only treats it as an opaque string.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageLocator(String);

impl ImageLocator {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A short name suitable for display in a list.
    pub fn display_name(&self) -> String {
        Path::new(&self.0)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.0.clone())
    }
}

impl From<&str> for ImageLocator {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for ImageLocator {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&std::path::Path> for ImageLocator {
    fn from(value: &std::path::Path) -> Self {
        Self::new(value.to_string_lossy())
    }
}

/// A scan of one frame of the roll.
#[derive(Clone, Debug)]
pub struct SourceImage {
    pub id: ImageId,
    pub name: String,
    pub locator: ImageLocator,
    pub scan: Scan,
    pub thumbnail: Arc<RgbaImage>,
    /// Encoder quality of the source when it is a JPEG.
    pub jpeg_quality: Option<u8>,
}

impl SourceImage {
    pub const fn width(&self) -> u32 {
        self.scan.width()
    }

    pub const fn height(&self) -> u32 {
        self.scan.height()
    }
}

/// A decoded frame, ready to join a roll.
#[derive(Clone, Debug)]
pub struct LoadedFrame {
    pub locator: ImageLocator,
    pub name: String,
    pub scan: Scan,
    pub thumbnail: RgbaImage,
    /// Descriptive metadata read from the file. The roll does not keep it.
    pub metadata: PhotoMetadata,
    pub jpeg_quality: Option<u8>,
}

impl LoadedFrame {
    /// The frame of `loaded` with `scan`, usually made from its image, in
    /// place of the decoded image.
    pub fn new(loaded: LoadedImage, scan: Scan) -> Self {
        Self {
            locator: loaded.locator,
            name: loaded.name,
            scan,
            thumbnail: loaded.thumbnail,
            metadata: loaded.metadata,
            jpeg_quality: loaded.jpeg_quality,
        }
    }
}

/// Stable identifier of a panorama inside a roll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PanoramaId(pub u64);

/// Frames of the roll that are stitched into one photo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panorama {
    id: PanoramaId,
    name: Option<String>,
    frames: Vec<ImageId>,
}

impl Panorama {
    pub fn id(&self) -> PanoramaId {
        self.id
    }

    /// The name the user gave, if any.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Frames in roll order. The first frame is the stitch reference.
    pub fn frames(&self) -> &[ImageId] {
        &self.frames
    }
}

/// One entry of the roll in list order: panoramas first, then single photos.
/// Its position, counted from 1, is its rank.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RollItem {
    Panorama(PanoramaId),
    Single(ImageId),
}

/// One film roll: its frames in import order, numbered from 1, grouped into
/// panoramas or kept as single photos.
#[derive(Clone, Debug)]
pub struct Roll {
    name: String,
    frames: Vec<SourceImage>,
    /// Sorted by their first frame, so the list follows the roll.
    panoramas: Vec<Panorama>,
    next_id: u64,
    next_panorama: u64,
}

impl Default for Roll {
    fn default() -> Self {
        Self::new()
    }
}

impl Roll {
    pub fn new() -> Self {
        Self {
            name: UNTITLED_ROLL.to_owned(),
            frames: Vec::new(),
            panoramas: Vec::new(),
            next_id: 1,
            next_panorama: 1,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Renames the roll. A blank name keeps the current one.
    pub fn rename(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            self.name = name.to_owned();
        }
    }

    /// Folder of the exported roll.
    pub fn folder_name(&self) -> String {
        naming::folder_name(&self.name)
    }

    pub fn images(&self) -> &[SourceImage] {
        &self.frames
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn get(&self, id: ImageId) -> Option<&SourceImage> {
        self.frames.iter().find(|image| image.id == id)
    }

    pub fn position(&self, id: ImageId) -> Option<usize> {
        self.frames.iter().position(|image| image.id == id)
    }

    /// Frame number, counted from 1 in import order.
    pub fn frame_number(&self, id: ImageId) -> Option<usize> {
        self.position(id).map(|index| index + 1)
    }

    /// Adds a scanned frame at the end of the roll as a single photo.
    pub fn add_loaded(&mut self, loaded: LoadedFrame) -> ImageId {
        let id = ImageId(self.next_id);
        self.next_id += 1;
        self.frames.push(SourceImage {
            id,
            name: loaded.name,
            locator: loaded.locator,
            scan: loaded.scan,
            thumbnail: Arc::new(loaded.thumbnail),
            jpeg_quality: loaded.jpeg_quality,
        });
        id
    }

    /// Removes a frame from the roll and from its panorama.
    pub fn remove(&mut self, id: ImageId) -> CoreResult<SourceImage> {
        let index = self.position(id).ok_or(CoreError::UnknownImage(id.0))?;
        self.detach(&[id]);
        self.tidy();
        Ok(self.frames.remove(index))
    }

    /// Empties the roll and gives it the untitled name.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.panoramas.clear();
        self.name = UNTITLED_ROLL.to_owned();
    }

    /// True when both have the same name, frames and panoramas.
    pub fn same_content(&self, other: &Self) -> bool {
        self.name == other.name
            && self.panoramas == other.panoramas
            && self
                .frames
                .iter()
                .map(|image| image.id)
                .eq(other.frames.iter().map(|image| image.id))
    }

    /// Goes back to an earlier or later state of this roll. IDs given since
    /// then are not given again.
    pub fn restore(&mut self, state: Self) {
        *self = Self {
            next_id: self.next_id.max(state.next_id),
            next_panorama: self.next_panorama.max(state.next_panorama),
            ..state
        };
    }

    /// Panoramas in list order.
    pub fn panoramas(&self) -> &[Panorama] {
        &self.panoramas
    }

    pub fn panorama(&self, id: PanoramaId) -> Option<&Panorama> {
        self.panoramas.iter().find(|panorama| panorama.id == id)
    }

    /// The panorama a frame belongs to.
    pub fn panorama_of(&self, frame: ImageId) -> Option<PanoramaId> {
        self.panoramas
            .iter()
            .find(|panorama| panorama.frames.contains(&frame))
            .map(|panorama| panorama.id)
    }

    /// Frames that are not part of a panorama, in roll order.
    pub fn singles(&self) -> Vec<ImageId> {
        self.frames
            .iter()
            .map(|image| image.id)
            .filter(|id| self.panorama_of(*id).is_none())
            .collect()
    }

    /// Panoramas, then single photos.
    pub fn items(&self) -> Vec<RollItem> {
        self.panoramas
            .iter()
            .map(|panorama| RollItem::Panorama(panorama.id))
            .chain(self.singles().into_iter().map(RollItem::Single))
            .collect()
    }

    /// Rank of a roll item, counted from 1.
    pub fn rank(&self, item: RollItem) -> Option<usize> {
        self.items()
            .iter()
            .position(|candidate| *candidate == item)
            .map(|index| index + 1)
    }

    /// The user's name of a panorama, or `FSC_` and its rank.
    pub fn panorama_name(&self, id: PanoramaId) -> Option<String> {
        let panorama = self.panorama(id)?;
        Some(match &panorama.name {
            Some(name) => name.clone(),
            None => naming::default_name(self.rank(RollItem::Panorama(id))?),
        })
    }

    /// Export file name of every roll item, in list order.
    pub fn file_names(&self, extension: &str) -> Vec<(RollItem, String)> {
        self.items()
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let name = match item {
                    RollItem::Panorama(id) => self.panorama(id).and_then(|p| p.name.clone()),
                    RollItem::Single(_) => None,
                };
                let stem = naming::file_stem(index + 1, name.as_deref());
                (item, format!("{stem}.{extension}"))
            })
            .collect()
    }

    /// Groups frames into a new panorama. Frames leave the panorama they were
    /// part of. Returns the new panorama and every other changed panorama.
    pub fn group(&mut self, frames: &[ImageId]) -> CoreResult<(PanoramaId, Vec<PanoramaId>)> {
        let frames = self.known(frames)?;
        if !(2..=MAX_PANORAMA_FRAMES).contains(&frames.len()) {
            return Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES,
            });
        }
        let changed = self.detach(&frames);
        let id = PanoramaId(self.next_panorama);
        self.next_panorama += 1;
        self.panoramas.push(Panorama {
            id,
            name: None,
            frames,
        });
        self.tidy();
        Ok((id, changed))
    }

    /// Adds frames to a panorama; they leave the panorama they were part of.
    /// Returns every changed panorama.
    pub fn add_to_panorama(
        &mut self,
        frames: &[ImageId],
        target: PanoramaId,
    ) -> CoreResult<Vec<PanoramaId>> {
        let current = self
            .panorama(target)
            .ok_or(CoreError::UnknownPanorama(target.0))?
            .frames
            .clone();
        let moving: Vec<ImageId> = self
            .known(frames)?
            .into_iter()
            .filter(|frame| !current.contains(frame))
            .collect();
        if moving.is_empty() {
            return Ok(Vec::new());
        }
        if current.len() + moving.len() > MAX_PANORAMA_FRAMES {
            return Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES,
            });
        }
        let mut changed = self.detach(&moving);
        if let Some(panorama) = self.panoramas.iter_mut().find(|p| p.id == target) {
            panorama.frames.extend(moving);
        }
        changed.push(target);
        self.tidy();
        Ok(changed)
    }

    /// Takes frames out of their panoramas, so they become single photos.
    /// A panorama left with one frame turns into a single photo too.
    pub fn make_single(&mut self, frames: &[ImageId]) -> CoreResult<Vec<PanoramaId>> {
        let frames = self.known(frames)?;
        let changed = self.detach(&frames);
        self.tidy();
        Ok(changed)
    }

    /// Turns every frame of a panorama into a single photo.
    pub fn ungroup(&mut self, id: PanoramaId) -> CoreResult<()> {
        let frames = self
            .panorama(id)
            .ok_or(CoreError::UnknownPanorama(id.0))?
            .frames
            .clone();
        self.make_single(&frames).map(|_| ())
    }

    /// Names a panorama. A blank name brings back its default name.
    pub fn rename_panorama(&mut self, id: PanoramaId, name: &str) -> CoreResult<()> {
        let panorama = self
            .panoramas
            .iter_mut()
            .find(|panorama| panorama.id == id)
            .ok_or(CoreError::UnknownPanorama(id.0))?;
        let name = name.trim();
        panorama.name = (!name.is_empty()).then(|| name.to_owned());
        Ok(())
    }

    /// Known frames in roll order, without duplicates.
    fn known(&self, frames: &[ImageId]) -> CoreResult<Vec<ImageId>> {
        if let Some(unknown) = frames.iter().find(|id| self.get(**id).is_none()) {
            return Err(CoreError::UnknownImage(unknown.0));
        }
        Ok(self
            .frames
            .iter()
            .map(|image| image.id)
            .filter(|id| frames.contains(id))
            .collect())
    }

    /// Removes frames from their panoramas and returns the changed ones.
    fn detach(&mut self, frames: &[ImageId]) -> Vec<PanoramaId> {
        let mut changed = Vec::new();
        for panorama in &mut self.panoramas {
            let before = panorama.frames.len();
            panorama.frames.retain(|frame| !frames.contains(frame));
            if panorama.frames.len() != before {
                changed.push(panorama.id);
            }
        }
        changed
    }

    /// Dissolves panoramas with fewer than two frames and keeps frames and
    /// panoramas in roll order.
    fn tidy(&mut self) {
        self.panoramas.retain(|panorama| panorama.frames.len() >= 2);
        let order: Vec<ImageId> = self.frames.iter().map(|image| image.id).collect();
        let position = |id: &ImageId| order.iter().position(|o| o == id).unwrap_or(usize::MAX);
        for panorama in &mut self.panoramas {
            panorama.frames.sort_by_key(position);
        }
        self.panoramas
            .sort_by_key(|panorama| panorama.frames.first().map(position).unwrap_or(usize::MAX));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(name: &str) -> LoadedFrame {
        LoadedFrame {
            locator: ImageLocator::new(name),
            name: name.to_owned(),
            thumbnail: RgbaImage::filled(4, 4, [0, 0, 0, 255]),
            scan: Scan::decoded(RgbaImage::filled(8, 8, [0, 0, 0, 255])),
            metadata: PhotoMetadata::default(),
            jpeg_quality: None,
        }
    }

    fn roll_of(count: usize) -> (Roll, Vec<ImageId>) {
        let mut roll = Roll::new();
        let ids = (0..count)
            .map(|i| roll.add_loaded(loaded(&format!("{i}"))))
            .collect();
        (roll, ids)
    }

    #[test]
    fn frames_are_numbered_from_one_in_import_order() {
        let (roll, ids) = roll_of(3);
        assert_eq!(roll.frame_number(ids[0]), Some(1));
        assert_eq!(roll.frame_number(ids[2]), Some(3));
        assert_eq!(roll.singles(), ids);
    }

    #[test]
    fn a_roll_has_no_frame_limit_but_a_panorama_has() {
        let (mut roll, ids) = roll_of(MAX_PANORAMA_FRAMES + 20);
        assert_eq!(roll.len(), MAX_PANORAMA_FRAMES + 20);
        assert_eq!(
            roll.group(&ids[..=MAX_PANORAMA_FRAMES]),
            Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES
            })
        );
        let (id, _) = roll.group(&ids[..MAX_PANORAMA_FRAMES]).unwrap();
        assert_eq!(
            roll.add_to_panorama(&ids[MAX_PANORAMA_FRAMES..=MAX_PANORAMA_FRAMES], id),
            Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES
            })
        );
    }

    #[test]
    fn grouping_moves_frames_and_dissolves_a_panorama_of_one() {
        let (mut roll, ids) = roll_of(5);
        let (first, _) = roll.group(&[ids[1], ids[0]]).unwrap();
        assert_eq!(roll.panorama(first).unwrap().frames(), &[ids[0], ids[1]]);
        let (second, changed) = roll.group(&[ids[1], ids[2]]).unwrap();
        assert_eq!(changed, vec![first]);
        assert!(roll.panorama(first).is_none());
        assert_eq!(roll.panorama_of(ids[0]), None);
        assert_eq!(roll.panorama_of(ids[2]), Some(second));
        assert!(roll.group(&[ids[3]]).is_err());
    }

    #[test]
    fn frames_move_between_panoramas_and_back_to_singles() {
        let (mut roll, ids) = roll_of(6);
        let (a, _) = roll.group(&[ids[0], ids[1], ids[2]]).unwrap();
        let (b, _) = roll.group(&[ids[3], ids[4]]).unwrap();
        let changed = roll.add_to_panorama(&[ids[2]], b).unwrap();
        assert_eq!(changed, vec![a, b]);
        assert_eq!(
            roll.panorama(b).unwrap().frames(),
            &[ids[2], ids[3], ids[4]]
        );
        roll.make_single(&[ids[1]]).unwrap();
        assert!(roll.panorama(a).is_none());
        assert_eq!(roll.singles(), vec![ids[0], ids[1], ids[5]]);
        roll.ungroup(b).unwrap();
        assert!(roll.panoramas().is_empty());
    }

    #[test]
    fn panoramas_follow_the_roll_order_and_rank_before_singles() {
        let (mut roll, ids) = roll_of(6);
        let (late, _) = roll.group(&[ids[3], ids[4]]).unwrap();
        let (early, _) = roll.group(&[ids[0], ids[1]]).unwrap();
        assert_eq!(
            roll.items(),
            vec![
                RollItem::Panorama(early),
                RollItem::Panorama(late),
                RollItem::Single(ids[2]),
                RollItem::Single(ids[5]),
            ]
        );
        assert_eq!(roll.panorama_name(late).as_deref(), Some("FSC_002"));
    }

    #[test]
    fn file_names_keep_the_rank_of_unnamed_items() {
        let (mut roll, ids) = roll_of(7);
        let (a, _) = roll.group(&[ids[0], ids[1]]).unwrap();
        roll.group(&[ids[2], ids[3]]).unwrap();
        let (c, _) = roll.group(&[ids[4], ids[5]]).unwrap();
        roll.rename_panorama(a, "Lake at Dusk").unwrap();
        roll.rename_panorama(c, "Harbor").unwrap();
        let names: Vec<String> = roll.file_names("jpg").into_iter().map(|(_, n)| n).collect();
        assert_eq!(
            names,
            [
                "FSC_001_Lake_at_Dusk.jpg",
                "FSC_002.jpg",
                "FSC_003_Harbor.jpg",
                "FSC_004.jpg"
            ]
        );
        roll.rename_panorama(a, " ").unwrap();
        assert_eq!(roll.panorama_name(a).as_deref(), Some("FSC_001"));
    }

    #[test]
    fn removing_a_frame_leaves_its_panorama_and_renumbers_later_frames() {
        let (mut roll, ids) = roll_of(3);
        let (p, _) = roll.group(&[ids[0], ids[1]]).unwrap();
        roll.remove(ids[0]).unwrap();
        assert!(roll.panorama(p).is_none());
        assert_eq!(roll.frame_number(ids[2]), Some(2));
    }

    #[test]
    fn the_roll_has_a_name_and_a_folder() {
        let mut roll = Roll::new();
        assert_eq!(roll.name(), UNTITLED_ROLL);
        roll.rename("  ");
        assert_eq!(roll.name(), UNTITLED_ROLL);
        roll.rename("Portra / Iceland");
        assert_eq!(roll.folder_name(), "Portra Iceland");
        roll.clear();
        assert_eq!(roll.name(), UNTITLED_ROLL);
    }

    #[test]
    fn unknown_image_is_reported() {
        let mut roll = Roll::new();
        assert!(matches!(
            roll.remove(ImageId(99)),
            Err(CoreError::UnknownImage(99))
        ));
    }
}
