//! Undo and redo of what changes the roll: its frames and panoramas, their
//! edits and metadata, and stitched results.
//!
//! The history compares states instead of recording commands, so every change
//! is undoable, whoever made it.

use std::collections::VecDeque;

use stitch_domain::RollItem;

use crate::document::Document;

/// The roll after a change.
#[derive(Clone, Debug, Default)]
pub(crate) struct Step {
    pub(crate) document: Document,
    /// The photo the user looked at after the change that led here. Redo
    /// shows it.
    pub(crate) arrived: Option<RollItem>,
    /// The photo the user looked at before the next change. Undo shows it.
    pub(crate) left: Option<RollItem>,
}

#[derive(Clone, Debug)]
pub(crate) struct History {
    /// The roll after the last finished change.
    settled: Step,
    /// What the user looks at now, for the next change.
    looking: Option<RollItem>,
    /// The roll with what the work in the background did since `settled`.
    worked: Option<Document>,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// Most steps to go back, and so also forth.
    steps: usize,
}

impl History {
    /// The history of an empty roll.
    pub(crate) fn new(steps: usize) -> Self {
        Self {
            settled: Step::default(),
            looking: None,
            worked: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            steps,
        }
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Makes what differs between `now` and the last settled roll one step to
    /// undo. While work runs in the background, only what the user edits
    /// becomes a step; the work is one step at its end, or when an edit comes
    /// in between. Returns true when there was a step.
    pub(crate) fn settle(
        &mut self,
        now: &Document,
        shown: Option<RollItem>,
        working: bool,
    ) -> bool {
        let last = self.worked.as_ref().unwrap_or(&self.settled.document);
        let same = now.same_content(last);
        let edited = !same && now.is_edited(last);
        if same && (working || self.worked.is_none()) {
            self.looking = shown;
            return false;
        }
        if working && !edited {
            self.worked = Some(now.at_rest());
            self.looking = shown;
            return false;
        }
        if edited {
            let work = now.without_edits_since(last);
            let settled = &self.settled.document;
            if !work.roll.same_content(&settled.roll) || !work.same_stitches(settled) {
                self.push(work, shown);
            }
        }
        self.worked = None;
        if !now.same_content(&self.settled.document) {
            self.push(now.at_rest(), shown);
        }
        self.looking = shown;
        true
    }

    fn push(&mut self, document: Document, shown: Option<RollItem>) {
        let now = Step {
            document,
            arrived: shown,
            left: shown,
        };
        let mut before = std::mem::replace(&mut self.settled, now);
        // A frame that joined the roll meanwhile cannot show without it.
        let roll = &before.document.roll;
        before.left = if self.looking.is_none_or(|photo| roll.has(photo)) {
            self.looking
        } else {
            before.arrived
        };
        self.undo.push_back(before);
        self.redo.clear();
        if self.undo.len() > self.steps {
            self.undo.pop_front();
        }
    }

    /// Goes one step back and returns the roll then.
    pub(crate) fn undo(&mut self) -> Option<&Step> {
        let step = self.undo.pop_back()?;
        self.redo.push(std::mem::replace(&mut self.settled, step));
        self.looking = self.settled.left;
        Some(&self.settled)
    }

    /// Goes one step forth and returns the roll then.
    pub(crate) fn redo(&mut self) -> Option<&Step> {
        let step = self.redo.pop()?;
        self.undo
            .push_back(std::mem::replace(&mut self.settled, step));
        self.looking = self.settled.arrived;
        Some(&self.settled)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::fixtures::*;
    use crate::view::{StitchState, WorkbenchStatus};
    use crate::workbench::Workbench;
    use stitch_domain::{EditSettings, Homography, ImageId, PanoramaId, PhotoMetadata, RgbaImage};

    /// A settled roll with a stitched panorama of three frames, then two
    /// single photos.
    fn roll() -> (Workbench, Vec<ImageId>, PanoramaId) {
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo_with(5), 5);
        let ids = frame_ids(&workbench);
        let panorama = workbench.group_frames(&ids[..3]).unwrap();
        stitch_panorama(&mut workbench, panorama);
        workbench.rename_panorama(panorama, "Lake");
        assert!(workbench.settle());
        (workbench, ids, panorama)
    }

    fn exposed(exposure: f32) -> EditSettings {
        EditSettings {
            exposure,
            ..EditSettings::default()
        }
    }

    #[test]
    fn a_removed_panorama_comes_back_with_its_work() {
        let (mut workbench, ids, panorama) = roll();
        workbench.update_photo_edits(ids[1], exposed(0.5));
        workbench.select_panorama(panorama).unwrap();
        workbench.update_current_edits(exposed(1.0));
        workbench.settle();
        let before = workbench.roll_view();
        let thumbnail =
            |it: &Workbench| Arc::as_ptr(&it.document.result_of(panorama).unwrap().thumbnail);
        let result = thumbnail(&workbench);

        workbench.remove_frames(&ids[..3]).unwrap();
        let after = workbench.roll_view();
        workbench.undo();
        assert_eq!(workbench.roll_view(), before);
        assert_eq!(frame_ids(&workbench), ids);
        assert_eq!(workbench.photo_edits(ids[1]).exposure, 0.5);
        assert_eq!(workbench.current_edits().exposure, 1.0);
        assert_eq!(workbench.shown_photo(), Some(panorama.into()));
        assert_eq!(thumbnail(&workbench), result);

        workbench.redo();
        assert_eq!(workbench.roll_view(), after);
        assert!(!workbench.can_redo());
    }

    #[test]
    fn a_rough_placement_is_a_step() {
        let (mut workbench, ids, _) = roll();
        workbench.set_manual_placement(ids[1], Homography::translation(12.0, 4.0));
        assert!(workbench.settle());
        workbench.undo();
        assert!(workbench.manual_placements().is_empty());
    }

    #[test]
    fn an_edit_with_a_new_group_drops_a_stale_placement() {
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo_with(4), 4);
        let ids = frame_ids(&workbench);
        workbench.set_manual_placement(ids[2], Homography::translation(5.0, 4.0));
        workbench.settle();
        // Crop mode makes both changes settle together.
        workbench.begin_crop();
        workbench.update_photo_edits(ids[0], exposed(0.5));
        workbench.group_frames(&ids[2..]).unwrap();
        workbench.follow_crop();
        workbench.leave_crop();
        workbench.settle();
        workbench.undo();
        assert_eq!(workbench.roll().panoramas().len(), 1);
        assert!(workbench.document.manual.is_empty());
    }

