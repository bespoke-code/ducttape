//! What a drag in the sidebar does: it groups frames, adds them to a
//! panorama, or changes the order of the list.

use stitch_domain::{CoreResult, ImageId, PanoramaId, RollItem};

use crate::view::RollView;
use crate::workbench::Workbench;

/// What the user drags in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dragged {
    Frames(Vec<ImageId>),
    Panorama(PanoramaId),
}

/// Where the user drops frames or a panorama in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// A single photo.
    Single(ImageId),
    /// A frame of a panorama.
    FrameIn(ImageId, PanoramaId),
    /// The row of a panorama.
    Panorama(PanoramaId),
    /// The gap above a list entry, or the end of the list.
    Before(Option<RollItem>),
}

/// What a drop does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropEffect {
    /// The target photo, then the dragged frames, become a new panorama.
    NewPanorama(Vec<ImageId>),
    AddToPanorama(Vec<ImageId>, PanoramaId),
    /// The list order changes. Dragged frames become single photos.
    Move(Dragged, Option<RollItem>),
}

impl RollView {
    /// What dropping `dragged` on `target` does, or `None` when the drop
    /// changes nothing.
    pub fn drop_effect(&self, target: DropTarget, dragged: &Dragged) -> Option<DropEffect> {
        match (target, dragged) {
            (DropTarget::Before(before), _) => {
                let mut list = self.list.clone();
                let moved = match dragged {
                    Dragged::Frames(frames) => list.move_singles(frames, before).map(drop),
                    Dragged::Panorama(id) => list.move_panorama(*id, before),
                };
                let changes = moved.is_ok() && !list.same_content(&self.list);
                changes.then(|| DropEffect::Move(dragged.clone(), before))
            }
            (_, Dragged::Panorama(_)) => None,
            (_, Dragged::Frames(frames)) if frames.is_empty() => None,
            (DropTarget::Single(id) | DropTarget::FrameIn(id, _), Dragged::Frames(frames))
                if frames.contains(&id) =>
            {
                None
            }
            (DropTarget::Single(id), Dragged::Frames(frames)) => {
                Some(DropEffect::NewPanorama([&[id], frames.as_slice()].concat()))
            }
            (DropTarget::FrameIn(_, id) | DropTarget::Panorama(id), Dragged::Frames(frames)) => {
                (!self.panorama(id)?.contains_all(frames))
                    .then(|| DropEffect::AddToPanorama(frames.clone(), id))
            }
        }
    }
}

impl Workbench {
    /// Applies a sidebar drop of `dragged` on `target`. A new panorama
    /// becomes active. Returns what the drop did.
    pub fn drop_on(
        &mut self,
        target: DropTarget,
        dragged: &Dragged,
    ) -> CoreResult<Option<DropEffect>> {
        let Some(effect) = self.roll_view().drop_effect(target, dragged) else {
            return Ok(None);
        };
        match &effect {
            DropEffect::NewPanorama(frames) => {
                let id = self.group_frames(frames)?;
                self.select_panorama(id)?;
            }
            DropEffect::AddToPanorama(frames, id) => self.add_to_panorama(frames, *id)?,
            DropEffect::Move(Dragged::Frames(frames), before) => {
                self.move_singles(frames, *before)?;
            }
            DropEffect::Move(Dragged::Panorama(id), before) => self.move_panorama(*id, *before)?,
        }
        Ok(Some(effect))
    }
}

#[cfg(test)]
mod tests {
    use stitch_domain::CoreError;

    use super::*;
    use crate::fixtures::*;
    use crate::view::PreviewTarget;

    fn frames(values: &[u64]) -> Dragged {
        Dragged::Frames(ids(values))
    }

    #[test]
    fn drop_on_single_photo_makes_new_panorama_with_target_first() {
        assert_eq!(
            small_view().drop_effect(DropTarget::Single(ImageId(3)), &frames(&[4, 1])),
            Some(DropEffect::NewPanorama(ids(&[3, 4, 1])))
        );
    }

