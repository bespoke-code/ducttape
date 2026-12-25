//! The workbench: one film roll and what the user does with it.

use std::cell::RefCell;
use std::collections::HashMap;

use stitch_application::MemoryConfig;
use stitch_domain::{
    CoreError, CoreResult, EditSettings, Histogram, Homography, ImageId, PanoramaId, PhotoMetadata,
    Roll, RollItem, StitchOptions,
};

use crate::edits::CropSession;
use crate::history::History;
use crate::import::Import;
use crate::metadata::Gear;
use crate::previews::{CropPreviewCache, PreparedPreviewCache, PreviewCache};
use crate::stitching::{PanoramaWork, StitchedPanorama};
use crate::view::{
    DropEffect, DropTarget, FrameRow, PanoramaRow, PreviewTarget, RollView, WorkbenchStatus,
};

/// The UI-agnostic application state machine.
#[derive(Clone, Debug)]
pub struct Workbench {
    pub(crate) roll: Roll,
    pub(crate) options: StitchOptions,
    pub(crate) selected: Option<ImageId>,
    pub(crate) preview_target: PreviewTarget,
    pub(crate) revision: u64,
    pub(crate) status: WorkbenchStatus,
    pub(crate) edits: HashMap<ImageId, EditSettings>,
    pub(crate) metadata: HashMap<ImageId, PhotoMetadata>,
    pub(crate) work: HashMap<PanoramaId, PanoramaWork>,
    /// The panorama the panorama commands and [`PreviewTarget::Stitched`] use.
    pub(crate) active: Option<PanoramaId>,
    /// The canvas stays on its photo while an agent works on others.
    pub(crate) canvas_held: bool,
    /// The panorama a worker is stitching.
    pub(crate) running: Option<PanoramaId>,
    pub(crate) import: Option<Import>,
    pub(crate) gear: Gear,
    /// Rough placements relative to the reference frame of their panorama.
    pub(crate) manual: HashMap<ImageId, Homography>,
    pub(crate) crop_session: Option<CropSession>,
    pub(crate) history: History,
    pub(crate) show_edits: bool,
    pub(crate) preview_cache: RefCell<Option<PreviewCache>>,
    pub(crate) prepared_preview_cache: RefCell<Option<PreparedPreviewCache>>,
    pub(crate) crop_preview_cache: RefCell<Option<CropPreviewCache>>,
    pub(crate) histogram_cache: RefCell<Option<(u64, Histogram)>>,
    /// Longest side of the image shown on the canvas.
    pub(crate) preview_size: u32,
    /// Photos and preview sizes a worker could not decode.
    pub(crate) unreadable_previews: std::collections::HashSet<(RollItem, u32)>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self::new()
    }
}

impl Workbench {
    pub fn new() -> Self {
        Self {
            roll: Roll::new(),
            options: StitchOptions::default(),
            selected: None,
            preview_target: PreviewTarget::Stitched,
            revision: 0,
            status: WorkbenchStatus::Empty,
            edits: HashMap::new(),
            metadata: HashMap::new(),
            work: HashMap::new(),
            active: None,
            canvas_held: false,
            running: None,
            import: None,
            gear: Gear::default(),
            manual: HashMap::new(),
            crop_session: None,
            history: History::new(),
            show_edits: true,
            preview_cache: RefCell::new(None),
            prepared_preview_cache: RefCell::new(None),
            crop_preview_cache: RefCell::new(None),
            histogram_cache: RefCell::new(None),
            preview_size: MemoryConfig::default().preview_size,
            unreadable_previews: std::collections::HashSet::new(),
        }
    }

    pub fn roll(&self) -> &Roll {
        &self.roll
    }

    pub fn options(&self) -> &StitchOptions {
        &self.options
    }

    pub fn status(&self) -> &WorkbenchStatus {
        &self.status
    }

    /// The stitched result of the active panorama.
    pub fn result(&self) -> Option<&StitchedPanorama> {
        self.active.and_then(|id| self.panorama_result(id))
    }

    pub fn selected(&self) -> Option<ImageId> {
        self.selected
    }

    pub fn preview_target(&self) -> PreviewTarget {
        self.preview_target
    }

    pub fn roll_name(&self) -> &str {
        self.roll.name()
    }