    #[test]
    fn a_new_roll_keeps_the_camera_for_its_frames() {
        let (mut workbench, ids, _) = roll();
        let camera = "Pentax 67".to_owned();
        workbench.update_photo_metadata(
            RollItem::Single(ids[4]),
            PhotoMetadata {
                camera: camera.clone(),
                ..PhotoMetadata::default()
            },
        );
        workbench.clear();
        add(&mut workbench, &repo_with(1), 1);
        assert_eq!(workbench.current_metadata().camera, camera);
    }

    #[test]
    fn every_kind_of_change_is_one_step() {
        let (mut workbench, ids, panorama) = roll();
        let changes: [&dyn Fn(&mut Workbench); 6] = [
            &|it| it.make_single(&ids[..1]).unwrap(),
            &|it| it.rename_roll("Roll 12"),
            &|it| it.rename_panorama(panorama, "Sea"),
            &|it| it.set_monochrome(&ids, true),
            &|it| {
                it.update_photo_metadata(
                    RollItem::Single(ids[4]),
                    PhotoMetadata {
                        camera: "Pentax 67".to_owned(),
                        ..PhotoMetadata::default()
                    },
                )
            },
            &|it| it.clear(),
        ];
        let state = |it: &Workbench| (it.roll_view(), it.photo_metadata(RollItem::Single(ids[4])));
        let mut states = vec![state(&workbench)];
        for change in changes {
            change(&mut workbench);
            assert!(workbench.settle());
            states.push(state(&workbench));
        }
        for before in states.iter().rev().skip(1) {
            workbench.undo();
            assert_eq!(state(&workbench), *before);
        }
        for after in &states[1..] {
            workbench.redo();
            assert_eq!(state(&workbench), *after);
        }
    }

    #[test]
    fn a_drag_is_one_step_and_a_look_around_is_none() {
        let (mut workbench, ids, _) = roll();
        workbench.select_image(ids[4]).unwrap();
        assert!(!workbench.settle());
        for step in 1..=10 {
            workbench.update_current_edits(exposed(step as f32 / 10.0));
        }
        workbench.settle();
        workbench.select_image(ids[3]).unwrap();
        workbench.settle();
        workbench.undo();
        assert_eq!(workbench.photo_edits(ids[4]).exposure, 0.0);
        assert_eq!(workbench.shown_photo(), Some(ids[4].into()));
        assert_eq!(frame_ids(&workbench), ids);
    }