    #[test]
    fn drop_on_itself_does_nothing() {
        assert_eq!(
            small_view().drop_effect(DropTarget::Single(ImageId(3)), &frames(&[4, 3])),
            None
        );
        assert_eq!(
            small_view().drop_effect(
                DropTarget::FrameIn(ImageId(1), PanoramaId(1)),
                &frames(&[3, 1])
            ),
            None
        );
    }

    #[test]
    fn drop_on_panorama_or_its_frame_adds_to_it() {
        let expected = Some(DropEffect::AddToPanorama(ids(&[3, 1]), PanoramaId(1)));
        assert_eq!(
            small_view().drop_effect(DropTarget::Panorama(PanoramaId(1)), &frames(&[3, 1])),
            expected
        );
        assert_eq!(
            small_view().drop_effect(
                DropTarget::FrameIn(ImageId(2), PanoramaId(1)),
                &frames(&[3, 1])
            ),
            expected
        );
    }

    #[test]
    fn drop_on_own_or_unknown_panorama_does_nothing() {
        assert_eq!(
            small_view().drop_effect(DropTarget::Panorama(PanoramaId(1)), &frames(&[1, 2])),
            None
        );
        assert_eq!(
            small_view().drop_effect(DropTarget::Panorama(PanoramaId(7)), &frames(&[3])),
            None
        );
        assert_eq!(
            small_view().drop_effect(
                DropTarget::FrameIn(ImageId(2), PanoramaId(7)),
                &frames(&[3])
            ),
            None
        );
    }

    #[test]
    fn a_drop_in_a_gap_moves_only_what_is_not_there_yet() {
        let single = |id| Some(RollItem::Single(ImageId(id)));
        let panorama = Some(RollItem::Panorama(PanoramaId(1)));
        let moves = |dragged: &Dragged, before| {
            let effect = small_view().drop_effect(DropTarget::Before(before), dragged);
            if let Some(effect) = &effect {
                assert_eq!(*effect, DropEffect::Move(dragged.clone(), before));
            }
            effect.is_some()
        };
        let whole = Dragged::Panorama(PanoramaId(1));
        assert!(!moves(&whole, panorama));
        assert!(!moves(&whole, single(3)));
        assert!(moves(&whole, single(4)));
        assert!(moves(&whole, None));

        let photo = frames(&[3]);
        assert!(moves(&photo, panorama));
        assert!(!moves(&photo, single(3)));
        assert!(!moves(&photo, single(4)));
        assert!(moves(&photo, None));

        let both = frames(&[4, 3]);
        assert!(moves(&both, panorama));
        for before in [single(3), single(4), None] {
            assert!(!moves(&both, before));
        }

        // A frame of a panorama always leaves it.
        for before in [panorama, single(3), single(4), None] {
            assert!(moves(&frames(&[2]), before));
        }
    }

    #[test]
    fn a_panorama_is_not_dropped_on_photos() {
        for target in [
            DropTarget::Single(ImageId(3)),
            DropTarget::FrameIn(ImageId(2), PanoramaId(1)),
            DropTarget::Panorama(PanoramaId(1)),
        ] {
            let dragged = Dragged::Panorama(PanoramaId(1));
            assert_eq!(small_view().drop_effect(target, &dragged), None);
        }
    }

    #[test]
    fn empty_drag_does_nothing() {
        for target in [
            DropTarget::Single(ImageId(3)),
            DropTarget::FrameIn(ImageId(2), PanoramaId(1)),
            DropTarget::Panorama(PanoramaId(1)),
            DropTarget::Before(None),
        ] {
            assert_eq!(small_view().drop_effect(target, &frames(&[])), None);
        }
    }

