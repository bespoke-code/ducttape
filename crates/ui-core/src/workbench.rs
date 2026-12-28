//! The workbench: one film roll and what the user does with it.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use stitch_application::AppConfig;
use stitch_domain::{
    CoreError, CoreResult, ImageId, Panorama, PanoramaId, RgbaImage, Roll, RollItem, StitchOptions,
};

use crate::crop::CropSession;
use crate::document::Document;
use crate::history::History;
use crate::photo::{Photo, StitchedPanorama};
use crate::previews::Previews;
use crate::running::Running;
use crate::view::{FrameRow, PanoramaRow, RollView, WorkbenchStatus};

/// The UI-agnostic application state machine.
#[derive(Clone, Debug)]
pub struct Workbench {
    pub(crate) document: Document,
    pub(crate) options: StitchOptions,
    /// The photo on the canvas. The commands work on it, or on the panorama
    /// it belongs to.
    pub(crate) shown: Option<RollItem>,
    pub(crate) revision: u64,
    pub(crate) status: WorkbenchStatus,
    /// The canvas stays on its photo while an agent works on others.
    pub(crate) canvas_held: bool,
    pub(crate) running: Option<Running>,
    pub(crate) crop_session: Option<CropSession>,
    pub(crate) history: History,
    /// What the files on disk show: the scans and the last exports.
    pub(crate) on_disk: HashMap<RollItem, PhotoVersion>,
    pub(crate) show_edits: bool,
    pub(crate) previews: Previews,
}

/// What a file of a photo shows, to tell if the photo changed since.
#[derive(Clone, Debug)]
pub(crate) struct PhotoVersion {
    pub(crate) photo: Photo,
    /// Each stitch of a panorama makes a new one.
    pub(crate) thumbnail: Arc<RgbaImage>,
}

impl PartialEq for PhotoVersion {
    fn eq(&self, other: &Self) -> bool {
        self.photo == other.photo && Arc::ptr_eq(&self.thumbnail, &other.thumbnail)
    }
}

impl Default for Workbench {
    fn default() -> Self {
        Self::new()
    }
}

impl Workbench {
    pub fn new() -> Self {
        let config = AppConfig::default();
        Self {
            document: Document::default(),
            options: StitchOptions::default(),
            shown: None,
            revision: 0,
            status: WorkbenchStatus::Empty,
            canvas_held: false,
            running: None,
            crop_session: None,
            history: History::new(config.history_steps),
            on_disk: HashMap::new(),
            show_edits: true,
            previews: Previews::new(config.preview, config.crop_preview_size),
        }
    }

    pub fn roll(&self) -> &Roll {
        &self.document.roll
    }

    pub fn options(&self) -> &StitchOptions {
        &self.options
    }

    pub fn status(&self) -> &WorkbenchStatus {
        &self.status
    }

    /// The stitched result of the active panorama.
    pub fn result(&self) -> Option<&StitchedPanorama> {
        self.document.result_of(self.active_panorama()?)
    }

    /// The photo on the canvas.
    pub fn shown_photo(&self) -> Option<RollItem> {
        self.shown
    }

    /// The frame on the canvas, if it shows one.
    pub fn shown_frame(&self) -> Option<ImageId> {
        match self.shown? {
            RollItem::Panorama(_) => None,
            RollItem::Single(id) => Some(id),
        }
    }

    pub fn roll_name(&self) -> &str {
        self.document.roll.name()
    }

    /// Renames the roll. A blank name keeps the current one.
    pub fn rename_roll(&mut self, name: &str) {
        self.document.roll.rename(name);
    }

    pub fn roll_folder_name(&self) -> String {
        self.document.roll.folder_name()
    }

    pub fn frame_number(&self, id: ImageId) -> Option<usize> {
        self.document.roll.frame_number(id)
    }