    #[test]
    fn a_new_change_ends_redo() {
        let (mut workbench, ids, _) = roll();
        workbench.remove_frames(&ids[3..4]).unwrap();
        workbench.undo();
        assert!(workbench.can_redo());
        workbench.remove_frames(&ids[4..]).unwrap();
        workbench.settle();
        assert!(!workbench.can_redo());
        workbench.redo();
        assert_eq!(frame_ids(&workbench), ids[..4]);
    }

    #[test]
    fn work_and_crop_mode_block_undo() {
        let (mut workbench, ids, panorama) = roll();
        workbench.select_image(ids[4]).unwrap();
        workbench.begin_crop();
        turn_to(&mut workbench, 90.0);
        assert!(!workbench.settle());
        workbench.undo();
        assert!(workbench.is_cropping());
        assert!(!workbench.can_undo());
        workbench.cancel_crop();
        assert!(!workbench.settle(), "a cancelled crop is no change");

        workbench.begin_stitch_panorama(panorama).unwrap();
        assert!(!workbench.can_undo());
        workbench.undo();
        assert_eq!(frame_ids(&workbench), ids);
    }

    #[test]
    fn frames_added_after_undo_get_new_ids() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let undone = frame_ids(&workbench);
        workbench.undo();
        assert!(workbench.roll().is_empty());
        add(&mut workbench, &repo, 2);
        assert!(frame_ids(&workbench).iter().all(|id| !undone.contains(id)));
    }

    #[test]
    fn the_history_goes_thirty_steps_back_and_forth() {
        let (mut workbench, ids, _) = roll();
        for step in 1..=35 {
            workbench.update_photo_edits(ids[4], exposed(step as f32 / 100.0));
            workbench.settle();
        }
        let steps = |it: &mut Workbench, can: fn(&Workbench) -> bool, go: fn(&mut Workbench)| {
            let mut steps = 0;
            while can(it) {
                go(it);
                steps += 1;
            }
            steps
        };
        assert_eq!(
            steps(&mut workbench, Workbench::can_undo, Workbench::undo),
            30
        );
        assert_eq!(workbench.photo_edits(ids[4]).exposure, 0.05);
        assert_eq!(
            steps(&mut workbench, Workbench::can_redo, Workbench::redo),
            30
        );
        assert_eq!(workbench.photo_edits(ids[4]).exposure, 0.35);
    }

    #[test]
    fn undo_and_redo_show_the_photo_that_changes() {
        let (mut workbench, ids, _) = roll();
        let edited = Some(RollItem::Single(ids[4]));
        workbench.select_image(ids[4]).unwrap();
        workbench.settle();
        workbench.update_current_edits(exposed(1.0));
        workbench.settle();
        for _ in 0..2 {
            workbench.select_image(ids[3]).unwrap();
            workbench.settle();
            workbench.undo();
            assert_eq!(workbench.shown_photo(), edited);
            workbench.select_image(ids[3]).unwrap();
            workbench.settle();
            workbench.redo();
            assert_eq!(workbench.shown_photo(), edited);
        }
        workbench.remove_frames(&ids[4..]).unwrap();
        workbench.undo();
        workbench.redo();
        assert_eq!(workbench.shown_photo(), Some(ids[3].into()));
    }

    #[test]
    fn new_frames_do_not_get_an_undone_camera() {
        let (mut workbench, ids, _) = roll();
        let camera = |it: &Workbench| {
            let last = it.roll().images().last().unwrap().id;
            it.photo_metadata(RollItem::Single(last)).camera
        };
        let metadata = PhotoMetadata {
            camera: "Pentax 67".to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.update_photo_metadata(RollItem::Single(ids[4]), metadata);
        workbench.undo();
        add(&mut workbench, &repo_with(1), 1);
        assert_eq!(camera(&workbench), "");
        workbench.undo();
        workbench.redo();
        assert_eq!(camera(&workbench), "");
    }

    #[test]
    fn an_error_stays_until_the_user_has_read_it() {
        let (mut workbench, _, _) = roll();
        let error = WorkbenchStatus::Failed("no overlap".to_owned());
        workbench.set_status(error.clone());
        assert!(!workbench.can_undo());
        workbench.undo();
        assert_eq!(*workbench.status(), error);
        workbench.acknowledge_error();
        assert!(workbench.can_undo());
    }

    #[test]
    fn edits_during_a_batch_are_steps_of_their_own() {
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo_with(5), 5);
        let ids = frame_ids(&workbench);
        let first = workbench.group_frames(&ids[..2]).unwrap();
        let second = workbench.group_frames(&ids[2..4]).unwrap();
        workbench.settle();
        let exposure = |it: &Workbench, photo| it.photo_edits(photo).exposure;
        let (single, panorama) = (RollItem::Single(ids[4]), RollItem::Panorama(first));

        workbench.queue_panoramas(&[first, second]);
        workbench.begin_stitch_panorama(first).unwrap();
        workbench.update_photo_edits(single, exposed(0.5));
        assert!(workbench.settle_during_work());
        workbench.finish_stitch(small_panorama());
        assert!(!workbench.settle_during_work(), "work is no step yet");
        workbench.begin_stitch_panorama(second).unwrap();
        workbench.update_photo_edits(panorama, exposed(1.0));
        assert!(workbench.settle_during_work());
        workbench.finish_stitch(small_panorama());
        assert!(workbench.settle());

        let stitched = |it: &Workbench| {
            [first, second].map(|id| it.panorama_state(id) == Some(StitchState::Stitched))
        };
        let state = |it: &Workbench| (stitched(it), exposure(it, panorama), exposure(it, single));
        let steps = [
            ([true, true], 1.0, 0.5),
            ([true, false], 1.0, 0.5),
            ([true, false], 0.0, 0.5),
            ([false, false], 0.0, 0.5),
            ([false, false], 0.0, 0.0),
        ];
        assert_eq!(state(&workbench), steps[0]);
        for step in &steps[1..] {
            workbench.undo();
            assert_eq!(state(&workbench), *step);
            for id in [first, second] {
                let state = workbench.panorama_state(id).unwrap();
                assert!(matches!(
                    state,
                    StitchState::Stitched | StitchState::NotStitched
                ));
            }
        }
        for step in steps.iter().rev().skip(1) {
            workbench.redo();
            assert_eq!(state(&workbench), *step);
        }
    }

    #[test]
    fn work_that_ends_during_an_edit_stays_when_the_edit_is_undone() {
        let (mut workbench, ids, _) = roll();
        let panorama = workbench.group_frames(&ids[3..]).unwrap();
        workbench.settle();
        workbench.begin_stitch_panorama(panorama).unwrap();
        workbench.update_photo_edits(ids[0], exposed(1.0));
        workbench.rename_panorama(panorama, "Sea");
        workbench.finish_stitch(small_panorama());
        workbench.settle();
        workbench.undo();
        assert_eq!(workbench.photo_edits(ids[0]).exposure, 0.0);
        assert_eq!(workbench.roll().panorama(panorama).unwrap().name(), None);
        assert!(workbench.document.result_of(panorama).is_some());
        workbench.undo();
        assert!(workbench.document.result_of(panorama).is_none());
    }

    #[test]
    fn an_import_is_one_step_without_the_edits_made_meanwhile() {
        let mut loaded = (0..3).map(|_| {
            let image = RgbaImage::from_fn(8, 8, |_, _| [0, 0, 0, 255]);
            stitch_domain::LoadedFrame {
                locator: stitch_domain::ImageLocator::new("new.png"),
                name: "new.png".to_owned(),
                thumbnail: image.clone(),
                scan: stitch_domain::Scan::decoded(image),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            }
        });
        let (mut workbench, ids, _) = roll();
        workbench.begin_import(3).unwrap();
        for _ in 0..2 {
            workbench.add_loaded_frame(loaded.next().unwrap());
            assert!(!workbench.settle_during_work());
        }
        workbench.add_loaded_frame(loaded.next().unwrap());
        workbench.finish_import(false);
        assert!(workbench.settle());
        assert_eq!(workbench.roll().len(), 8);
        workbench.undo();
        assert_eq!(frame_ids(&workbench), ids);
        let shown = workbench.shown_photo().unwrap();
        assert!(
            workbench.roll().has(shown),
            "the canvas shows a photo that is still there"
        );
    }
}
