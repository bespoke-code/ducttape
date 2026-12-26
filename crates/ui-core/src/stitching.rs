//! Stitch jobs, their results and the stitch commands of the workbench.

use std::collections::HashMap;
use std::sync::Arc;

use stitch_application::{AppConfig, RollService, StitchService};
use stitch_domain::{
    CoreError, CoreResult, Homography, ImageId, PanoramaId, ProgressSink, RgbaImage, RollItem,
    RoughPlacement, SourceImage, StitchOptions, StitchProgress, StitchResult,
};

use crate::running::Running;
use crate::view::{PreviewTarget, StitchState, WorkbenchStatus};
use crate::workbench::Workbench;

/// An immutable job handed to a background worker.
#[derive(Clone, Debug)]
pub struct StitchJob {
    pub panorama: PanoramaId,
    pub images: Vec<SourceImage>,
    pub options: StitchOptions,
    /// Rough source-to-reference placements used when automatic matching fails.
    pub manual: Vec<Option<Homography>>,
    /// Clockwise rotation per image, in degrees.
    pub rotations: Vec<f32>,
    pub revision: u64,
}

impl StitchJob {
    /// Stitches the frames and moves the full panorama out of memory, on the
    /// thread of the caller.
    pub fn run(
        &self,
        stitch_service: &StitchService,
        roll_service: &RollService,
        progress: &dyn ProgressSink,
    ) -> CoreResult<StitchedPanorama> {
        let result = stitch_service.stitch(
            &self.images,
            &self.rotations,
            &self.manual,
            &self.options,
            progress,
        )?;
        Ok(StitchedPanorama::store(result, roll_service))
    }
}

/// What a panorama has besides its [`crate::photo::Photo`]: the result of the
/// stitch and how far it is.
#[derive(Clone, Debug, Default)]
pub(crate) struct Stitch {
    pub(crate) result: Option<StitchedPanorama>,
    pub(crate) state: StitchState,
}

impl Stitch {
    pub(crate) fn invalidate(&mut self) {
        self.result = None;
        self.state = StitchState::NotStitched;
    }

    /// The state without the worker that stitches it or will do so.
    pub(crate) fn stop(&mut self) {
        if matches!(self.state, StitchState::Queued | StitchState::Stitching) {
            self.state = if self.result.is_some() {
                StitchState::Stitched
            } else {
                StitchState::NotStitched
            };
        }
    }
}

/// A stitched panorama. Its scan keeps the full image on disk and only a
/// preview in memory, as for frames.
#[derive(Clone, Debug)]
pub struct StitchedPanorama {
    pub scan: stitch_domain::Scan,
    /// Stays in memory and shows while the preview decodes.
    pub thumbnail: Arc<RgbaImage>,
    pub placements: Vec<stitch_domain::ImagePlacement>,
    pub diagnostics: stitch_domain::StitchDiagnostics,
}

impl StitchedPanorama {
    /// Writes the full image to the cache directory of `service` and drops
    /// it from memory. When the write fails, the image stays in memory.
    fn store(result: StitchResult, service: &RollService) -> Self {
        let thumbnail = Arc::new(
            result
                .image
                .resized_to_fit(AppConfig::default().scan.thumbnail_size),
        );
        let scan = service
            .store_panorama(&result.image)
            .unwrap_or_else(|error| {
                log::warn!("cannot write the panorama to the cache directory: {error}");
                stitch_domain::Scan::decoded(result.image.clone())
            });
        Self {
            scan,
            thumbnail,
            placements: result.placements,
            diagnostics: result.diagnostics,
        }
    }
}

impl Workbench {
    pub fn panorama_state(&self, id: PanoramaId) -> Option<StitchState> {
        self.roll.panorama(id)?;
        Some(
            self.stitches
                .get(&id)
                .map(|stitch| stitch.state.clone())
                .unwrap_or_default(),
        )
    }

