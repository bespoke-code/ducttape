//! The list of a roll: which frames form a panorama, which stay single
//! photos, and the order the user gives them.

use crate::error::{CoreError, CoreResult};
use crate::ids::{ImageId, PanoramaId};

/// Most frames stitched into one panorama.
pub const MAX_PANORAMA_FRAMES: usize = 16;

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

/// One entry of the roll in list order. Its position, counted from 1, is its
/// rank.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RollItem {
    Panorama(PanoramaId),
    Single(ImageId),
}

impl From<PanoramaId> for RollItem {
    fn from(id: PanoramaId) -> Self {
        Self::Panorama(id)
    }
}

impl From<ImageId> for RollItem {
    fn from(id: ImageId) -> Self {
        Self::Single(id)
    }
}

/// Panoramas and single photos in list order.
#[derive(Clone, Debug, PartialEq)]
pub struct RollList {
    /// Every frame in list order. The frames of a panorama stay together.
    order: Vec<ImageId>,
    /// In list order.
    panoramas: Vec<Panorama>,
    next_panorama: u64,
}

impl RollList {
    /// Frames as single photos, in the order they joined the roll.
    pub fn new(frames: Vec<ImageId>) -> Self {
        Self {
            order: frames,
            panoramas: Vec::new(),
            next_panorama: 1,
        }
    }

    /// Adds a new frame at the end as a single photo.
    pub(crate) fn push(&mut self, id: ImageId) {
        self.order.push(id);
    }

    /// Removes a frame, also from its panorama.
    pub(crate) fn remove(&mut self, id: ImageId) {
        self.detach(&[id]);
        self.order.retain(|frame| *frame != id);
        self.tidy();
    }

    pub(crate) fn clear(&mut self) {
        self.order.clear();
        self.panoramas.clear();
    }

    /// True when both have the same panoramas and order.
    pub fn same_content(&self, other: &Self) -> bool {
        self.panoramas == other.panoramas && self.order == other.order
    }

