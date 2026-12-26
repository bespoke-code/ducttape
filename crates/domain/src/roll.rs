//! Roll aggregate: the frames of one film roll, grouped into panoramas or kept
//! as single photos.

use std::path::Path;
use std::sync::Arc;

use crate::error::{CoreError, CoreResult};
use crate::ids::{ImageId, PanoramaId};
use crate::image::RgbaImage;
use crate::metadata::PhotoMetadata;
use crate::naming::{self, UNTITLED_ROLL};
use crate::ports::LoadedImage;
use crate::roll_list::{Panorama, RollItem, RollList};
use crate::scan::Scan;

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

/// One film roll: its frames in import order, numbered from 1, grouped into
/// panoramas or kept as single photos. The user orders the list of panoramas
/// and single photos; that does not change the frame numbers.
#[derive(Clone, Debug)]
pub struct Roll {
    name: String,
    frames: Vec<SourceImage>,
    list: RollList,
    next_id: u64,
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
            list: RollList::new(Vec::new()),
            next_id: 1,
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
        self.list.push(id);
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
        self.list.remove(id);
        Ok(self.frames.remove(index))
    }

    /// Empties the roll and gives it the untitled name.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.list.clear();
        self.name = UNTITLED_ROLL.to_owned();
    }

    /// True when both have the same name, frames, panoramas and list order.
    pub fn same_content(&self, other: &Self) -> bool {
        self.name == other.name
            && self.list.same_content(&other.list)
            && self
                .frames
                .iter()
                .map(|image| image.id)
                .eq(other.frames.iter().map(|image| image.id))
    }

    /// Goes back to an earlier or later state of this roll. IDs given since
    /// then are not given again.
    pub fn restore(&mut self, state: Self) {
        self.list.restore(state.list);
        self.name = state.name;
        self.frames = state.frames;
        self.next_id = self.next_id.max(state.next_id);
    }

    pub fn list(&self) -> &RollList {
        &self.list
    }

    /// Groups, names and orders the frames.
    pub fn list_mut(&mut self) -> &mut RollList {
        &mut self.list
    }

    /// True when the frame or the panorama is in the roll.
    pub fn has(&self, photo: RollItem) -> bool {
        match photo {
            RollItem::Panorama(id) => self.panorama(id).is_some(),
            RollItem::Single(id) => self.get(id).is_some(),
        }
    }

    /// Panoramas in list order.
    pub fn panoramas(&self) -> &[Panorama] {
        self.list.panoramas()
    }

    pub fn panorama(&self, id: PanoramaId) -> Option<&Panorama> {
        self.list.panorama(id)
    }

    /// The panorama a frame belongs to.
    pub fn panorama_of(&self, frame: ImageId) -> Option<PanoramaId> {
        self.list.panorama_of(frame)
    }

    /// The user's name of a panorama, or `FSC_` and its rank.
    pub fn panorama_name(&self, id: PanoramaId) -> Option<String> {
        let panorama = self.panorama(id)?;
        Some(match panorama.name() {
            Some(name) => name.to_owned(),
            None => naming::default_name(self.list.rank(RollItem::Panorama(id))?),
        })
    }

    /// Export file name of every roll item, in list order.
    pub fn file_names(&self, extension: &str) -> Vec<(RollItem, String)> {
        self.list
            .items()
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let name = match item {
                    RollItem::Panorama(id) => self.panorama(id).and_then(Panorama::name),
                    RollItem::Single(_) => None,
                };
                let stem = naming::file_stem(index + 1, name);
                (item, format!("{stem}.{extension}"))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(name: &str) -> LoadedFrame {
        LoadedFrame {
            locator: ImageLocator::new(name),
            name: name.to_owned(),
            thumbnail: RgbaImage::from_fn(4, 4, |_, _| [0, 0, 0, 255]),
            scan: Scan::decoded(RgbaImage::from_fn(8, 8, |_, _| [0, 0, 0, 255])),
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
        assert_eq!(roll.list().singles(), ids);
    }

    #[test]
    fn moved_items_change_the_names_but_not_the_frame_numbers() {
        use RollItem::{Panorama, Single};
        let (mut roll, ids) = roll_of(6);
        let (a, _) = roll.list_mut().group(&ids[0..2]).unwrap();
        let (b, _) = roll.list_mut().group(&ids[3..5]).unwrap();
        roll.list_mut().rename_panorama(b, "Harbor").unwrap();
        roll.list_mut().move_panorama(b, Some(Panorama(a))).unwrap();
        roll.list_mut()
            .move_singles(&[ids[5]], Some(Panorama(a)))
            .unwrap();
        let names = roll.file_names("jpg");
        assert_eq!(
            names,
            [
                (Panorama(b), "FSC_001_Harbor.jpg".to_owned()),
                (Single(ids[5]), "FSC_002.jpg".to_owned()),
                (Panorama(a), "FSC_003.jpg".to_owned()),
                (Single(ids[2]), "FSC_004.jpg".to_owned()),
            ]
        );
        assert_eq!(roll.panorama_name(a).as_deref(), Some("FSC_003"));
        assert_eq!(roll.panoramas()[0].id(), b);
        assert_eq!(roll.frame_number(ids[5]), Some(6));

        roll.list_mut().move_panorama(b, None).unwrap();
        assert_eq!(roll.list().rank(Panorama(b)), Some(4));
        let state = roll.clone();
        roll.list_mut().move_panorama(b, Some(Panorama(b))).unwrap();
        assert!(roll.same_content(&state));
        roll.list_mut()
            .move_panorama(b, Some(Single(ids[2])))
            .unwrap();
        assert!(!roll.same_content(&state));
    }

    #[test]
    fn file_names_keep_the_rank_of_unnamed_items() {
        let (mut roll, ids) = roll_of(7);
        let (a, _) = roll.list_mut().group(&[ids[0], ids[1]]).unwrap();
        roll.list_mut().group(&[ids[2], ids[3]]).unwrap();
        let (c, _) = roll.list_mut().group(&[ids[4], ids[5]]).unwrap();
        roll.list_mut().rename_panorama(a, "Lake at Dusk").unwrap();
        roll.list_mut().rename_panorama(c, "Harbor").unwrap();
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
        roll.list_mut().rename_panorama(a, " ").unwrap();
        assert_eq!(roll.panorama_name(a).as_deref(), Some("FSC_001"));
    }

    #[test]
    fn removing_a_frame_leaves_its_panorama_and_renumbers_later_frames() {
        let (mut roll, ids) = roll_of(3);
        let (p, _) = roll.list_mut().group(&[ids[0], ids[1]]).unwrap();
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