    /// The roll as the sidebar lists it.
    pub fn roll_view(&self) -> RollView {
        RollView {
            name: self.document.roll.name().to_owned(),
            list: self.document.roll.list().clone(),
            panoramas: self
                .document
                .roll
                .panoramas()
                .iter()
                .map(|panorama| PanoramaRow {
                    id: panorama.id(),
                    name: self
                        .document
                        .roll
                        .panorama_name(panorama.id())
                        .unwrap_or_default(),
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
                .document
                .roll
                .list()
                .singles()
                .into_iter()
                .filter_map(|id| self.frame_row(id))
                .collect(),
        }
    }

    pub(crate) fn frame_row(&self, id: ImageId) -> Option<FrameRow> {
        let image = self.document.roll.get(id)?;
        Some(FrameRow {
            id,
            number: self.document.roll.frame_number(id)?,
            file_name: image.name.clone(),
            monochrome: self
                .document
                .photos
                .get(&id.into())
                .is_some_and(|photo| photo.edits.monochrome),
        })
    }

    /// The panorama on the canvas, or the one of the frame there. The
    /// panorama commands work on it.
    pub fn active_panorama(&self) -> Option<PanoramaId> {
        match self.shown? {
            RollItem::Panorama(id) => Some(id),
            RollItem::Single(id) => self.document.roll.panorama_of(id),
        }
    }

    /// Shows a panorama, stitched or not.
    pub fn select_panorama(&mut self, id: PanoramaId) -> CoreResult<()> {
        if self.document.roll.panorama(id).is_none() {
            return Err(CoreError::UnknownPanorama(id.0));
        }
        self.shown = Some(id.into());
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

    /// Groups frames into a new panorama and shows it, unless the canvas is
    /// held.
    pub fn group_frames(&mut self, frames: &[ImageId]) -> CoreResult<PanoramaId> {
        self.ensure_idle()?;
        let before = self.document.roll.clone();
        let (id, changed) = self.document.roll.list_mut().group(frames)?;
        self.after_roll_change(&before, &changed);
        if !self.canvas_held {
            self.select_panorama(id)?;
        }
        Ok(id)
    }

    pub fn add_to_panorama(&mut self, frames: &[ImageId], target: PanoramaId) -> CoreResult<()> {
        self.ensure_idle()?;
        let before = self.document.roll.clone();
        let changed = self
            .document
            .roll
            .list_mut()
            .add_to_panorama(frames, target)?;
        self.after_roll_change(&before, &changed);
        Ok(())
    }

    /// Takes frames out of their panoramas.
    pub fn make_single(&mut self, frames: &[ImageId]) -> CoreResult<()> {
        self.ensure_idle()?;
        let before = self.document.roll.clone();
        let changed = self.document.roll.list_mut().make_single(frames)?;
        self.after_roll_change(&before, &changed);
        Ok(())
    }

    /// Moves a panorama before a list entry, or to the end of the list.
    pub fn move_panorama(&mut self, id: PanoramaId, before: Option<RollItem>) -> CoreResult<()> {
        self.ensure_idle()?;
        self.document.roll.list_mut().move_panorama(id, before)?;
        self.bump_revision();
        Ok(())
    }

    /// Moves frames before a list entry, or to the end of the list, as single
    /// photos.
    pub fn move_singles(&mut self, frames: &[ImageId], before: Option<RollItem>) -> CoreResult<()> {
        self.ensure_idle()?;
        let old = self.document.roll.clone();
        let changed = self.document.roll.list_mut().move_singles(frames, before)?;
        if changed.is_empty() {
            // Only the order is new, so the canvas stays as it is.
            self.bump_revision();
        } else {
            self.after_roll_change(&old, &changed);
        }
        Ok(())
    }

    pub fn ungroup(&mut self, id: PanoramaId) -> CoreResult<()> {
        self.ensure_idle()?;
        let before = self.document.roll.clone();
        self.document.roll.list_mut().ungroup(id)?;
        self.after_roll_change(&before, &[id]);
        Ok(())
    }

    /// Names a panorama. A blank name brings back its default name.
    pub fn rename_panorama(&mut self, id: PanoramaId, name: &str) {
        if self
            .document
            .roll
            .list_mut()
            .rename_panorama(id, name)
            .is_ok()
        {
            self.bump_revision();
        }
    }

    pub fn is_busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn running(&self) -> Option<&Running> {
        self.running.as_ref()
    }

    /// Marks the workbench busy. An error from before is out of date then.
    pub(crate) fn begin(&mut self, work: Running) -> CoreResult<()> {
        self.ensure_idle()?;
        self.running = Some(work);
        self.acknowledge_error();
        Ok(())
    }

    pub fn remove_image(&mut self, id: ImageId) -> CoreResult<()> {
        self.ensure_idle()?;
        let before = self.document.roll.clone();
        let owner = self.document.roll.panorama_of(id);
        self.document.roll.remove(id)?;
        self.after_roll_change(&before, owner.as_slice());
        if self.document.roll.is_empty() {
            self.set_status(WorkbenchStatus::Empty);
        } else {
            self.set_status(WorkbenchStatus::Ready("Removed photo.".to_owned()));
        }
        Ok(())
    }

    /// The frames a Remove command acts on: the selected frames, else the
    /// frame or those of the panorama on the canvas.
    pub fn removal_targets(&self, selection: &[ImageId]) -> Vec<ImageId> {
        if !selection.is_empty() {
            return selection.to_vec();
        }
        match self.shown {
            Some(RollItem::Panorama(id)) => self
                .document
                .roll
                .panorama(id)
                .map(|panorama| panorama.frames().to_vec())
                .unwrap_or_default(),
            Some(RollItem::Single(id)) => vec![id],
            None => Vec::new(),
        }
    }

    /// Removes frames and shows the photo next to them, so that the user can
    /// go on from there.
    pub fn remove_frames(&mut self, frames: &[ImageId]) -> CoreResult<()> {
        self.ensure_idle()?;
        let roll = &self.document.roll;
        if let Some(unknown) = frames.iter().find(|id| roll.get(**id).is_none()) {
            return Err(CoreError::UnknownImage(unknown.0));
        }
        let next = self.next_after_removal(frames);
        for id in frames.iter().collect::<BTreeSet<_>>() {
            self.remove_image(*id)?;
        }
        match next {
            Some(RollItem::Panorama(id)) => self.select_panorama(id),
            Some(RollItem::Single(id)) => self.select_image(id),
            None => Ok(()),
        }
    }

    /// The photo to show once `removed` is gone. A neighbor in the same
    /// panorama comes first, then the next one in the list.
    fn next_after_removal(&self, removed: &[ImageId]) -> Option<RollItem> {
        let groups: Vec<(Option<PanoramaId>, Vec<ImageId>)> = self
            .document
            .roll
            .list()
            .items()
            .into_iter()
            .filter_map(|item| match item {
                RollItem::Panorama(id) => {
                    let panorama = self.document.roll.panorama(id)?;
                    Some((Some(id), panorama.frames().to_vec()))
                }
                RollItem::Single(id) => Some((None, vec![id])),
            })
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
        self.document.clear();
        self.shown = None;
        self.crop_session = None;
        self.bump_revision();
        self.set_status(WorkbenchStatus::Empty);
    }

    /// Shows a frame.
    pub fn select_image(&mut self, id: ImageId) -> CoreResult<()> {
        if self.document.roll.get(id).is_none() {
            return Err(CoreError::UnknownImage(id.0));
        }
        self.shown = Some(id.into());
        self.bump_revision();
        Ok(())
    }

    /// Shows the stitched result of the active panorama.
    pub fn show_stitched(&mut self) -> CoreResult<()> {
        match self.active_panorama() {
            Some(id) if self.result().is_some() => self.select_panorama(id),
            _ => Err(CoreError::NoStitchResult),
        }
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
        self.set_status(WorkbenchStatus::Ready(message.into()));
    }

    /// Shows an error to the user. Work that runs goes on.
    pub fn report_error(&mut self, message: impl Into<String>) {
        self.set_status(WorkbenchStatus::Failed(message.into()));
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

    /// Drops the stitched results of the panoramas the roll reports as
    /// changed, what belongs to photos that are gone and the rough placements
    /// whose reference frame changed. When the shown photo is gone, a frame
    /// of that panorama shows, or the first of the roll.
    pub(crate) fn after_roll_change(&mut self, before: &Roll, changed: &[PanoramaId]) {
        self.document.follow_roll(before, changed);
        let roll = &self.document.roll;
        if let Some(gone) = self.shown.filter(|photo| !roll.has(*photo)) {
            let former = match gone {
                RollItem::Panorama(id) => before.panorama(id).map(Panorama::frames),
                RollItem::Single(_) => None,
            };
            let mut left = former.unwrap_or_default().iter().copied();
            self.shown = left
                .find(|id| roll.get(*id).is_some())
                .or_else(|| roll.images().first().map(|image| image.id))
                .map(RollItem::Single);
        }
        self.bump_revision();
    }

    /// Ends the current change, so that it is one step to undo. Call it when
    /// the user is not in the middle of a drag or of typing. Returns true when
    /// there was a change.
    pub fn settle(&mut self) -> bool {
        self.settle_changes(self.is_busy())
    }

    /// As [`Self::settle`], while frames load or panoramas stitch.
    pub fn settle_during_work(&mut self) -> bool {
        self.settle_changes(true)
    }

    fn settle_changes(&mut self, working: bool) -> bool {
        !self.is_cropping() && self.history.settle(&self.document, self.shown, working)
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo() && self.history_is_free()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo() && self.history_is_free()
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
        if let Some(step) = self.history.undo() {
            let (document, shown) = (step.document.clone(), step.left);
            self.go_to(document, shown, "Undid the last change.");
        }
    }

    pub fn redo(&mut self) {
        self.settle();
        if !self.can_redo() {
            return;
        }
        if let Some(step) = self.history.redo() {
            let (document, shown) = (step.document.clone(), step.arrived);
            self.go_to(document, shown, "Redid the last change.");
        }
    }

    fn go_to(&mut self, document: Document, shown: Option<RollItem>, message: &str) {
        self.document.restore(document);
        self.shown = shown;
        self.bump_revision();
        self.set_status(if self.document.roll.is_empty() {
            WorkbenchStatus::Empty
        } else {
            WorkbenchStatus::Ready(message.to_owned())
        });
    }

    pub(crate) fn set_status(&mut self, status: WorkbenchStatus) {
        self.status = status;
    }

    pub(crate) fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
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
    use stitch_domain::{CoreError, EditSettings, ImageId, StitchOptions, StitchProgress};

    use crate::fixtures::*;
    use crate::*;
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
        let shown = |workbench: &Workbench| workbench.shown_photo();

        // Singles: the next one, and at the end the one before.
        workbench.remove_frames(&ids[6..7]).unwrap();
        assert_eq!(shown(&workbench), Some(ids[7].into()));
        workbench.remove_frames(&ids[8..9]).unwrap();
        assert_eq!(shown(&workbench), Some(ids[7].into()));

        // In a panorama: a frame of it, also when it dissolves.
        workbench.remove_frames(&ids[2..3]).unwrap();
        assert_eq!(shown(&workbench), Some(ids[1].into()));
        workbench.remove_frames(&ids[1..2]).unwrap();
        assert_eq!(shown(&workbench), Some(ids[0].into()));
        assert_eq!(workbench.roll().panoramas().len(), 1);

        // The last single leaves the panorama, then nothing is left.
        workbench.remove_frames(&[ids[0], ids[5], ids[7]]).unwrap();
        assert_eq!(shown(&workbench), Some(second.into()));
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
        assert_eq!(workbench.shown_photo(), Some(second.into()));
        workbench.remove_frames(&ids[2..4]).unwrap();
        assert_eq!(workbench.shown_photo(), Some(ids[4].into()));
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
        assert!(workbench.document.result_of(a).is_none());
        assert!(workbench.document.result_of(b).is_none());
        assert!(workbench.document.result_of(c).is_some());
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
        assert!(workbench.document.result_of(b).is_some());

        let d = workbench.group_frames(&[ids[0], ids[1]]).unwrap();
        assert_eq!(workbench.active_panorama(), Some(d));
        assert!(workbench.document.result_of(b).is_some());
        assert!(workbench.document.result_of(c).is_some());

        workbench.ungroup(b).unwrap();
        assert_eq!(workbench.panorama_state(b), None);
        assert!(workbench.document.result_of(c).is_some());
        assert!(workbench.select_panorama(b).is_err());
    }

    #[test]
    fn add_select_remove_flow() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        assert_eq!(workbench.roll().len(), 3);
        assert_eq!(workbench.shown_photo(), Some(ImageId(1).into()));
        let id = workbench.roll().images()[2].id;
        workbench.select_image(id).unwrap();
        assert_eq!(workbench.shown_photo(), Some(id.into()));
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

        assert_eq!(workbench.begin_import(1), Err(CoreError::Busy));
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

        workbench.report_error("No overlap.");
        let error = WorkbenchStatus::Failed("No overlap.".to_owned());
        assert_eq!(workbench.status(), &error);
        workbench.acknowledge_error();
        assert!(matches!(workbench.status(), WorkbenchStatus::Ready(_)));
    }

    #[test]
    fn no_message_ends_the_work_that_runs() {
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo_with(2), 2);
        workbench.report_error("An old error.");
        let id = workbench.begin_stitch().unwrap().panorama;
        assert!(matches!(workbench.status(), WorkbenchStatus::Ready(_)));
        workbench.report_progress(StitchProgress {
            current: 1,
            total: 4,
        });

        workbench.notify("Saved.");
        workbench.report_error("The disk is full.");
        workbench.acknowledge_error();
        let running = Running::Stitch {
            panorama: id,
            fraction: 0.25,
        };
        assert_eq!(workbench.running(), Some(&running));
        assert_eq!(workbench.panorama_state(id), Some(StitchState::Stitching));

        workbench.finish_stitch(small_panorama());
        assert!(!workbench.is_busy());
        assert_eq!(workbench.panorama_state(id), Some(StitchState::Stitched));
    }

    #[test]
    fn actions_follow_the_roll_and_the_job() {
        let repo = repo_with(MAX_PANORAMA_FRAMES);
        let mut workbench = Workbench::new();
        assert!(!workbench.can_stitch());
        assert!(!workbench.can_export_photo());
        assert!(!workbench.has_preview());

        add(&mut workbench, &repo, 1);
        assert!(
            !workbench.can_stitch(),
            "one frame is a photo, not a panorama"
        );
        assert!(workbench.can_export_photo());
        assert!(workbench.has_preview());
        assert_eq!(
            workbench.begin_stitch().unwrap_err(),
            CoreError::PanoramaSize {
                max: MAX_PANORAMA_FRAMES
            }
        );

        let service = RollService::new(repo);
        workbench.import(&service, &["image-1.png"]);
        assert!(workbench.can_stitch());
        workbench.begin_stitch().unwrap();
        assert!(!workbench.can_stitch());
        assert!(!workbench.can_export_photo());
        workbench.finish_stitch(small_panorama());

        let rest: Vec<String> = (2..MAX_PANORAMA_FRAMES)
            .map(|index| format!("image-{index}.png"))
            .collect();
        workbench.import(&service, &rest);
        assert_eq!(workbench.roll().len(), MAX_PANORAMA_FRAMES);
    }
}