    /// Renames the roll. A blank name keeps the current one.
    pub fn rename_roll(&mut self, name: &str) {
        self.roll.rename(name);
    }

    pub fn roll_folder_name(&self) -> String {
        self.roll.folder_name()
    }

    pub fn frame_number(&self, id: ImageId) -> Option<usize> {
        self.roll.frame_number(id)
    }

    /// The roll as the sidebar lists it.
    pub fn roll_view(&self) -> RollView {
        RollView {
            name: self.roll.name().to_owned(),
            panoramas: self
                .roll
                .panoramas()
                .iter()
                .map(|panorama| PanoramaRow {
                    id: panorama.id(),
                    name: self.roll.panorama_name(panorama.id()).unwrap_or_default(),
                    named: panorama.name().is_some(),
                    frames: panorama
                        .frames()
                        .iter()
                        .filter_map(|id| self.frame_row(*id))
                        .collect(),
                    state: self.panorama_state(panorama.id()).unwrap_or_default(),
                })
                .collect(),
            singles: self
                .roll
                .singles()
                .into_iter()
                .filter_map(|id| self.frame_row(id))
                .collect(),
        }
    }

    pub(crate) fn frame_row(&self, id: ImageId) -> Option<FrameRow> {
        let image = self.roll.get(id)?;
        Some(FrameRow {
            id,
            number: self.roll.frame_number(id)?,
            file_name: image.name.clone(),
            monochrome: self.edits.get(&id).is_some_and(|edits| edits.monochrome),
        })
    }

    pub fn active_panorama(&self) -> Option<PanoramaId> {
        self.active
    }

    /// Makes a panorama active and shows its stitched result.
    pub fn select_panorama(&mut self, id: PanoramaId) -> CoreResult<()> {
        if self.roll.panorama(id).is_none() {
            return Err(CoreError::UnknownPanorama(id.0));
        }
        self.active = Some(id);
        self.preview_target = PreviewTarget::Stitched;
        self.bump_revision();
        Ok(())
    }

    /// While held, new frames, groups and stitched panoramas do not replace
    /// the photo on the canvas. It only changes when that photo is gone.
    pub(crate) fn hold_canvas(&mut self, held: bool) {
        self.canvas_held = held;
    }

    pub fn holds_canvas(&self) -> bool {
        self.canvas_held
    }

    /// Groups frames into a new panorama and makes it active. While the
    /// canvas is held, the panorama of the photo on it stays active.
    pub fn group_frames(&mut self, frames: &[ImageId]) -> CoreResult<PanoramaId> {
        self.ensure_idle()?;
        let references = self.references();
        let (id, changed) = self.roll.group(frames)?;
        self.after_roll_change(&references, &changed);
        if !self.canvas_held {
            self.active = Some(id);
        } else if let PreviewTarget::Image(shown) = self.preview_target {
            self.active = self.roll.panorama_of(shown).or(self.active);
        }
        Ok(id)
    }

    pub fn add_to_panorama(&mut self, frames: &[ImageId], target: PanoramaId) -> CoreResult<()> {
        self.ensure_idle()?;
        let references = self.references();
        let changed = self.roll.add_to_panorama(frames, target)?;
        self.after_roll_change(&references, &changed);
        Ok(())
    }

    /// Takes frames out of their panoramas.
    pub fn make_single(&mut self, frames: &[ImageId]) -> CoreResult<()> {
        self.ensure_idle()?;
        let references = self.references();
        let changed = self.roll.make_single(frames)?;
        self.after_roll_change(&references, &changed);
        Ok(())
    }

    pub fn ungroup(&mut self, id: PanoramaId) -> CoreResult<()> {
        self.ensure_idle()?;
        let references = self.references();
        self.roll.ungroup(id)?;
        self.after_roll_change(&references, &[id]);
        Ok(())
    }

    /// Names a panorama. A blank name brings back its default name.
    pub fn rename_panorama(&mut self, id: PanoramaId, name: &str) {
        if self.roll.rename_panorama(id, name).is_ok() {
            self.bump_revision();
        }
    }

    pub fn is_busy(&self) -> bool {
        self.status.is_busy()
    }

