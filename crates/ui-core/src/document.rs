//! The roll with everything the user made of it: what undo brings back.

use std::collections::HashMap;
use std::sync::Arc;

use stitch_domain::{Homography, ImageId, Panorama, PanoramaId, RgbaImage, Roll, RollItem, Scan};

use crate::photo::{Gear, Photo, Stitch, StitchedPanorama};

/// Frames and stitched panoramas are shared between clones; no pixels are
/// copied.
#[derive(Clone, Debug, Default)]
pub(crate) struct Document {
    pub(crate) roll: Roll,
    /// Of every frame, and of each panorama that was stitched or changed.
    pub(crate) photos: HashMap<RollItem, Photo>,
    pub(crate) stitches: HashMap<PanoramaId, Stitch>,
    /// Rough placements relative to the reference frame of their panorama.
    pub(crate) manual: HashMap<ImageId, Homography>,
    /// Fills in the frames that are added next.
    pub(crate) gear: Gear,
}

impl Document {
    /// The edits and metadata of a photo. A panorama that nobody changed or
    /// stitched yet looks like its first frame.
    pub(crate) fn photo(&self, photo: RollItem) -> Photo {
        if let Some(photo) = self.photos.get(&photo) {
            return photo.clone();
        }
        match photo {
            RollItem::Panorama(id) => self.first_look(id),
            RollItem::Single(_) => Photo::default(),
        }
    }

    /// The first frame of a panorama without its geometry, which fits only
    /// the pixels of that frame.
    pub(crate) fn first_look(&self, id: PanoramaId) -> Photo {
        let frames = self.roll.panorama(id).map(Panorama::frames);
        let Some(first) = frames.and_then(|frames| frames.first()) else {
            return Photo::default();
        };
        let mut look = self.photo((*first).into());
        look.edits.crop = None;
        look.edits.rotation = 0.0;
        look
    }

    pub(crate) fn result_of(&self, id: PanoramaId) -> Option<&StitchedPanorama> {
        self.stitches
            .get(&id)
            .and_then(|stitch| stitch.result.as_ref())
    }

    /// The full-resolution scan of a photo and its thumbnail. `None` for a
    /// panorama that is not stitched.
    pub(crate) fn picture(&self, photo: RollItem) -> Option<(&Scan, &Arc<RgbaImage>)> {
        match photo {
            RollItem::Panorama(id) => self
                .result_of(id)
                .map(|result| (&result.scan, &result.thumbnail)),
            RollItem::Single(id) => self
                .roll
                .get(id)
                .map(|frame| (&frame.scan, &frame.thumbnail)),
        }
    }

    /// Full pixel size of a photo before the rotation.
    pub(crate) fn photo_size(&self, photo: RollItem) -> Option<(u32, u32)> {
        self.picture(photo)
            .map(|(scan, _)| (scan.width(), scan.height()))
    }

    /// The name of a panorama, or the file name of a frame.
    pub(crate) fn photo_name(&self, photo: RollItem) -> Option<String> {
        match photo {
            RollItem::Panorama(id) => self.roll.panorama_name(id),
            RollItem::Single(id) => self.roll.get(id).map(|frame| frame.name.clone()),
        }
    }

    /// Changes every photo that has a picture: frames and stitched
    /// panoramas. Returns true when one is different then.
    pub(crate) fn change_all(&mut self, change: impl Fn(&mut Photo)) -> bool {
        let mut changed = false;
        for (id, photo) in &mut self.photos {
            let stitched = |id| self.stitches.get(&id).is_some_and(|it| it.result.is_some());
            if matches!(*id, RollItem::Panorama(id) if !stitched(id)) {
                continue;
            }
            let before = photo.clone();
            change(photo);
            changed |= *photo != before;
        }
        changed
    }

    /// Drops the stitched results of the panoramas `changed`, what belongs to
    /// photos that are gone since `before`, and the rough placements whose
    /// reference frame changed.
    pub(crate) fn follow_roll(&mut self, before: &Roll, changed: &[PanoramaId]) {
        for id in changed {
            if let Some(stitch) = self.stitches.get_mut(id) {
                stitch.invalidate();
            }
        }
        let roll = &self.roll;
        self.photos.retain(|photo, _| roll.has(*photo));
        self.stitches.retain(|id, _| roll.panorama(*id).is_some());
        self.drop_stale_placements(before);
    }