    /// Goes to another state of this list. IDs given since then are not
    /// given again.
    pub(crate) fn restore(&mut self, state: Self) {
        *self = Self {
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

    /// Frames that are not part of a panorama, in list order.
    pub fn singles(&self) -> Vec<ImageId> {
        self.order
            .iter()
            .copied()
            .filter(|id| self.panorama_of(*id).is_none())
            .collect()
    }

    /// Panoramas and single photos in list order.
    pub fn items(&self) -> Vec<RollItem> {
        let mut items: Vec<RollItem> = self.order.iter().map(|id| self.item_of(*id)).collect();
        items.dedup();
        items
    }

    /// The list entry that shows a frame.
    fn item_of(&self, frame: ImageId) -> RollItem {
        self.panorama_of(frame)
            .map_or(RollItem::Single(frame), RollItem::Panorama)
    }

    /// Rank of a roll item, counted from 1.
    pub fn rank(&self, item: RollItem) -> Option<usize> {
        self.items()
            .iter()
            .position(|candidate| *candidate == item)
            .map(|index| index + 1)
    }

    /// Groups frames into a new panorama, which takes the place of `frames[0]`
    /// in the list. Frames leave the panorama they were part of. Returns the
    /// new panorama and every other changed panorama.
    pub fn group(&mut self, frames: &[ImageId]) -> CoreResult<(PanoramaId, Vec<PanoramaId>)> {
        let place = frames.first().map(|id| self.item_of(*id));
        let frames = self.known(frames)?;
        if !(2..=MAX_PANORAMA_FRAMES).contains(&frames.len()) {
            return Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES,
            });
        }
        self.place(&frames, place);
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
        // The panorama keeps its place, also when the frames come from above.
        self.place(&moving, Some(RollItem::Panorama(target)));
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

    /// Moves a panorama before another list entry, or to the end of the list.
    pub fn move_panorama(&mut self, id: PanoramaId, before: Option<RollItem>) -> CoreResult<()> {
        self.ensure_item(before)?;
        let frames = self
            .panorama(id)
            .ok_or(CoreError::UnknownPanorama(id.0))?
            .frames
            .clone();
        self.place(&frames, before);
        self.tidy();
        Ok(())
    }

    /// Moves frames before a list entry, or to the end of the list, as single
    /// photos in their list order. Returns every panorama they left.
    pub fn move_singles(
        &mut self,
        frames: &[ImageId],
        before: Option<RollItem>,
    ) -> CoreResult<Vec<PanoramaId>> {
        self.ensure_item(before)?;
        let frames = self.known(frames)?;
        self.place(&frames, before);
        let changed = self.detach(&frames);
        self.tidy();
        Ok(changed)
    }

    fn ensure_item(&self, item: Option<RollItem>) -> CoreResult<()> {
        match item {
            Some(RollItem::Panorama(id)) if self.panorama(id).is_none() => {
                Err(CoreError::UnknownPanorama(id.0))
            }
            Some(RollItem::Single(id)) if !self.order.contains(&id) => {
                Err(CoreError::UnknownImage(id.0))
            }
            _ => Ok(()),
        }
    }

    /// Moves frames together in the list order, before an entry or to the
    /// end. An entry that moves itself keeps its place.
    fn place(&mut self, frames: &[ImageId], before: Option<RollItem>) {
        let end = before
            .and_then(|item| self.order.iter().position(|id| self.item_of(*id) == item))
            .unwrap_or(self.order.len());
        let stays = |id: &&ImageId| !frames.contains(id);
        let at = self.order[..end].iter().filter(stays).count();
        let (moving, mut order): (Vec<ImageId>, Vec<ImageId>) =
            self.order.iter().partition(|id| frames.contains(id));
        order.splice(at..at, moving);
        self.order = order;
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
    pub fn known(&self, frames: &[ImageId]) -> CoreResult<Vec<ImageId>> {
        if let Some(unknown) = frames.iter().find(|id| !self.order.contains(id)) {
            return Err(CoreError::UnknownImage(unknown.0));
        }
        let mut known = frames.to_vec();
        known.sort_unstable();
        known.dedup();
        Ok(known)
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

    /// Dissolves panoramas with fewer than two frames, keeps their frames in
    /// roll order and together in the list, and panoramas in list order.
    fn tidy(&mut self) {
        self.panoramas.retain(|panorama| panorama.frames.len() >= 2);
        for panorama in &mut self.panoramas {
            panorama.frames.sort_unstable();
        }
        let mut order = Vec::with_capacity(self.order.len());
        let mut sorted = Vec::with_capacity(self.panoramas.len());
        for id in &self.order {
            let owner = |panorama: &Panorama| panorama.frames.contains(id);
            if let Some(index) = self.panoramas.iter().position(owner) {
                let panorama = self.panoramas.remove(index);
                order.extend_from_slice(&panorama.frames);
                sorted.push(panorama);
            } else if !order.contains(id) {
                order.push(*id);
            }
        }
        self.order = order;
        self.panoramas = sorted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list_of(count: u64) -> (RollList, Vec<ImageId>) {
        let ids: Vec<ImageId> = (1..=count).map(ImageId).collect();
        (RollList::new(ids.clone()), ids)
    }

    #[test]
    fn a_list_has_no_frame_limit_but_a_panorama_has() {
        let (mut list, ids) = list_of(MAX_PANORAMA_FRAMES as u64 + 20);
        assert_eq!(
            list.group(&ids[..=MAX_PANORAMA_FRAMES]),
            Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES
            })
        );
        let (id, _) = list.group(&ids[..MAX_PANORAMA_FRAMES]).unwrap();
        assert_eq!(
            list.add_to_panorama(&ids[MAX_PANORAMA_FRAMES..=MAX_PANORAMA_FRAMES], id),
            Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES
            })
        );
    }

    #[test]
    fn grouping_moves_frames_and_dissolves_a_panorama_of_one() {
        let (mut list, ids) = list_of(5);
        let (first, _) = list.group(&[ids[1], ids[0]]).unwrap();
        assert_eq!(list.panorama(first).unwrap().frames(), &[ids[0], ids[1]]);
        let (second, changed) = list.group(&[ids[1], ids[2]]).unwrap();
        assert_eq!(changed, vec![first]);
        assert!(list.panorama(first).is_none());
        assert_eq!(list.panorama_of(ids[0]), None);
        assert_eq!(list.panorama_of(ids[2]), Some(second));
        assert!(list.group(&[ids[3]]).is_err());
    }