    pub fn remove_image(&mut self, id: ImageId) -> CoreResult<()> {
        self.ensure_idle()?;
        let references = self.references();
        let owner = self.roll.panorama_of(id);
        self.roll.remove(id)?;
        self.edits.remove(&id);
        self.metadata.remove(&id);
        self.manual.remove(&id);
        self.after_roll_change(&references, owner.as_slice());
        if self.selected == Some(id) {
            self.selected = self.roll.images().first().map(|image| image.id);
        }
        if self.preview_target == PreviewTarget::Image(id) {
            self.preview_selection();
        }
        if self.roll.is_empty() {
            self.set_status(WorkbenchStatus::Empty);
        } else {
            self.set_status(WorkbenchStatus::Ready("Removed photo.".to_owned()));
        }
        Ok(())
    }

    /// The frames a Remove command acts on: the selected frames, else those
    /// of the active panorama, else the frame on the canvas.
    pub fn removal_targets(&self, selection: &[ImageId]) -> Vec<ImageId> {
        if !selection.is_empty() {
            return selection.to_vec();
        }
        if let Some(panorama) = self.active.and_then(|id| self.roll.panorama(id)) {
            return panorama.frames().to_vec();
        }
        match self.preview_target {
            PreviewTarget::Image(id) => vec![id],
            PreviewTarget::Stitched => Vec::new(),
        }
    }

    /// Removes frames and shows the photo next to them, so that the user can
    /// go on from there.
    pub fn remove_frames(&mut self, frames: &[ImageId]) -> CoreResult<()> {
        self.ensure_idle()?;
        let next = self.next_after_removal(frames);
        for id in frames {
            self.remove_image(*id)?;
        }
        match next {
            Some(RollItem::Panorama(id)) => self.select_panorama(id),
            Some(RollItem::Single(id)) => self.select_image(id),
            None => Ok(()),
        }
    }

    /// The photo to show once `removed` is gone. A neighbor in the same
    /// panorama, or among the single photos, comes first, so that the
    /// user stays with the photos they are removing.
    fn next_after_removal(&self, removed: &[ImageId]) -> Option<RollItem> {
        let groups: Vec<(Option<PanoramaId>, Vec<ImageId>)> = self
            .roll
            .panoramas()
            .iter()
            .map(|panorama| (Some(panorama.id()), panorama.frames().to_vec()))
            .chain([(None, self.roll.singles())])
            .collect();
        let stays = |id: &&ImageId| !removed.contains(id);
        let is_removed = |id: &ImageId| removed.contains(id);
        let group = groups
            .iter()
            .rposition(|(_, frames)| frames.iter().any(is_removed))?;
        let frames = &groups[group].1;
        let last = frames.iter().rposition(is_removed)?;
        let neighbor = frames
            .get(last + 1)
            .or_else(|| frames[..last].iter().rev().find(stays));
        if let Some(id) = neighbor {
            return Some(RollItem::Single(*id));
        }
        groups[group + 1..]
            .iter()
            .chain(groups[..group].iter().rev())
            .find_map(|(panorama, frames)| {
                let mut left = frames.iter().filter(stays);
                let first = *left.next()?;
                // A panorama with one frame left dissolves.
                Some(match panorama {
                    Some(id) if left.next().is_some() => RollItem::Panorama(*id),
                    _ => RollItem::Single(first),
                })
            })
    }

    /// Starts a new, empty roll.
    pub fn clear(&mut self) {
        if self.is_busy() {
            return;
        }
        self.roll.clear();
        self.selected = None;
        self.edits.clear();
        self.metadata.clear();
        self.manual.clear();
        self.crop_session = None;
        self.work.clear();
        self.active = None;
        self.running = None;
        self.preview_target = PreviewTarget::Stitched;
        self.bump_revision();
        self.set_status(WorkbenchStatus::Empty);
    }

    /// Shows a frame and makes its panorama active.
    pub fn select_image(&mut self, id: ImageId) -> CoreResult<()> {
        if self.roll.get(id).is_none() {
            return Err(CoreError::UnknownImage(id.0));
        }
        self.selected = Some(id);
        self.preview_target = PreviewTarget::Image(id);
        if let Some(panorama) = self.roll.panorama_of(id) {
            self.active = Some(panorama);
        }
        self.bump_revision();
        Ok(())
    }