    /// Drops the rough placements whose reference frame is another one than
    /// in `before`.
    fn drop_stale_placements(&mut self, before: &Roll) {
        let (before, after) = (references(before), references(&self.roll));
        self.manual.retain(|frame, _| {
            after
                .get(frame)
                .is_some_and(|reference| before.get(frame) == Some(reference))
        });
    }

    /// Empties the roll. The camera and the lens stay for the next one.
    pub(crate) fn clear(&mut self) {
        let mut roll = std::mem::take(&mut self.roll);
        roll.clear();
        *self = Self {
            roll,
            gear: std::mem::take(&mut self.gear),
            ..Self::default()
        };
    }

    /// Goes to another state of this roll. IDs given since then are not given
    /// again.
    pub(crate) fn restore(&mut self, state: Self) {
        let mut roll = std::mem::take(&mut self.roll);
        roll.restore(state.roll);
        *self = Self { roll, ..state };
    }

    /// The state without workers: none comes back for a panorama of an
    /// earlier state.
    pub(crate) fn at_rest(&self) -> Self {
        let mut state = self.clone();
        state.stitches.values_mut().for_each(Stitch::stop);
        state
    }

    /// True when undo has nothing to do between the two.
    pub(crate) fn same_content(&self, other: &Self) -> bool {
        // Every field has its place here, so the compiler asks about a new one.
        let Self {
            roll,
            photos,
            stitches: _,
            manual,
            gear: _,
        } = self;
        roll.same_content(&other.roll)
            && *photos == other.photos
            && *manual == other.manual
            && self.same_stitches(other)
    }

    pub(crate) fn same_stitches(&self, other: &Self) -> bool {
        self.stitches
            .keys()
            .chain(other.stitches.keys())
            .all(|id| same_result(self.stitches.get(id), other.stitches.get(id)))
    }

    /// True when `photo` is in this state too and shows the same picture as
    /// in `now`. Then only the user changes it.
    fn has_picture(&self, photo: RollItem, now: &Self) -> bool {
        self.roll.has(photo)
            && match photo {
                RollItem::Panorama(id) => {
                    same_result(self.stitches.get(&id), now.stitches.get(&id))
                }
                RollItem::Single(_) => true,
            }
    }

    /// True when the user changed a photo that `before` has. Work in the
    /// background only adds photos and replaces stitched results.
    pub(crate) fn is_edited(&self, before: &Self) -> bool {
        let changed = |(id, now): (&RollItem, &Photo)| {
            before.has_picture(*id, self) && Some(now) != before.photos.get(id)
        };
        self.photos.iter().any(changed)
            || before.roll.panoramas().iter().any(|panorama| {
                self.roll
                    .panorama(panorama.id())
                    .is_some_and(|now| now.name() != panorama.name())
            })
    }

    /// This state, but with the photos of `before` as they were then: what
    /// the work in the background did, without what the user did meanwhile.
    pub(crate) fn without_edits_since(&self, before: &Self) -> Self {
        let mut state = self.at_rest();
        state.photos.retain(|id, photo| {
            if !before.has_picture(*id, self) {
                return true;
            }
            let then = before.photos.get(id);
            then.map(|then| photo.clone_from(then)).is_some()
        });
        state.manual.clone_from(&before.manual);
        state.drop_stale_placements(&before.roll);
        state.gear.clone_from(&before.gear);
        for panorama in before.roll.panoramas() {
            let name = panorama.name().unwrap_or_default();
            // Fails only for a panorama that is gone, which needs no name.
            let _ = state.roll.list_mut().rename_panorama(panorama.id(), name);
        }
        state
    }
}

/// Clones of one result share its thumbnail. Without a stitch there is none.
fn same_result(a: Option<&Stitch>, b: Option<&Stitch>) -> bool {
    let thumbnail = |stitch: Option<&Stitch>| {
        let result = stitch?.result.as_ref()?;
        Some(Arc::as_ptr(&result.thumbnail))
    };
    thumbnail(a) == thumbnail(b)
}

/// The frame that the rough placement of each frame is relative to: the first
/// frame of its panorama, or of the roll while it has no panorama.
pub(crate) fn references(roll: &Roll) -> HashMap<ImageId, ImageId> {
    let panoramas = roll.panoramas().iter().map(|it| it.frames().to_vec());
    let mut groups: Vec<Vec<ImageId>> = panoramas.collect();
    if groups.is_empty() {
        groups.push(roll.images().iter().map(|image| image.id).collect());
    }
    groups
        .iter()
        .flat_map(|frames| frames.iter().map(|id| (*id, frames[0])))
        .collect()
}