    pub(crate) fn panorama_result(&self, id: PanoramaId) -> Option<&StitchedPanorama> {
        self.stitches
            .get(&id)
            .and_then(|stitch| stitch.result.as_ref())
    }

    /// Panoramas a batch stitch works on, in list order.
    pub fn unstitched_panoramas(&self) -> Vec<PanoramaId> {
        self.roll
            .panoramas()
            .iter()
            .map(|panorama| panorama.id())
            .filter(|id| self.panorama_state(*id) != Some(StitchState::Stitched))
            .collect()
    }

    /// Marks panoramas as waiting for a batch stitch.
    pub fn queue_panoramas(&mut self, ids: &[PanoramaId]) {
        for id in ids {
            if self.roll.panorama(*id).is_some() {
                self.stitches.entry(*id).or_default().state = StitchState::Queued;
            }
        }
    }

    /// Clears the waiting state of panoramas a batch did not reach.
    pub fn cancel_queue(&mut self) {
        for stitch in self.stitches.values_mut() {
            if stitch.state == StitchState::Queued {
                stitch.stop();
            }
        }
    }

    /// Frames the stitch commands work on: the active panorama, or the whole
    /// roll while it has no panorama.
    pub(crate) fn stitch_frames(&self) -> Vec<ImageId> {
        match self.active.and_then(|id| self.roll.panorama(id)) {
            Some(panorama) => panorama.frames().to_vec(),
            None if self.roll.panoramas().is_empty() && self.roll.len() >= 2 => {
                self.roll.images().iter().map(|image| image.id).collect()
            }
            None => Vec::new(),
        }
    }

    /// Rough placements of the stitch frames, relative to their first frame.
    pub fn manual_placements(&self) -> HashMap<ImageId, Homography> {
        self.stitch_frames()
            .iter()
            .skip(1)
            .filter_map(|id| Some((*id, *self.manual.get(id)?)))
            .collect()
    }

    pub(crate) fn placements_of(&self, frames: &[ImageId]) -> Vec<Option<Homography>> {
        frames
            .iter()
            .enumerate()
            .map(|(index, id)| {
                if index == 0 {
                    None
                } else {
                    self.manual.get(id).copied()
                }
            })
            .collect()
    }

    /// Stores a rough placement of a stitch frame other than the first.
    /// Non-finite transforms are ignored.
    pub fn set_manual_placement(&mut self, id: ImageId, homography: Homography) {
        let frames = self.stitch_frames();
        if frames.first() == Some(&id) || !frames.contains(&id) || !homography.is_finite() {
            return;
        }
        self.manual.insert(id, homography);
    }

    /// Forgets the rough placements of the stitch frames.
    pub fn clear_manual_placements(&mut self) {
        for id in self.stitch_frames() {
            self.manual.remove(&id);
        }
    }

    pub fn can_stitch(&self) -> bool {
        !self.stitch_frames().is_empty() && !self.is_busy()
    }

    pub fn update_options(&mut self, options: StitchOptions) {
        let options = options.sanitized();
        if options == self.options || self.is_busy() {
            return;
        }
        self.options = options;
        let mut dropped = false;
        for stitch in self.stitches.values_mut() {
            dropped |= stitch.result.is_some();
            stitch.invalidate();
        }
        if dropped && self.preview_target == PreviewTarget::Stitched {
            self.preview_selection();
        }
        self.set_status(WorkbenchStatus::Ready(
            "Settings changed. Stitch again to apply them.".to_owned(),
        ));
    }

    /// Stitches the active panorama. While the roll has no panorama, all of
    /// its frames become one.
    pub fn begin_stitch(&mut self) -> CoreResult<StitchJob> {
        if self.roll.is_empty() {
            return Err(CoreError::EmptyRoll);
        }
        self.ensure_idle()?;
        let id = match self.active.filter(|id| self.roll.panorama(*id).is_some()) {
            Some(id) => id,
            None if self.roll.panoramas().is_empty() => {
                let frames: Vec<ImageId> = self.roll.images().iter().map(|i| i.id).collect();
                self.group_frames(&frames)?
            }
            None => return Err(CoreError::NoStitchResult),
        };
        self.begin_stitch_panorama(id)
    }