    /// Shows the stitched result of the active panorama.
    pub fn show_stitched(&mut self) -> CoreResult<()> {
        if self.result().is_none() {
            return Err(CoreError::NoStitchResult);
        }
        self.preview_target = PreviewTarget::Stitched;
        self.bump_revision();
        Ok(())
    }

    pub fn acknowledge_error(&mut self) {
        if matches!(self.status, WorkbenchStatus::Failed(_)) {
            self.set_status(WorkbenchStatus::Ready(
                "Fix the problem and try again.".to_owned(),
            ));
        }
    }

    /// Shows a short informational message without changing the roll.
    pub fn notify(&mut self, message: impl Into<String>) {
        if !self.is_busy() {
            self.set_status(WorkbenchStatus::Ready(message.into()));
        }
    }

    /// The worker stitches a snapshot of the roll. Changing the roll
    /// meanwhile would attach the finished panorama to different frames.
    pub(crate) fn ensure_idle(&self) -> CoreResult<()> {
        if self.is_busy() {
            Err(CoreError::Busy)
        } else {
            Ok(())
        }
    }

    /// The frame a rough placement is relative to: the first frame of the
    /// panorama, or of the roll while it has no panorama.
    pub(crate) fn reference_of(&self, frame: ImageId) -> Option<ImageId> {
        match self.roll.panorama_of(frame) {
            Some(id) => self
                .roll
                .panorama(id)
                .and_then(|panorama| panorama.frames().first().copied()),
            None if self.roll.panoramas().is_empty() => {
                self.roll.images().first().map(|image| image.id)
            }
            None => None,
        }
    }

    pub(crate) fn references(&self) -> HashMap<ImageId, ImageId> {
        self.roll
            .images()
            .iter()
            .filter_map(|image| Some((image.id, self.reference_of(image.id)?)))
            .collect()
    }

    /// Drops the stitched results of the panoramas the roll reports as
    /// changed, the work of dissolved panoramas and the rough placements
    /// whose reference frame changed.
    pub(crate) fn after_roll_change(
        &mut self,
        before: &HashMap<ImageId, ImageId>,
        changed: &[PanoramaId],
    ) {
        for id in changed {
            if let Some(work) = self.work.get_mut(id) {
                work.invalidate();
            }
        }
        let roll = &self.roll;
        self.work.retain(|id, _| roll.panorama(*id).is_some());
        let after = self.references();
        self.manual.retain(|frame, _| {
            after
                .get(frame)
                .is_some_and(|r| before.get(frame) == Some(r))
        });
        if self
            .active
            .is_some_and(|id| self.roll.panorama(id).is_none())
        {
            self.active = None;
        }
        let shown_changed = self.active.is_none_or(|id| changed.contains(&id));
        if self.preview_target == PreviewTarget::Stitched
            && self.result().is_none()
            && (shown_changed || !self.canvas_held)
        {
            self.preview_selection();
        } else {
            self.bump_revision();
        }
    }

    /// Shows the selected frame, or the panorama when nothing is selected.
    pub(crate) fn preview_selection(&mut self) {
        self.preview_target = self
            .selected
            .map(PreviewTarget::Image)
            .unwrap_or(PreviewTarget::Stitched);
        self.bump_revision();
    }

    pub(crate) fn set_status(&mut self, status: WorkbenchStatus) {
        self.status = status;
    }

    pub(crate) fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Applies a sidebar drop of `dragged` frames on `target`. A new
    /// panorama becomes active. Returns what the drop did.
    pub fn drop_frames(
        &mut self,
        target: DropTarget,
        dragged: &[ImageId],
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
            DropEffect::MakeSingle(frames) => self.make_single(frames)?,
        }
        Ok(Some(effect))
    }
}

pub(crate) fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

#[cfg(test)]
mod tests {
    use stitch_application::RollService;
    use stitch_domain::{
        CoreError, EditSettings, ImageId, ImageLocator, StitchOptions, StitchProgress, StitchStage,
    };

    use crate::fixtures::*;
    use crate::*;
    use crate::{DropEffect, DropTarget};
    use stitch_domain::MAX_PANORAMA_FRAMES;