    #[test]
    fn a_drop_on_a_single_photo_makes_an_active_panorama() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        let effect = workbench
            .drop_on(DropTarget::Single(ids[2]), &Dragged::Frames(vec![ids[0]]))
            .unwrap();
        assert_eq!(effect, Some(DropEffect::NewPanorama(vec![ids[2], ids[0]])));
        let id = workbench.active_panorama().unwrap();
        // The panorama keeps its frames in roll order.
        assert_eq!(
            workbench.roll().panorama(id).unwrap().frames(),
            [ids[0], ids[2]]
        );
        assert_eq!(workbench.preview_target(), PreviewTarget::Stitched);
    }

    #[test]
    fn drops_add_to_a_panorama_and_take_frames_out() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        let id = workbench.group_frames(&ids[..2]).unwrap();
        assert_eq!(
            workbench
                .drop_on(DropTarget::Panorama(id), &Dragged::Frames(vec![ids[2]]))
                .unwrap(),
            Some(DropEffect::AddToPanorama(vec![ids[2]], id))
        );
        assert_eq!(workbench.roll().panorama(id).unwrap().frames(), ids);
        assert_eq!(
            workbench
                .drop_on(DropTarget::Before(None), &Dragged::Frames(vec![ids[1]]))
                .unwrap(),
            Some(DropEffect::Move(Dragged::Frames(vec![ids[1]]), None))
        );
        assert_eq!(workbench.roll().list().singles(), [ids[1]]);
        let before = workbench.roll_view();
        assert_eq!(
            workbench
                .drop_on(DropTarget::Panorama(id), &Dragged::Frames(vec![ids[0]]))
                .unwrap(),
            None
        );
        assert_eq!(workbench.roll_view(), before);
    }

    #[test]
    fn a_new_order_renames_panoramas_and_keeps_their_results() {
        let repo = repo_with(5);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 5);
        let ids = frame_ids(&workbench);
        let a = workbench.group_frames(&ids[..2]).unwrap();
        let b = workbench.group_frames(&ids[2..4]).unwrap();
        stitch_panorama(&mut workbench, a);
        stitch_panorama(&mut workbench, b);
        workbench.settle();
        let before = workbench.roll_view();
        let names =
            |workbench: &Workbench| [a, b].map(|id| workbench.roll().panorama_name(id).unwrap());
        assert_eq!(names(&workbench), ["FSC_001", "FSC_002"]);

        let top = DropTarget::Before(Some(RollItem::Panorama(a)));
        workbench.drop_on(top, &Dragged::Panorama(b)).unwrap();
        workbench
            .drop_on(top, &Dragged::Frames(vec![ids[4]]))
            .unwrap();
        assert_eq!(names(&workbench), ["FSC_003", "FSC_001"]);
        let export: Vec<RollItem> = workbench
            .export_plan("jpg")
            .into_iter()
            .map(|entry| entry.item)
            .collect();
        assert_eq!(
            export,
            [
                RollItem::Panorama(b),
                RollItem::Single(ids[4]),
                RollItem::Panorama(a)
            ]
        );
        assert!(workbench.panorama_result(a).is_some());
        assert!(workbench.panorama_result(b).is_some());

        assert!(workbench.settle(), "a new order is one step to undo");
        let after = workbench.roll_view();
        workbench.undo();
        assert_eq!(workbench.roll_view(), before);
        workbench.redo();
        assert_eq!(workbench.roll_view(), after);
    }

    #[test]
    fn a_new_order_keeps_the_shown_photo() {
        let repo = repo_with(4);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        let id = workbench.group_frames(&ids[..2]).unwrap();
        workbench.select_panorama(id).unwrap();
        let top = DropTarget::Before(Some(RollItem::Panorama(id)));
        workbench
            .drop_on(top, &Dragged::Frames(vec![ids[3]]))
            .unwrap();
        workbench
            .drop_on(DropTarget::Before(None), &Dragged::Panorama(id))
            .unwrap();
        assert_eq!(workbench.preview_target(), PreviewTarget::Stitched);
        assert_eq!(workbench.active_panorama(), Some(id));
    }

    #[test]
    fn a_drop_waits_for_the_stitch() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        workbench.group_frames(&ids[..2]).unwrap();
        workbench.begin_stitch().unwrap();
        assert!(matches!(
            workbench.drop_on(DropTarget::Single(ids[2]), &Dragged::Frames(vec![ids[0]])),
            Err(CoreError::Busy)
        ));
    }
}