    /// Creates a snapshot of one panorama for a background worker and marks
    /// the workbench busy.
    pub fn begin_stitch_panorama(&mut self, id: PanoramaId) -> CoreResult<StitchJob> {
        self.ensure_idle()?;
        let frames = self
            .roll
            .panorama(id)
            .ok_or(CoreError::UnknownPanorama(id.0))?
            .frames()
            .to_vec();
        let images: Vec<SourceImage> = frames
            .iter()
            .filter_map(|frame| self.roll.get(*frame).cloned())
            .collect();
        let manual = self.placements_of(&frames);
        let rotations = frames
            .iter()
            .map(|frame| self.photo_edits(*frame).rotation)
            .collect();
        self.begin(Running::Stitch {
            panorama: id,
            fraction: 0.0,
        })?;
        self.stitches.entry(id).or_default().state = StitchState::Stitching;
        Ok(StitchJob {
            panorama: id,
            images,
            options: self.options.clone(),
            manual,
            rotations,
            revision: self.revision,
        })
    }

    pub fn report_progress(&mut self, progress: StitchProgress) {
        if let Some(Running::Stitch { fraction, .. }) = &mut self.running {
            *fraction = progress.fraction();
        }
    }

    /// Ends the stitch that runs and names its panorama.
    fn end_stitch(&mut self) -> Option<PanoramaId> {
        let Some(Running::Stitch { panorama, .. }) = self.running else {
            return None;
        };
        self.running = None;
        Some(panorama)
    }

    /// Stores the result of the running stitch.
    pub fn finish_stitch(&mut self, result: impl Into<StitchedPanorama>) {
        let result = result.into();
        let Some(id) = self.end_stitch() else {
            return;
        };
        if self.roll.panorama(id).is_none() {
            return;
        }
        let name = self.roll.panorama_name(id).unwrap_or_default();
        log_stitch(&name, &result);
        let by_hand = !result.diagnostics.placed_by_hand.is_empty();
        let look = self.first_look(id);
        let stitch = self.stitches.entry(id).or_default();
        let photo = self.photos.entry(id.into()).or_insert(look);
        let size = |result: &StitchedPanorama| (result.scan.width(), result.scan.height());
        if stitch.result.as_ref().map(size) != Some(size(&result)) {
            photo.edits.crop = None;
        }
        stitch.result = Some(result);
        stitch.state = StitchState::Stitched;
        self.unreadable_previews
            .retain(|(item, _)| *item != RollItem::Panorama(id));
        if !self.canvas_held && (self.active.is_none() || self.active == Some(id)) {
            self.active = Some(id);
            self.preview_target = PreviewTarget::Stitched;
        }
        self.bump_revision();
        self.set_status(WorkbenchStatus::Ready(if by_hand {
            format!("Stitched {name} as arranged by hand.")
        } else {
            format!("Stitched {name}.")
        }));
    }

    /// Marks the running panorama as failed.
    pub fn fail_stitch(&mut self, message: impl Into<String>) {
        self.fail_running(message.into(), None);
    }

    /// Marks the running panorama as failed because of `error`. Frames that
    /// do not overlap are a normal result, so the status says so in plain
    /// words.
    pub fn fail_stitch_error(&mut self, error: &CoreError) {
        let reason =
            matches!(error, CoreError::NotEnoughOverlap(_)).then_some("the frames do not overlap");
        self.fail_running(error.to_string(), reason);
    }