    #[test]
    fn a_removal_takes_the_selection_or_the_whole_active_panorama() {
        let repo = repo_with(4);
        let mut workbench = Workbench::new();
        assert!(workbench.removal_targets(&[]).is_empty());
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        workbench.select_image(ids[3]).unwrap();
        assert_eq!(workbench.removal_targets(&[]), [ids[3]]);

        let panorama = workbench.group_frames(&ids[..3]).unwrap();
        for stitched in [false, true] {
            if stitched {
                stitch_panorama(&mut workbench, panorama);
            }
            workbench.select_panorama(panorama).unwrap();
            assert_eq!(workbench.removal_targets(&[]), ids[..3]);
            assert_eq!(workbench.removal_targets(&ids[1..2]), ids[1..2]);
        }
        workbench.remove_frames(&ids[..3]).unwrap();
        assert_eq!(frame_ids(&workbench), ids[3..]);
        assert!(workbench.roll().panoramas().is_empty());
    }

    #[test]
    fn removals_go_on_with_the_neighbor() {
        let repo = repo_with(9);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 9);
        let ids = frame_ids(&workbench);
        workbench.group_frames(&ids[..3]).unwrap();
        let second = workbench.group_frames(&ids[3..5]).unwrap();
        let shown = |workbench: &Workbench| workbench.preview_target();

        // Singles: the next one, and at the end the one before.
        workbench.remove_frames(&ids[6..7]).unwrap();
        assert_eq!(shown(&workbench), PreviewTarget::Image(ids[7]));
        workbench.remove_frames(&ids[8..9]).unwrap();
        assert_eq!(shown(&workbench), PreviewTarget::Image(ids[7]));

        // In a panorama: a frame of it, also when it dissolves.
        workbench.remove_frames(&ids[2..3]).unwrap();
        assert_eq!(shown(&workbench), PreviewTarget::Image(ids[1]));
        workbench.remove_frames(&ids[1..2]).unwrap();
        assert_eq!(shown(&workbench), PreviewTarget::Image(ids[0]));
        assert_eq!(workbench.roll().panoramas().len(), 1);