    #[test]
    fn frames_move_between_panoramas_and_back_to_singles() {
        let (mut list, ids) = list_of(6);
        let (a, _) = list.group(&[ids[0], ids[1], ids[2]]).unwrap();
        let (b, _) = list.group(&[ids[3], ids[4]]).unwrap();
        let changed = list.add_to_panorama(&[ids[2]], b).unwrap();
        assert_eq!(changed, vec![a, b]);
        assert_eq!(
            list.panorama(b).unwrap().frames(),
            &[ids[2], ids[3], ids[4]]
        );
        list.make_single(&[ids[1]]).unwrap();
        assert!(list.panorama(a).is_none());
        assert_eq!(list.singles(), vec![ids[0], ids[1], ids[5]]);
        list.ungroup(b).unwrap();
        assert!(list.panoramas().is_empty());
    }

    #[test]
    fn a_panorama_takes_the_place_of_its_first_frame() {
        let (mut list, ids) = list_of(6);
        let (late, _) = list.group(&[ids[3], ids[4]]).unwrap();
        let (early, _) = list.group(&[ids[0], ids[1]]).unwrap();
        assert_eq!(
            list.items(),
            vec![
                RollItem::Panorama(early),
                RollItem::Single(ids[2]),
                RollItem::Panorama(late),
                RollItem::Single(ids[5]),
            ]
        );
        assert_eq!(list.rank(RollItem::Panorama(late)), Some(3));
    }

    #[test]
    fn frames_grouped_with_a_photo_come_to_its_place() {
        let (mut list, ids) = list_of(4);
        let (p, _) = list.group(&[ids[2], ids[0]]).unwrap();
        assert_eq!(list.panorama(p).unwrap().frames(), [ids[0], ids[2]]);
        assert_eq!(
            list.items(),
            [
                RollItem::Single(ids[1]),
                RollItem::Panorama(p),
                RollItem::Single(ids[3]),
            ]
        );
    }

    #[test]
    fn frames_moved_out_of_a_panorama_land_at_the_place_as_single_photos() {
        use RollItem::{Panorama, Single};
        let (mut list, ids) = list_of(5);
        let (p, _) = list.group(&ids[0..4]).unwrap();
        // Frames keep their list order, whatever order they are given in.
        let changed = list
            .move_singles(&[ids[4], ids[1]], Some(Panorama(p)))
            .unwrap();
        assert_eq!(changed, [p]);
        assert_eq!(list.items(), [Single(ids[1]), Single(ids[4]), Panorama(p)]);
        // The panorama dissolves, and its last frame stays in its place.
        list.move_singles(&ids[2..4], None).unwrap();
        assert_eq!(
            list.items(),
            [ids[1], ids[4], ids[0], ids[2], ids[3]].map(Single)
        );
    }

    #[test]
    fn a_panorama_keeps_its_place_when_its_frames_change() {
        use RollItem::{Panorama, Single};
        let (mut list, ids) = list_of(6);
        let (p, _) = list.group(&ids[2..5]).unwrap();
        list.add_to_panorama(&[ids[0]], p).unwrap();
        assert_eq!(list.items(), [Single(ids[1]), Panorama(p), Single(ids[5])]);
        list.make_single(&[ids[3]]).unwrap();
        list.remove(ids[0]);
        assert_eq!(
            list.items(),
            [Single(ids[1]), Panorama(p), Single(ids[3]), Single(ids[5])]
        );
        list.ungroup(p).unwrap();
        assert_eq!(
            list.items(),
            [ids[1], ids[2], ids[4], ids[3], ids[5]].map(Single)
        );
    }

    #[test]
    fn moves_of_or_to_unknown_items_are_refused() {
        let (mut list, ids) = list_of(3);
        let (p, _) = list.group(&ids[0..2]).unwrap();
        let state = list.clone();
        let nowhere = RollItem::Panorama(PanoramaId(9));
        assert_eq!(
            list.move_panorama(PanoramaId(9), None),
            Err(CoreError::UnknownPanorama(9))
        );
        assert_eq!(
            list.move_panorama(p, Some(RollItem::Single(ImageId(99)))),
            Err(CoreError::UnknownImage(99))
        );
        assert_eq!(
            list.move_singles(&ids, Some(nowhere)),
            Err(CoreError::UnknownPanorama(9))
        );
        assert_eq!(
            list.move_singles(&[ImageId(99)], None),
            Err(CoreError::UnknownImage(99))
        );
        assert!(list.same_content(&state));
    }
}