    fn fail_running(&mut self, message: String, reason: Option<&str>) {
        let Some(id) = self.end_stitch() else {
            return;
        };
        let name = self.roll.panorama_name(id).unwrap_or_default();
        log::warn!("could not stitch '{name}': {message}");
        if self.roll.panorama(id).is_some() {
            self.stitches.entry(id).or_default().state = StitchState::Failed(message);
        }
        self.set_status(WorkbenchStatus::Ready(match reason {
            Some(reason) => format!("{name} could not be stitched: {reason}."),
            None => format!("{name} could not be stitched."),
        }));
    }

    /// Frames shown in Rough Arrange: the active panorama, or the whole roll
    /// while it has no panorama.
    pub fn arrange_frames(&self) -> Vec<ImageId> {
        match self.active {
            Some(id) => self
                .roll
                .panorama(id)
                .map(|panorama| panorama.frames().to_vec())
                .unwrap_or_default(),
            None if self.roll.panoramas().is_empty() => {
                self.roll.images().iter().map(|image| image.id).collect()
            }
            None => Vec::new(),
        }
    }

    /// Pixel size of frame `id` after its rotation, as Rough Arrange
    /// places it.
    pub fn arranged_size(&self, id: ImageId) -> Option<(f32, f32)> {
        let image = self.roll.get(id)?;
        let (width, height) = RgbaImage::rotated_dimensions(
            image.width(),
            image.height(),
            self.photo_edits(id).rotation,
        );
        Some((width as f32, height as f32))
    }

    /// The rough placement of frame `id` relative to the first stitch frame.
    pub fn rough_placement(&self, id: ImageId) -> Option<RoughPlacement> {
        let homography = self.manual_placements().get(&id).copied()?;
        RoughPlacement::of_homography(&homography, self.arranged_size(id)?)
    }

    /// Replaces the rough placements of the stitch frames. The first frame
    /// is the reference and keeps no placement.
    pub fn set_rough_placements(&mut self, placements: &[(ImageId, RoughPlacement)]) {
        self.clear_manual_placements();
        for (id, placement) in placements.iter().skip(1) {
            if let Some(size) = self.arranged_size(*id) {
                self.set_manual_placement(*id, placement.homography(size));
            }
        }
    }
}