        // The last single leaves the panorama, then nothing is left.
        workbench.remove_frames(&[ids[0], ids[5], ids[7]]).unwrap();
        assert_eq!(shown(&workbench), PreviewTarget::Stitched);
        assert_eq!(workbench.active_panorama(), Some(second));
        workbench.remove_frames(&ids[3..5]).unwrap();
        assert!(workbench.roll().is_empty());
        assert!(workbench.removal_targets(&[]).is_empty());
    }

    #[test]
    fn a_removed_panorama_leads_to_the_next_item() {
        let repo = repo_with(5);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 5);
        let ids = frame_ids(&workbench);
        workbench.group_frames(&ids[..2]).unwrap();
        let second = workbench.group_frames(&ids[2..4]).unwrap();
        workbench.remove_frames(&ids[..2]).unwrap();
        assert_eq!(workbench.active_panorama(), Some(second));
        assert_eq!(workbench.preview_target(), PreviewTarget::Stitched);
        workbench.remove_frames(&ids[2..4]).unwrap();
        assert_eq!(workbench.preview_target(), PreviewTarget::Image(ids[4]));
    }

    #[test]
    fn roll_view_numbers_frames_and_names_panoramas() {
        let repo = repo_with(5);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 5);
        let ids = frame_ids(&workbench);
        assert_eq!(workbench.roll_name(), stitch_domain::UNTITLED_ROLL);
        workbench.rename_roll("Roll 12");
        let late = workbench.group_frames(&[ids[3], ids[2]]).unwrap();
        let early = workbench.group_frames(&[ids[0], ids[1]]).unwrap();
        workbench.rename_panorama(early, "Lake at Dusk");
        workbench.set_monochrome(&[ids[4]], true);

        let view = workbench.roll_view();
        assert_eq!(view.name, "Roll 12");
        assert_eq!(workbench.roll_folder_name(), "Roll 12");
        let names: Vec<(&str, bool)> = view
            .panoramas
            .iter()
            .map(|row| (row.name.as_str(), row.named))
            .collect();
        assert_eq!(names, [("Lake at Dusk", true), ("FSC_002", false)]);
        assert_eq!(view.panoramas[1].id, late);
        let numbers: Vec<usize> = view.panoramas[1].frames.iter().map(|f| f.number).collect();
        assert_eq!(numbers, [3, 4]);
        assert_eq!(view.panoramas[1].state, StitchState::NotStitched);
        assert_eq!(
            view.singles,
            [FrameRow {
                id: ids[4],
                number: 5,
                file_name: "image-4.png".to_owned(),
                monochrome: true,
            }]
        );
        assert_eq!(workbench.frame_number(ids[4]), Some(5));
    }

    #[test]
    fn grouping_drops_only_the_results_of_changed_panoramas() {
        let repo = repo_with(7);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 7);
        let ids = frame_ids(&workbench);
        let a = workbench.group_frames(&ids[0..3]).unwrap();
        let b = workbench.group_frames(&ids[3..5]).unwrap();
        let c = workbench.group_frames(&ids[5..7]).unwrap();
        for id in [a, b, c] {
            stitch_panorama(&mut workbench, id);
        }
        workbench.select_panorama(a).unwrap();
        workbench.update_current_edits(EditSettings {
            invert: true,
            ..EditSettings::default()
        });

        workbench.add_to_panorama(&[ids[2]], b).unwrap();
        assert!(workbench.panorama_result(a).is_none());
        assert!(workbench.panorama_result(b).is_none());
        assert!(workbench.panorama_result(c).is_some());
        assert_eq!(workbench.panorama_state(a), Some(StitchState::NotStitched));
        workbench.select_panorama(a).unwrap();
        assert!(workbench.current_edits().invert, "edits survive a restitch");
        assert_eq!(workbench.unstitched_panoramas(), [a, b]);

        stitch_panorama(&mut workbench, b);
        workbench.make_single(&[ids[0]]).unwrap();
        assert_eq!(
            workbench.panorama_state(a),
            None,
            "a panorama of one dissolves"
        );
        assert_eq!(workbench.active_panorama(), None);
        assert!(workbench.panorama_result(b).is_some());

        let d = workbench.group_frames(&[ids[0], ids[1]]).unwrap();
        assert_eq!(workbench.active_panorama(), Some(d));
        assert!(workbench.panorama_result(b).is_some());
        assert!(workbench.panorama_result(c).is_some());

        workbench.ungroup(b).unwrap();
        assert_eq!(workbench.panorama_state(b), None);
        assert!(workbench.panorama_result(c).is_some());
        assert!(workbench.select_panorama(b).is_err());
    }

    #[test]
    fn add_select_remove_flow() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        assert_eq!(workbench.roll().len(), 3);
        assert_eq!(workbench.preview_target(), PreviewTarget::Image(ImageId(1)));
        let id = workbench.roll().images()[2].id;
        workbench.select_image(id).unwrap();
        assert_eq!(workbench.preview_target(), PreviewTarget::Image(id));
        workbench.remove_image(id).unwrap();
        assert_eq!(workbench.roll().len(), 2);
        assert!(workbench.preview().is_some());
    }

    #[test]
    fn a_roll_holds_more_frames_than_a_panorama() {
        let frames = MAX_PANORAMA_FRAMES + 20;
        let repo = repo_with(frames);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, frames);
        assert_eq!(workbench.roll().len(), frames);
        let ids: Vec<ImageId> = workbench.roll().images().iter().map(|i| i.id).collect();
        assert_eq!(
            workbench.group_frames(&ids),
            Err(CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES
            })
        );
        assert!(workbench.group_frames(&ids[..MAX_PANORAMA_FRAMES]).is_ok());
    }

    #[test]
    fn the_roll_does_not_change_while_a_stitch_runs() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let ids = frame_ids(&workbench);
        let job = workbench.begin_stitch().unwrap();
        let service = RollService::new(repo.clone());

        assert_eq!(
            workbench.add_images(&service, &[ImageLocator::new("image-2.png")]),
            Err(CoreError::Busy)
        );
        assert_eq!(workbench.remove_image(ids[0]), Err(CoreError::Busy));
        assert_eq!(workbench.make_single(&[ids[0]]), Err(CoreError::Busy));
        assert_eq!(workbench.group_frames(&ids), Err(CoreError::Busy));
        assert_eq!(workbench.ungroup(job.panorama), Err(CoreError::Busy));
        workbench.clear();
        let options = StitchOptions {
            min_inliers: 40,
            ..StitchOptions::default()
        };
        workbench.update_options(options.clone());
        assert!(workbench.is_busy(), "the running job must stay visible");
        assert_eq!(workbench.roll().len(), job.images.len());
        assert_eq!(workbench.roll().images()[0].id, ids[0]);
        assert_ne!(workbench.options(), &options.sanitized());

        workbench.fail_stitch("cancelled");
        workbench.remove_image(ids[0]).unwrap();
        assert_eq!(workbench.roll().len(), 1);
    }

    #[test]
    fn removing_part_of_the_set_keeps_the_panorama_edits() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        stitch(&mut workbench, small_panorama());
        let edited = EditSettings {
            invert: true,
            ..EditSettings::default()
        };
        workbench.update_current_edits(edited.clone());

        workbench
            .remove_image(workbench.roll().images()[0].id)
            .unwrap();
        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_edits(), edited);
    }

    #[test]
    fn clearing_the_roll_drops_the_panorama_edits() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        stitch(&mut workbench, small_panorama());
        workbench.update_current_edits(EditSettings {
            invert: true,
            ..EditSettings::default()
        });

        workbench.clear();
        add(&mut workbench, &repo, 2);
        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_edits(), EditSettings::default());
    }

    #[test]
    fn status_reports_notes_progress_and_failures() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        workbench.notify("Saved.");
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Ready("Saved.".to_owned())
        );

        workbench.begin_stitch().unwrap();
        workbench.report_progress(StitchProgress::new(StitchStage::Matching, 1, 4, "Matching"));
        workbench.notify("Ignored while busy.");
        assert!(matches!(
            workbench.status(),
            WorkbenchStatus::Busy {
                stage: StitchStage::Matching,
                ..
            }
        ));

        workbench.fail_stitch("No overlap.");
        workbench.acknowledge_error();
        assert!(matches!(workbench.status(), WorkbenchStatus::Ready(_)));
    }

    #[test]
    fn actions_follow_the_roll_and_the_job() {
        let repo = repo_with(MAX_PANORAMA_FRAMES);
        let mut workbench = Workbench::new();
        assert!(!workbench.can_stitch());
        assert!(!workbench.can_export());
        assert!(!workbench.has_preview());

        add(&mut workbench, &repo, 1);
        assert!(
            !workbench.can_stitch(),
            "one frame is a photo, not a panorama"
        );
        assert!(workbench.can_export());
        assert!(workbench.has_preview());
        assert_eq!(
            workbench.begin_stitch().unwrap_err(),
            CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES
            }
        );

        let service = RollService::new(repo);
        workbench
            .add_images(&service, &[ImageLocator::new("image-1.png")])
            .unwrap();
        assert!(workbench.can_stitch());
        workbench.begin_stitch().unwrap();
        assert!(!workbench.can_stitch());
        assert!(!workbench.can_export());
        workbench.finish_stitch(small_panorama());

        let rest: Vec<ImageLocator> = (2..MAX_PANORAMA_FRAMES)
            .map(|index| ImageLocator::new(format!("image-{index}.png")))
            .collect();
        workbench.add_images(&service, &rest).unwrap();
        assert_eq!(workbench.roll().len(), MAX_PANORAMA_FRAMES);
    }

    #[test]
    fn a_drop_on_a_single_photo_makes_an_active_panorama() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        let effect = workbench
            .drop_frames(DropTarget::Single(ids[2]), &[ids[0]])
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
                .drop_frames(DropTarget::Panorama(id), &[ids[2]])
                .unwrap(),
            Some(DropEffect::AddToPanorama(vec![ids[2]], id))
        );
        assert_eq!(workbench.roll().panorama(id).unwrap().frames(), ids);
        assert_eq!(
            workbench
                .drop_frames(DropTarget::Singles, &[ids[1]])
                .unwrap(),
            Some(DropEffect::MakeSingle(vec![ids[1]]))
        );
        assert_eq!(workbench.roll().singles(), [ids[1]]);
        let before = workbench.roll_view();
        assert_eq!(
            workbench
                .drop_frames(DropTarget::Panorama(id), &[ids[0]])
                .unwrap(),
            None
        );
        assert_eq!(workbench.roll_view(), before);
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
            workbench.drop_frames(DropTarget::Single(ids[2]), &[ids[0]]),
            Err(CoreError::Busy)
        ));
    }
}
