//! Undo and redo of what changes the roll: its frames and panoramas, their
//! edits and metadata, and stitched results.
//!
//! The history compares states instead of recording commands, so every change
//! is undoable, whoever made it. Frames and stitched panoramas are shared
//! between the states; no pixels are copied.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use stitch_domain::{EditSettings, Homography, ImageId, PanoramaId, PhotoMetadata, Roll};

use crate::metadata::Gear;
use crate::stitching::{PanoramaWork, StitchedPanorama};
use crate::view::{PreviewTarget, WorkbenchStatus};
use crate::workbench::Workbench;

/// Steps to go back, and so also forth. An old step can hold a stitched
/// panorama on disk, so the history must end somewhere.
const MAX_STEPS: usize = 30;

#[derive(Clone, Debug)]
pub(crate) struct History {
    /// The roll after the last finished change.
    settled: Snapshot,
    /// What the user looks at now, for the next change.
    looking: View,
    /// The roll with what the work in the background did since `settled`.
    worked: Option<Snapshot>,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
}

#[derive(Clone, Debug)]
struct Snapshot {
    roll: Roll,
    edits: HashMap<ImageId, EditSettings>,
    metadata: HashMap<ImageId, PhotoMetadata>,
    work: HashMap<PanoramaId, PanoramaWork>,
    manual: HashMap<ImageId, Homography>,
    /// Fills in the frames that are added next.
    gear: Gear,
    /// What the user looked at after the change that led here. Redo shows it.
    arrived: View,
    /// What the user looked at before the next change. Undo shows it.
    left: View,
}

#[derive(Clone, Copy, Debug)]
struct View {
    selected: Option<ImageId>,
    active: Option<PanoramaId>,
    preview_target: PreviewTarget,
}