/// Stitch internals go to the log, never to the status line.
pub(crate) fn log_stitch(name: &str, result: &StitchedPanorama) {
    let pairs = &result.diagnostics.pairs;
    log::info!(
        "stitched '{name}': {}x{} from {} images in {:.1}s ({} matches, {} inliers)",
        result.diagnostics.output_width,
        result.diagnostics.output_height,
        result.placements.len(),
        result.diagnostics.duration_ms as f64 / 1000.0,
        pairs.iter().map(|pair| pair.num_matches).sum::<usize>(),
        pairs
            .iter()
            .filter(|pair| pair.used_for_alignment)
            .map(|pair| pair.num_inliers)
            .sum::<usize>(),
    );
    for pair in pairs {
        log::debug!(
            "pair {} -> {}: {} matches, {} inliers, {:.2} px rms, used: {}",
            pair.from,
            pair.to,
            pair.num_matches,
            pair.num_inliers,
            pair.rms_error,
            pair.used_for_alignment
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use std::sync::Arc;

    use stitch_application::RollService;
    use stitch_domain::{
        CoreError, EditSettings, Homography, ImageId, ImageLocator, RgbaImage, StitchOptions,
        StitchResult,
    };

    use crate::fixtures::*;
    use crate::*;
    use stitch_domain::RoughPlacement;
    use stitch_storage::PanoramaFiles;

    /// Two flat frames of 40 x 30 in a panorama. They only stitch, 70 pixels
    /// wide, with the rough placement of the second frame.
    fn flat_pair(rough_placement: bool) -> (Workbench, Arc<MemoryRepo>) {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        if rough_placement {
            let second = frame_ids(&workbench)[1];
            workbench.set_manual_placement(second, Homography::translation(30.0, 0.0));
        }
        (workbench, repo)
    }

    #[test]
    fn a_stitch_keeps_the_panorama_on_disk_and_exports_it_in_full() {
        let (mut workbench, repo) = flat_pair(true);
        let cache = tempfile::tempdir().unwrap();
        let service = RollService::new(repo.clone())
            .with_panorama_store(Arc::new(PanoramaFiles::in_folder(cache.path())));
        stitch_now(&mut workbench, &service).unwrap();

        let id = workbench.active_panorama().unwrap();
        assert_eq!(workbench.panorama_state(id), Some(StitchState::Stitched));
        assert!(!workbench.is_busy());
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 1);
        let scan = &workbench.result().unwrap().scan;
        assert!(scan.cached_preview(70).is_none(), "no full image in memory");
        workbench
            .export(&service, &ImageLocator::new("panorama.png"))
            .unwrap();
        let saved = repo.saved.lock().unwrap();
        assert_eq!((saved[0].1.width(), saved[0].1.height()), (70, 30));
    }

    #[test]
    fn a_failed_stitch_reports_why_and_stores_nothing() {
        let (mut workbench, repo) = flat_pair(false);
        let cache = tempfile::tempdir().unwrap();
        let service = RollService::new(repo)
            .with_panorama_store(Arc::new(PanoramaFiles::in_folder(cache.path())));
        let error = stitch_now(&mut workbench, &service).unwrap_err();

        let id = workbench.active_panorama().unwrap();
        assert_eq!(
            workbench.panorama_state(id),
            Some(StitchState::Failed(error.to_string()))
        );
        assert!(!workbench.is_busy());
        assert!(workbench.result().is_none());
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_panorama_stays_in_memory_when_its_file_cannot_be_written() {
        let (mut workbench, repo) = flat_pair(true);
        let not_a_folder = tempfile::NamedTempFile::new().unwrap();
        let service = RollService::new(repo)
            .with_panorama_store(Arc::new(PanoramaFiles::in_folder(not_a_folder.path())));
        stitch_now(&mut workbench, &service).unwrap();
        let scan = &workbench.result().unwrap().scan;
        assert_eq!(scan.decode().unwrap().width(), 70);
    }

    #[test]
    fn batch_stitch_reports_each_panorama_on_its_own() {
        let repo = repo_with(6);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 6);
        let ids = frame_ids(&workbench);
        let a = workbench.group_frames(&ids[0..2]).unwrap();
        let b = workbench.group_frames(&ids[2..4]).unwrap();
        let c = workbench.group_frames(&ids[4..6]).unwrap();
        workbench.rename_panorama(a, "Lake at Dusk");

        let queue = workbench.unstitched_panoramas();
        assert_eq!(queue, [a, b, c]);
        workbench.queue_panoramas(&queue);
        assert_eq!(workbench.panorama_state(c), Some(StitchState::Queued));

        let job = workbench.begin_stitch_panorama(a).unwrap();
        assert_eq!((job.panorama, job.images.len()), (a, 2));
        assert_eq!(workbench.panorama_state(a), Some(StitchState::Stitching));
        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.panorama_state(a), Some(StitchState::Stitched));
        assert_eq!(workbench.panorama_state(b), Some(StitchState::Queued));
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Ready("Stitched Lake at Dusk.".to_owned())
        );

        workbench.begin_stitch_panorama(b).unwrap();
        workbench.fail_stitch("no overlap");
        assert_eq!(
            workbench.panorama_state(b),
            Some(StitchState::Failed("no overlap".to_owned()))
        );
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Ready("FSC_002 could not be stitched.".to_owned())
        );
        assert!(workbench.panorama_result(a).is_some());
        assert_eq!(workbench.panorama_state(c), Some(StitchState::Queued));

        workbench.cancel_queue();
        assert_eq!(workbench.panorama_state(c), Some(StitchState::NotStitched));
        assert_eq!(workbench.unstitched_panoramas(), [b, c]);
    }

    #[test]
    fn frames_without_overlap_fail_with_a_plain_status() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let ids = frame_ids(&workbench);
        let panorama = workbench.group_frames(&ids).unwrap();

        workbench.begin_stitch_panorama(panorama).unwrap();
        workbench.fail_stitch_error(&CoreError::NotEnoughOverlap("FSC_002".to_owned()));
        assert_eq!(
            workbench.panorama_state(panorama),
            Some(StitchState::Failed(
                "'FSC_002' does not overlap the other frames".to_owned()
            ))
        );
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Ready(
                "FSC_001 could not be stitched: the frames do not overlap.".to_owned()
            )
        );

        workbench.begin_stitch_panorama(panorama).unwrap();
        workbench.fail_stitch_error(&CoreError::Homography("degenerate".to_owned()));
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Ready("FSC_001 could not be stitched.".to_owned())
        );
    }

    #[test]
    fn busy_state_blocks_a_second_job() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let job = workbench.begin_stitch().unwrap();
        assert_eq!(job.images.len(), 2);
        assert!(workbench.is_busy());
        assert!(workbench.begin_stitch().is_err());
        workbench.fail_stitch("cancelled");
        assert!(!workbench.is_busy());
    }

    #[test]
    fn panorama_keeps_tone_edits_across_restitches() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let id = workbench.selected().unwrap();
        workbench.update_photo_edits(
            id,
            EditSettings {
                invert: true,
                crop: Some(stitch_domain::CropRect {
                    x: 1,
                    y: 1,
                    width: 4,
                    height: 4,
                }),
                ..EditSettings::default()
            },
        );
        let result = |width, height| StitchResult {
            image: Arc::new(RgbaImage::from_fn(width, height, |_, _| [10, 20, 30, 255])),
            placements: Vec::new(),
            diagnostics: stitch_domain::StitchDiagnostics::default(),
        };
        stitch(&mut workbench, result(8, 8));
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert!(panorama.crop.is_none());

        workbench.update_current_edits(EditSettings {
            invert: true,
            crop: Some(stitch_domain::CropRect {
                x: 2,
                y: 2,
                width: 4,
                height: 4,
            }),
            ..EditSettings::default()
        });
        stitch(&mut workbench, result(8, 8));
        assert!(workbench.current_edits().crop.is_some());

        stitch(&mut workbench, result(12, 8));
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert!(panorama.crop.is_none());
    }

    #[test]
    fn a_stitched_panorama_stays_on_disk_until_it_is_dropped() {
        let repo = repo_with(4);
        let cache = tempfile::tempdir().unwrap();
        let service = RollService::new(repo.clone())
            .with_panorama_store(Arc::new(PanoramaFiles::in_folder(cache.path())));
        let files = || std::fs::read_dir(cache.path()).unwrap().count();
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        let a = workbench.group_frames(&ids[0..2]).unwrap();
        let b = workbench.group_frames(&ids[2..4]).unwrap();
        let canvas = Arc::new(RgbaImage::from_fn(5000, 40, |_, _| [10, 20, 30, 255]));
        let stitch_on_disk = |workbench: &mut Workbench, id| {
            workbench.begin_stitch_panorama(id).unwrap();
            let result = StitchResult {
                image: canvas.clone(),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            };
            workbench.finish_stitch(StitchedPanorama::store(result, &service));
        };

        stitch_on_disk(&mut workbench, a);
        workbench.select_panorama(a).unwrap();
        assert_eq!(
            Arc::strong_count(&canvas),
            1,
            "the workbench keeps no full image"
        );
        assert_eq!(files(), 1);
        let preview = shown_unedited(&workbench).unwrap();
        assert_eq!(preview.size, (5000, 40));
        assert!(preview.image.width() < 5000);
        assert_eq!(
            workbench
                .scan_of(workbench.shown_photo().unwrap())
                .unwrap()
                .decode()
                .unwrap()
                .pixels(),
            canvas.pixels()
        );

        // Without its preview in memory, the panorama shows its thumbnail
        // and never reads the file itself.
        workbench.set_preview_size(1024);
        let thumbnail = shown_unedited(&workbench).unwrap();
        assert_eq!(thumbnail.image.width(), 320);
        assert_eq!(thumbnail.size, (5000, 40));
        let (item, scan, size) = workbench.pending_preview().unwrap();
        assert_eq!((item, size), (RollItem::Panorama(a), 1024));
        workbench.preview_failed(item, size);
        assert!(workbench.pending_preview().is_none());
        scan.preview(size).unwrap();
        workbench.preview_ready(item);
        assert_eq!(shown_unedited(&workbench).unwrap().image.width(), 1024);
        workbench.preview_failed(item, size);
        drop(scan);

        stitch_on_disk(&mut workbench, a);
        assert!(
            workbench.pending_preview().is_some(),
            "a new stitch forgets that the old file was unreadable"
        );
        assert_eq!(files(), 1, "a new stitch deletes the old file");
        stitch_on_disk(&mut workbench, b);
        assert_eq!(files(), 2);
        workbench.ungroup(b).unwrap();
        assert_eq!(files(), 1);
        workbench.clear();
        assert_eq!(files(), 0);
    }

    #[test]
    fn rough_placements_travel_with_the_job() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        let placement = Homography::translation(12.0, 4.0);
        workbench.set_manual_placement(ids[1], placement);
        workbench.set_manual_placement(ids[2], placement);
        let job = workbench.begin_stitch().unwrap();
        assert_eq!(job.manual, vec![None, Some(placement), Some(placement)]);
        workbench.fail_stitch("cancelled");

        // The second frame becomes the reference, so every placement is stale.
        workbench.make_single(&[ids[0]]).unwrap();
        assert!(workbench.manual_placements().is_empty());
    }

    #[test]
    fn rotation_reaches_the_job_and_the_unedited_preview() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        workbench.update_photo_edits(
            first,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        let preview = shown_unedited(&workbench).unwrap();
        assert_eq!((preview.image.width(), preview.image.height()), (30, 40));
        let job = workbench.begin_stitch().unwrap();
        assert_eq!(job.rotations, vec![90.0, 0.0]);
    }

    #[test]
    fn changing_a_rotation_drops_the_stale_rough_placement() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids: Vec<ImageId> = workbench.roll().images().iter().map(|i| i.id).collect();
        let placement = Homography::translation(12.0, 4.0);
        workbench.set_manual_placement(ids[1], placement);
        workbench.set_manual_placement(ids[2], placement);
        let rotated = EditSettings {
            rotation: 90.0,
            ..EditSettings::default()
        };

        workbench.update_photo_edits(ids[1], rotated.clone());
        assert_eq!(
            workbench.manual_placements(),
            HashMap::from([(ids[2], placement)])
        );

        workbench.update_photo_edits(ids[0], rotated);
        assert!(workbench.manual_placements().is_empty());
    }

    #[test]
    fn changing_options_drops_the_result() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        stitch(&mut workbench, small_panorama());
        workbench.update_options(workbench.options().clone());
        assert!(workbench.result().is_some());

        let options = StitchOptions {
            max_features: 1000,
            ..workbench.options().clone()
        };
        workbench.update_options(options.clone());
        assert!(workbench.result().is_none());
        assert_eq!(workbench.options(), &options);
    }

    #[test]
    fn rough_placements_ignore_bad_input_and_can_be_cleared() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let second = workbench.roll().images()[1].id;
        let first = workbench.roll().images()[0].id;
        workbench.set_manual_placement(second, Homography::translation(f64::NAN, 0.0));
        assert!(workbench.manual_placements().is_empty());

        let placement = Homography::translation(12.0, 4.0);
        workbench.set_manual_placement(first, placement);
        workbench.set_manual_placement(second, placement);
        assert_eq!(
            workbench.manual_placements(),
            HashMap::from([(second, placement)])
        );
        workbench.clear_manual_placements();
        assert!(workbench.manual_placements().is_empty());
    }

    #[test]
    fn panorama_does_not_inherit_the_source_rotation() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let id = workbench.selected().unwrap();
        workbench.update_photo_edits(
            id,
            EditSettings {
                invert: true,
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        stitch(
            &mut workbench,
            StitchResult {
                image: Arc::new(RgbaImage::from_fn(10, 20, |_, _| [1, 2, 3, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert_eq!(panorama.rotation, 0.0);
    }

    #[test]
    fn rough_arrange_shows_the_active_panorama_or_the_whole_roll() {
        let repo = repo_with(4);
        let mut workbench = Workbench::new();
        assert!(workbench.arrange_frames().is_empty());
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        assert_eq!(workbench.arrange_frames(), ids);
        let id = workbench.group_frames(&[ids[3], ids[1]]).unwrap();
        assert_eq!(workbench.arrange_frames(), [ids[1], ids[3]]);
        workbench.select_image(ids[0]).unwrap();
        assert_eq!(workbench.active_panorama(), Some(id));
        workbench.ungroup(id).unwrap();
        assert_eq!(workbench.arrange_frames(), ids);
    }

    #[test]
    fn rough_placements_use_the_rotated_frame_size() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        let mut edits = workbench.photo_edits(ids[1]);
        edits.rotation = 90.0;
        workbench.update_photo_edits(ids[1], edits);
        assert_eq!(workbench.arranged_size(ids[0]), Some((40.0, 30.0)));
        assert_eq!(workbench.arranged_size(ids[1]), Some((30.0, 40.0)));
        assert_eq!(workbench.arranged_size(ImageId(99)), None);

        let placement = |x, rotation| RoughPlacement {
            x,
            y: 4.0,
            rotation,
            zoom: 1.0,
        };
        workbench.set_rough_placements(&[
            (ids[0], placement(1.0, 0.0)),
            (ids[1], placement(32.0, 0.0)),
            (ids[2], placement(60.0, 90.0)),
        ]);
        // The first frame is the reference and keeps no placement.
        assert_eq!(workbench.rough_placement(ids[0]), None);
        assert_eq!(
            workbench.rough_placement(ids[1]),
            Some(placement(32.0, 0.0))
        );
        assert_eq!(
            workbench.manual_placements()[&ids[1]],
            Homography::translation(32.0, 4.0)
        );
        assert_eq!(
            workbench.rough_placement(ids[2]),
            Some(placement(60.0, 90.0))
        );

        workbench.set_rough_placements(&[(ids[0], placement(0.0, 0.0))]);
        assert!(workbench.manual_placements().is_empty());
    }

    #[test]
    fn a_panorama_keeps_its_own_look_in_the_next_stitch() {
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo_with(3), 3);
        let ids = frame_ids(&workbench);
        let negative = EditSettings {
            invert: true,
            ..EditSettings::default()
        };
        workbench.update_photo_edits(ids[0], negative.clone());
        let id = workbench.group_frames(&ids[..2]).unwrap();
        stitch_panorama(&mut workbench, id);
        assert_eq!(workbench.photo_edits(id), negative);

        workbench.update_photo_edits(id, EditSettings::default());
        stitch_panorama(&mut workbench, id);
        assert_eq!(workbench.photo_edits(id), EditSettings::default());

        // The crop does not fit the panorama with one more frame.
        let cropped = EditSettings {
            exposure: 0.5,
            crop: Some(stitch_domain::CropRect {
                x: 1,
                y: 1,
                width: 4,
                height: 4,
            }),
            ..EditSettings::default()
        };
        workbench.update_photo_edits(id, cropped);
        workbench.add_to_panorama(&ids[2..], id).unwrap();
        stitch_panorama(&mut workbench, id);
        let edits = workbench.photo_edits(id);
        assert_eq!((edits.crop, edits.exposure), (None, 0.5));
    }
}