impl History {
    /// The history of an empty roll.
    pub(crate) fn new() -> Self {
        let looking = View {
            selected: None,
            active: None,
            preview_target: PreviewTarget::Stitched,
        };
        Self {
            settled: Snapshot {
                roll: Roll::new(),
                edits: HashMap::new(),
                metadata: HashMap::new(),
                work: HashMap::new(),
                manual: HashMap::new(),
                gear: Gear::default(),
                arrived: looking,
                left: looking,
            },
            looking,
            worked: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    fn push(&mut self, now: Snapshot) {
        let mut before = std::mem::replace(&mut self.settled, now);
        // A frame that joined the roll meanwhile cannot show without it.
        before.left = if before.has(self.looking) {
            self.looking
        } else {
            before.arrived
        };
        self.undo.push_back(before);
        self.redo.clear();
        if self.undo.len() > MAX_STEPS {
            self.undo.pop_front();
        }
    }
}

impl Snapshot {
    fn has(&self, view: View) -> bool {
        let frame = |id| self.roll.get(id).is_some();
        view.selected.is_none_or(frame)
            && view
                .active
                .is_none_or(|id| self.roll.panorama(id).is_some())
            && match view.preview_target {
                PreviewTarget::Image(id) => frame(id),
                PreviewTarget::Stitched => true,
            }
    }
}

/// Clones of one stitched panorama share its thumbnail.
fn identity(result: &StitchedPanorama) -> *const stitch_domain::RgbaImage {
    Arc::as_ptr(&result.thumbnail)
}

fn same_result(a: &PanoramaWork, b: &PanoramaWork) -> bool {
    a.result.as_ref().map(identity) == b.result.as_ref().map(identity)
}

fn same_work(a: &PanoramaWork, b: &PanoramaWork) -> bool {
    a.edits == b.edits && a.metadata == b.metadata && same_result(a, b)
}

/// Work without edits, metadata and a result is the same as no work.
fn same_works(
    a: &HashMap<PanoramaId, PanoramaWork>,
    b: &HashMap<PanoramaId, PanoramaWork>,
) -> bool {
    let none = PanoramaWork::default();
    a.keys()
        .chain(b.keys())
        .all(|id| same_work(a.get(id).unwrap_or(&none), b.get(id).unwrap_or(&none)))
}

impl Workbench {
    /// Ends the current change: what differs from the last settled roll
    /// becomes one step to undo. Call it when the user is not in the middle
    /// of a drag or of typing. Returns true when there was a change.
    pub fn settle(&mut self) -> bool {
        self.settle_changes(self.is_busy())
    }

    /// As [`Self::settle`], while frames load or panoramas stitch. Only what
    /// the user edits becomes a step; the work is one step at its end, or
    /// when an edit comes in between.
    pub fn settle_during_work(&mut self) -> bool {
        self.settle_changes(true)
    }

    fn settle_changes(&mut self, working: bool) -> bool {
        if self.is_cropping() {
            return false;
        }
        let history = &self.history;
        let last = history.worked.as_ref().unwrap_or(&history.settled);
        let same = self.is_same(last);
        let edited = !same && self.is_edited(last);
        if same && (working || history.worked.is_none()) {
            self.history.looking = self.view();
            return false;
        }
        if working && !edited {
            self.history.worked = Some(self.snapshot());
            self.history.looking = self.view();
            return false;
        }
        if edited {
            let work = self.without_edits_since(last);
            let settled = &self.history.settled;
            if !work.roll.same_content(&settled.roll) || !same_works(&work.work, &settled.work) {
                self.history.push(work);
            }
        }
        self.history.worked = None;
        if !self.is_same(&self.history.settled) {
            self.history.push(self.snapshot());
        }
        self.history.looking = self.view();
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.history.undo.is_empty() && self.history_is_free()
    }

    pub fn can_redo(&self) -> bool {
        !self.history.redo.is_empty() && self.history_is_free()
    }

    /// An error waits until the user has read it.
    fn history_is_free(&self) -> bool {
        !self.is_busy() && !self.is_cropping() && !matches!(self.status, WorkbenchStatus::Failed(_))
    }

    pub fn undo(&mut self) {
        self.settle();
        if !self.can_undo() {
            return;
        }
        if let Some(step) = self.history.undo.pop_back() {
            let undone = std::mem::replace(&mut self.history.settled, step);
            self.history.redo.push(undone);
            self.show_settled(self.history.settled.left, "Undid the last change.");
        }
    }

    pub fn redo(&mut self) {
        self.settle();
        if !self.can_redo() {
            return;
        }
        if let Some(step) = self.history.redo.pop() {
            let before = std::mem::replace(&mut self.history.settled, step);
            self.history.undo.push_back(before);
            self.show_settled(self.history.settled.arrived, "Redid the last change.");
        }
    }

    fn is_same(&self, other: &Snapshot) -> bool {
        self.roll.same_content(&other.roll)
            && self.edits == other.edits
            && self.metadata == other.metadata
            && self.manual == other.manual
            && same_works(&self.work, &other.work)
    }

    /// True when the user changed a photo that `before` has. Work in the
    /// background only adds photos and replaces stitched results.
    fn is_edited(&self, before: &Snapshot) -> bool {
        let changed = |(id, edits)| self.edits.get(id).is_some_and(|now| now != edits);
        let described = |(id, metadata)| self.metadata.get(id).is_some_and(|now| now != metadata);
        before.edits.iter().any(changed)
            || before.metadata.iter().any(described)
            || before.work.iter().any(|(id, work)| {
                self.work
                    .get(id)
                    .is_some_and(|now| same_result(now, work) && !same_work(now, work))
            })
            || before.roll.panoramas().iter().any(|panorama| {
                self.roll
                    .panorama(panorama.id())
                    .is_some_and(|now| now.name() != panorama.name())
            })
    }

    /// The roll now, but with the photos of `before` as they were then: what
    /// the work in the background did, without what the user did meanwhile.
    fn without_edits_since(&self, before: &Snapshot) -> Snapshot {
        let mut state = self.snapshot();
        state.edits.extend(before.edits.clone());
        state.metadata.extend(before.metadata.clone());
        state.manual.clone_from(&before.manual);
        state.gear.clone_from(&before.gear);
        for (id, work) in &before.work {
            if let Some(now) = state.work.get_mut(id).filter(|now| same_result(now, work)) {
                now.edits.clone_from(&work.edits);
                now.metadata.clone_from(&work.metadata);
            }
        }
        for panorama in before.roll.panoramas() {
            let name = panorama.name().unwrap_or_default();
            // Fails only for a panorama that is gone, which needs no name.
            let _ = state.roll.list_mut().rename_panorama(panorama.id(), name);
        }
        state
    }

    fn view(&self) -> View {
        View {
            selected: self.selected,
            active: self.active,
            preview_target: self.preview_target,
        }
    }

    fn snapshot(&self) -> Snapshot {
        let mut work = self.work.clone();
        // No worker comes back for a panorama of an earlier state.
        work.values_mut().for_each(PanoramaWork::stop);
        Snapshot {
            roll: self.roll.clone(),
            edits: self.edits.clone(),
            metadata: self.metadata.clone(),
            work,
            manual: self.manual.clone(),
            gear: self.gear.clone(),
            arrived: self.view(),
            left: self.view(),
        }
    }

    fn show_settled(&mut self, view: View, message: &str) {
        let Snapshot {
            roll,
            edits,
            metadata,
            work,
            manual,
            gear,
            ..
        } = self.history.settled.clone();
        self.roll.restore(roll);
        self.edits = edits;
        self.metadata = metadata;
        self.work = work;
        self.manual = manual;
        self.gear = gear;
        self.history.looking = view;
        self.selected = view.selected;
        self.active = view.active;
        self.preview_target = view.preview_target;
        self.bump_revision();
        self.set_status(if self.roll.is_empty() {
            WorkbenchStatus::Empty
        } else {
            WorkbenchStatus::Ready(message.to_owned())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;
    use crate::view::StitchState;
    use stitch_domain::RgbaImage;
    use stitch_domain::RollItem;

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
        workbench.update_edits(ids[1], exposed(0.5));
        workbench.select_panorama(panorama).unwrap();
        workbench.update_current_edits(exposed(1.0));
        workbench.settle();
        let before = workbench.roll_view();
        let result = identity(workbench.panorama_result(panorama).unwrap());

        workbench.remove_frames(&ids[..3]).unwrap();
        let after = workbench.roll_view();
        workbench.undo();
        assert_eq!(workbench.roll_view(), before);
        assert_eq!(frame_ids(&workbench), ids);
        assert_eq!(workbench.edits(ids[1]).exposure, 0.5);
        assert_eq!(workbench.current_edits().exposure, 1.0);
        assert_eq!(workbench.preview_target(), PreviewTarget::Stitched);
        assert_eq!(workbench.active_panorama(), Some(panorama));
        assert_eq!(
            identity(workbench.panorama_result(panorama).unwrap()),
            result
        );

        workbench.redo();
        assert_eq!(workbench.roll_view(), after);
        assert!(!workbench.can_redo());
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
        assert_eq!(workbench.edits(ids[4]).exposure, 0.0);
        assert_eq!(workbench.preview_target(), PreviewTarget::Image(ids[4]));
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
            workbench.update_edits(ids[4], exposed(step as f32 / 100.0));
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
        assert_eq!(workbench.edits(ids[4]).exposure, 0.05);
        assert_eq!(
            steps(&mut workbench, Workbench::can_redo, Workbench::redo),
            30
        );
        assert_eq!(workbench.edits(ids[4]).exposure, 0.35);
    }

    #[test]
    fn undo_and_redo_show_the_photo_that_changes() {
        let (mut workbench, ids, _) = roll();
        let edited = PreviewTarget::Image(ids[4]);
        workbench.select_image(ids[4]).unwrap();
        workbench.settle();
        workbench.update_current_edits(exposed(1.0));
        workbench.settle();
        for _ in 0..2 {
            workbench.select_image(ids[3]).unwrap();
            workbench.settle();
            workbench.undo();
            assert_eq!(workbench.preview_target(), edited);
            workbench.select_image(ids[3]).unwrap();
            workbench.settle();
            workbench.redo();
            assert_eq!(workbench.preview_target(), edited);
        }
        workbench.remove_frames(&ids[4..]).unwrap();
        workbench.undo();
        workbench.redo();
        assert_eq!(workbench.preview_target(), PreviewTarget::Image(ids[3]));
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
        workbench.update_edits(ids[0], exposed(1.0));
        workbench.rename_panorama(panorama, "Sea");
        workbench.finish_stitch(small_panorama());
        workbench.settle();
        workbench.undo();
        assert_eq!(workbench.edits(ids[0]).exposure, 0.0);
        assert_eq!(workbench.roll().panorama(panorama).unwrap().name(), None);
        assert!(workbench.panorama_result(panorama).is_some());
        workbench.undo();
        assert!(workbench.panorama_result(panorama).is_none());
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
        let shown = match workbench.preview_target() {
            PreviewTarget::Image(id) => ids.contains(&id),
            PreviewTarget::Stitched => true,
        };
        assert!(shown, "the canvas shows a photo that is still there");
    }
}
