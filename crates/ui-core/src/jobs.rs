//! Work that runs off the UI thread: folder reads, imports, preview decodes,
//! stitches, batch stitches and exports.
//!
//! Each job is [`Background`] work. The UI calls [`Jobs::poll`] once per
//! frame; it hands the results to the [`Workbench`]. Workers wake the UI when
//! they have news, so a UI that sleeps between frames draws the next one.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use stitch_application::{
    FrameLoad, ImportPlan, MemoryLimits, RollService, StitchService, StitchingConfig,
};
use stitch_domain::{
    CoreError, CoreResult, ImageLocator, PanoramaId, RollItem, SaveFormat, SaveOptions, Scan,
    StitchProgress, UNTITLED_ROLL,
};

use crate::background::{Background, News, Wake};
use crate::export::ExportJob;
use crate::photo::StitchedPanorama;
use crate::running::Running;
use crate::stitching::StitchJob;
use crate::view::StitchState;
use crate::workbench::{plural, PhotoVersion, Workbench};

const RAW_NOT_SUPPORTED: &str =
    "RAW files are not supported yet. Convert them to TIFF, JPEG or PNG first.";
const CRASHED: &str = "the import stopped unexpectedly";

/// Loads the frames of an import in the background. Frames that finish
/// early wait in `ready` so they join the roll in file order.
struct Import {
    /// Tells each frame with its index in `names`.
    worker: Option<Background<(), (usize, FrameLoad)>>,
    cancel: Arc<AtomicBool>,
    names: Vec<String>,
    ready: BTreeMap<usize, FrameLoad>,
    next: usize,
}

impl Import {
    /// Takes the frames that arrived. Returns true when the worker is done.
    fn receive(&mut self) -> bool {
        while let Some(news) = Background::poll(&mut self.worker) {
            match news {
                News::Progress((index, frame)) => {
                    self.ready.insert(index, frame);
                }
                News::Done(()) => {}
                News::Crashed => {
                    for index in self.next..self.names.len() {
                        let lost = || Err(CoreError::InvalidValue(CRASHED.to_owned()));
                        self.ready.entry(index).or_insert_with(lost);
                    }
                }
            }
        }
        self.worker.is_none()
    }

    /// The next frame in file order with its file name. Once the worker is
    /// done, frames after a gap left by a stop also come, still in order.
    fn next_frame(&mut self, done: bool) -> Option<(String, FrameLoad)> {
        let (&index, _) = self.ready.first_key_value()?;
        if index != self.next && !done {
            return None;
        }
        let (index, result) = self.ready.pop_first()?;
        self.next = index + 1;
        Some((self.names.get(index).cloned().unwrap_or_default(), result))
    }
}

/// Panoramas waiting for a batch stitch, stitched one after the other.
struct Batch {
    queue: VecDeque<PanoramaId>,
    total: usize,
}

/// Finds the scans in chosen files and folders, which can be on a slow card
/// or network drive.
struct ImportPlanner {
    worker: Option<Background<ImportPlan>>,
    /// The folder the user opened, for the message when it has no scans.
    folder: Option<PathBuf>,
}

enum ExportEnd {
    /// Nothing was written because these files exist.
    WouldReplace(Vec<String>),
    /// What to tell the user.
    Done(Result<String, String>),
}

struct Export {
    /// Tells how many files are written.
    worker: Option<Background<ExportEnd, usize>>,
    /// What the files show when all of them are written.
    photos: Vec<(RollItem, PhotoVersion)>,
}

/// The decode of one preview: the photo, the preview size and the worker,
/// which tells if the decode succeeded.
struct PreviewDecode {
    item: RollItem,
    size: u32,
    worker: Option<Background<bool>>,
}

/// What [`Jobs::poll`] changed that the UI shows apart from the workbench.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Polled {
    /// Scans started to import, so the roll changes from now on.
    pub import_started: bool,
    /// The roll export wrote nothing because it would replace these files.
    pub files_to_replace: Vec<String>,
}

/// The background work of one roll.
pub struct Jobs {
    roll_service: RollService,
    stitch_service: StitchService,
    wake: Wake,
    release_memory: Wake,
    stitch: Option<Background<CoreResult<StitchedPanorama>, StitchProgress>>,
    import: Option<Import>,
    batch: Option<Batch>,
    preview_decode: Option<PreviewDecode>,
    export: Option<Export>,
    /// Imports in the order they were asked for. They wait until the
    /// workbench is idle, so a panorama always belongs to the frames it was
    /// stitched from.
    planners: VecDeque<ImportPlanner>,
    was_busy: bool,
}

impl Jobs {
    /// `release_memory` gives freed decode buffers back to the system; it
    /// runs when an import, a stitch, a batch stitch or an export ends.
    pub fn new(
        roll_service: RollService,
        stitch_service: StitchService,
        wake: Wake,
        release_memory: Wake,
    ) -> Self {
        Self {
            roll_service,
            stitch_service,
            wake,
            release_memory,
            stitch: None,
            import: None,
            batch: None,
            preview_decode: None,
            export: None,
            planners: VecDeque::new(),
            was_busy: false,
        }
    }

    /// Applies new memory limits to the loads that start from now on.
    pub fn reconfigure(&mut self, limits: MemoryLimits) {
        self.roll_service.reconfigure(limits);
    }

    /// Applies to the stitches that start from now on.
    pub fn configure_stitching(&mut self, config: StitchingConfig) {
        self.stitch_service.configure(config);
    }

    /// Takes the results of the workers, starts the next batch stitch, the
    /// preview decode the canvas needs and the scans that waited, then
    /// releases memory when all work has ended.
    pub fn poll(&mut self, workbench: &mut Workbench) -> Polled {
        self.poll_stitch(workbench);
        self.poll_import(workbench);
        self.poll_preview_decode(workbench);
        let polled = Polled {
            files_to_replace: self.poll_export(workbench),
            import_started: self.poll_planners(workbench),
        };
        self.release_memory_when_idle(workbench);
        polled
    }

    // ----- import -----

    /// Adds scans and folders of scans to the roll in the background, when
    /// the workbench is idle.
    pub fn add(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let service = self.roll_service.clone();
        self.spawn_planner(None, move || {
            let locators: Vec<ImageLocator> = paths
                .iter()
                .map(|path| ImageLocator::from(path.as_path()))
                .collect();
            service.plan_import(&locators)
        });
    }

    /// Adds the scans of a folder, in name order.
    pub fn open_folder(&mut self, folder: &Path) {
        let service = self.roll_service.clone();
        let locator = ImageLocator::from(folder);
        self.spawn_planner(Some(folder.to_path_buf()), move || {
            service.plan_folder(&locator)
        });
    }

    fn spawn_planner(
        &mut self,
        folder: Option<PathBuf>,
        plan: impl FnOnce() -> ImportPlan + Send + 'static,
    ) {
        let worker = Some(Background::start(
            "the search for scans",
            &self.wake,
            |_| plan(),
        ));
        self.planners.push_back(ImportPlanner { worker, folder });
    }

    /// Starts the next import when its scans are known. Returns true when it
    /// started.
    fn poll_planners(&mut self, workbench: &mut Workbench) -> bool {
        while !workbench.is_busy() {
            let Some(planner) = self.planners.front_mut() else {
                return false;
            };
            let Some(news) = Background::poll(&mut planner.worker) else {
                return false;
            };
            let folder = self.planners.pop_front().and_then(|planner| planner.folder);
            let News::Done(plan) = news else {
                workbench.report_error("Could not look for scans.");
                continue;
            };
            if !plan.scans.is_empty() {
                return self.start_import(workbench, plan);
            }
            match folder {
                _ if plan.raw_files > 0 => workbench.notify(RAW_NOT_SUPPORTED),
                Some(folder) => workbench.report_error(format!(
                    "No supported images were found in {}.",
                    folder.display()
                )),
                None => {
                    workbench.notify("No supported images (PNG, JPEG, WebP, BMP, TIFF) were found.")
                }
            }
        }
        false
    }

    fn start_import(&mut self, workbench: &mut Workbench, plan: ImportPlan) -> bool {
        let was_empty = workbench.roll().is_empty();
        if let Err(error) = workbench.begin_import(plan.scans.len()) {
            workbench.report_error(error.to_string());
            return false;
        }
        if was_empty && workbench.roll_name() == UNTITLED_ROLL {
            if let Some(name) = plan.roll_name() {
                workbench.rename_roll(&name);
            }
        }
        self.spawn_import(plan.scans);
        true
    }

    /// Loads frames on a worker, so the window keeps drawing and each frame
    /// shows as soon as it is decoded.
    fn spawn_import(&mut self, locators: Vec<ImageLocator>) {
        let service = self.roll_service.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let names = locators.iter().map(ImageLocator::display_name).collect();
        let worker_cancel = cancel.clone();
        let worker = Background::start("the import", &self.wake, move |progress| {
            service.load_frames(&locators, &worker_cancel, &|index, frame| {
                progress((index, frame));
            });
        });
        self.import = Some(Import {
            worker: Some(worker),
            cancel,
            names,
            ready: BTreeMap::new(),
            next: 0,
        });
    }

    /// Adds the frames that arrived, in file order, and ends the import
    /// when the worker is done.
    fn poll_import(&mut self, workbench: &mut Workbench) {
        let Some(import) = self.import.as_mut() else {
            return;
        };
        let done = import.receive();
        while let Some((name, result)) = import.next_frame(done) {
            match result {
                Ok(frame) => {
                    workbench.add_loaded_frame(frame);
                }
                Err(error) => workbench.skip_frame(&name, &error),
            }
        }
        if done {
            let cancelled = import.cancel.load(Ordering::Relaxed);
            self.import = None;
            workbench.finish_import(cancelled);
        }
    }

    /// True when no work runs or waits.
    pub fn is_idle(&self, workbench: &Workbench) -> bool {
        !workbench.is_busy() && self.batch.is_none() && self.planners.is_empty()
    }

    pub fn is_importing(&self) -> bool {
        self.import.is_some()
    }

    /// Stops the import after the frames that are loading now.
    pub fn stop_import(&self) {
        if let Some(import) = &self.import {
            import.cancel.store(true, Ordering::Relaxed);
        }
    }

    // ----- previews -----

    /// Shows the decoded preview of the photo on the canvas, then starts the
    /// decode the canvas needs now. One decode runs at a time, so a photo
    /// that is no longer selected is not decoded.
    fn poll_preview_decode(&mut self, workbench: &mut Workbench) {
        if let Some(decode) = &mut self.preview_decode {
            let Some(news) = Background::poll(&mut decode.worker) else {
                return;
            };
            let (item, size) = (decode.item, decode.size);
            self.preview_decode = None;
            if news == News::Done(true) {
                workbench.preview_ready(item);
            } else {
                workbench.preview_failed(item, size);
            }
        }
        if let Some((item, scan, size)) = workbench.pending_preview() {
            self.spawn_preview_decode(item, scan, size);
        }
    }

    fn spawn_preview_decode(&mut self, item: RollItem, scan: Scan, size: u32) {
        let worker = Background::start("the decode of a preview", &self.wake, move |_| {
            scan.preview(size)
                .map_err(|error| log::warn!("cannot decode the preview of {item:?}: {error}"))
                .is_ok()
        });
        self.preview_decode = Some(PreviewDecode {
            item,
            size,
            worker: Some(worker),
        });
    }

    // ----- stitching -----

    /// Stitches the active panorama in the background.
    pub fn stitch(&mut self, workbench: &mut Workbench) {
        match workbench.begin_stitch() {
            Ok(job) => self.spawn_stitch(job),
            Err(error) => workbench.report_error(error.to_string()),
        }
    }

    /// Stitches every panorama that is not stitched, one after the other.
    pub fn stitch_all(&mut self, workbench: &mut Workbench) {
        let ids = workbench.unstitched_panoramas();
        self.stitch_panoramas(workbench, ids);
    }

    /// Stitches `ids` one after the other.
    pub fn stitch_panoramas(&mut self, workbench: &mut Workbench, ids: Vec<PanoramaId>) {
        if ids.is_empty() || workbench.is_busy() {
            return;
        }
        workbench.queue_panoramas(&ids);
        self.batch = Some(Batch {
            total: ids.len(),
            queue: ids.into(),
        });
        self.next_in_batch(workbench);
    }

    /// Forgets the batch, for a new roll.
    pub fn cancel_batch(&mut self) {
        self.batch = None;
    }

    /// Batch progress: stitched and total panoramas.
    pub fn batch_progress(&self) -> Option<(usize, usize)> {
        self.batch.as_ref().map(|batch| {
            let remaining = batch.queue.len() + usize::from(self.stitch.is_some());
            (batch.total - remaining, batch.total)
        })
    }

    fn next_in_batch(&mut self, workbench: &mut Workbench) {
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        while let Some(id) = batch.queue.pop_front() {
            match workbench.begin_stitch_panorama(id) {
                Ok(job) => {
                    self.spawn_stitch(job);
                    return;
                }
                Err(error) => log::warn!("skipped a panorama in the batch: {error}"),
            }
        }
        let total = batch.total;
        self.batch = None;
        workbench.cancel_queue();
        let failed = workbench
            .roll_view()
            .panoramas
            .iter()
            .filter(|row| matches!(row.state, StitchState::Failed(_)))
            .count();
        let stitched = total.saturating_sub(failed);
        workbench.notify(match failed {
            0 => format!("Stitched {stitched} panorama{}.", plural(stitched)),
            _ => format!(
                "Stitched {stitched} panorama{}. {failed} need{} arranging by hand.",
                plural(stitched),
                if failed == 1 { "s" } else { "" }
            ),
        });
    }

    fn spawn_stitch(&mut self, job: StitchJob) {
        let service = self.stitch_service.clone();
        let roll_service = self.roll_service.clone();
        let worker = Background::start("the stitch", &self.wake, move |progress| {
            job.run(&service, &roll_service, &progress)
        });
        self.stitch = Some(worker);
    }

    fn poll_stitch(&mut self, workbench: &mut Workbench) {
        while let Some(news) = Background::poll(&mut self.stitch) {
            match news {
                News::Progress(progress) => {
                    workbench.report_progress(progress);
                    continue;
                }
                News::Done(Ok(panorama)) => workbench.finish_stitch(panorama),
                News::Done(Err(error)) => workbench.fail_stitch_error(&error),
                News::Crashed => workbench.fail_stitch("The stitch stopped unexpectedly."),
            }
            self.next_in_batch(workbench);
        }
    }

    // ----- export -----

    /// Writes one photo to `chosen` in the background. The save panel asked
    /// before it replaces that file, so a file is not replaced when the name
    /// first gets an extension of `format`.
    pub fn export_photo(
        &mut self,
        workbench: &mut Workbench,
        photo: RollItem,
        chosen: &Path,
        format: SaveFormat,
    ) {
        if workbench.is_busy() {
            log::warn!("did not export {}: other work runs", chosen.display());
            return;
        }
        let path = format.path(chosen.to_owned());
        let locator = ImageLocator::from(path.as_path());
        if path != chosen && self.roll_service.repository().exists(&locator) {
            return workbench.report_error(format!("{} already exists.", locator.display_name()));
        }
        let job = match workbench.photo_export(photo, &locator, SaveOptions::default()) {
            Ok(job) => job,
            Err(error) => return workbench.report_error(error.to_string()),
        };
        self.spawn_export(workbench, job, move |job, service, progress| {
            let result = job.run(service, progress);
            ExportEnd::Done(match result {
                Ok(_) => Ok(format!("Exported {}.", locator.display_name())),
                Err(error) => Err(error.to_string()),
            })
        });
    }

    /// Creates `folder` and writes the roll export into it in the
    /// background. Without `replace`, an export that would replace files
    /// writes nothing and [`Polled::files_to_replace`] names them.
    pub fn export_roll(
        &mut self,
        workbench: &mut Workbench,
        folder: &Path,
        extension: &str,
        options: SaveOptions,
        replace: bool,
    ) {
        if workbench.is_busy() {
            log::warn!("did not export to {}: other work runs", folder.display());
            return;
        }
        // Crop mode can open while the user decides if files are replaced.
        if workbench.is_cropping() {
            return workbench
                .notify("Nothing was exported. Click Done or Cancel, then export again.");
        }
        let job = match workbench.roll_export(folder, extension, options) {
            Ok(job) => job,
            Err(error) => return workbench.report_error(error.to_string()),
        };
        let folder = folder.to_path_buf();
        let folder_name = workbench.roll_folder_name();
        self.spawn_export(workbench, job, move |job, service, progress| {
            if !replace {
                let existing = job.files_to_replace(service);
                if !existing.is_empty() {
                    return ExportEnd::WouldReplace(existing);
                }
            }
            if let Err(error) = service
                .repository()
                .create_folder(&ImageLocator::from(folder.as_path()))
            {
                let reason = match error {
                    CoreError::Io { message, .. } => message,
                    other => other.to_string(),
                };
                return ExportEnd::Done(Err(format!(
                    "Could not create the folder {}: {reason}",
                    folder.display()
                )));
            }
            ExportEnd::Done(match job.run(service, progress) {
                Ok(count) => {
                    log::info!("exported {count} file(s) to {}", folder.display());
                    Ok(format!(
                        "Exported {count} photo{} to {folder_name}.",
                        plural(count)
                    ))
                }
                Err(error) => Err(error.to_string()),
            })
        });
    }

    fn spawn_export(
        &mut self,
        workbench: &mut Workbench,
        job: ExportJob,
        work: impl FnOnce(&ExportJob, &RollService, &dyn Fn(usize)) -> ExportEnd + Send + 'static,
    ) {
        let total = job.len();
        let photos = job.versions();
        if let Err(error) = workbench.begin(Running::Export { done: 0, total }) {
            return workbench.report_error(error.to_string());
        }
        // The export can end before the next poll sees the busy workbench.
        self.was_busy = true;
        let service = self.roll_service.clone();
        let worker = Background::start("the export", &self.wake, move |progress| {
            work(&job, &service, progress)
        });
        self.export = Some(Export {
            worker: Some(worker),
            photos,
        });
    }

    /// Shows the progress and the end of the export. Returns the files it
    /// would replace.
    fn poll_export(&mut self, workbench: &mut Workbench) -> Vec<String> {
        while let Some(export) = &mut self.export {
            let Some(news) = Background::poll(&mut export.worker) else {
                break;
            };
            if let News::Progress(done) = news {
                workbench.report_export(done);
                continue;
            }
            let photos = std::mem::take(&mut export.photos);
            self.export = None;
            workbench.running = None;
            match news {
                News::Done(ExportEnd::Done(Ok(message))) => {
                    workbench.mark_on_disk(photos);
                    workbench.notify(message);
                }
                News::Done(ExportEnd::Done(Err(message))) => {
                    workbench.report_error(message);
                }
                News::Done(ExportEnd::WouldReplace(files)) => {
                    return files;
                }
                News::Crashed => workbench.report_error("The export stopped unexpectedly."),
                News::Progress(_) => {}
            }
        }
        Vec::new()
    }

    /// Waits until the running export has written its files. Call it before
    /// the app quits, so the roll on disk is complete.
    pub fn finish_export(&mut self) {
        if let Some(worker) = self.export.take().and_then(|export| export.worker) {
            worker.wait();
        }
    }

    /// Gives the freed decode buffers back to the system when an import, a
    /// stitch, a batch stitch or an export ends.
    fn release_memory_when_idle(&mut self, workbench: &Workbench) {
        let busy = workbench.is_busy() || self.batch.is_some();
        if self.was_busy && !busy {
            (self.release_memory)();
        }
        self.was_busy = busy;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use stitch_domain::{EditSettings, ImageRepository, LoadedImage, PhotoMetadata, RgbaImage};
    use stitch_storage::PanoramaFiles;

    use super::*;
    use crate::fixtures::*;
    use crate::view::WorkbenchStatus;

    struct Rig {
        repo: Arc<MemoryRepo>,
        jobs: Jobs,
        workbench: Workbench,
        wakes: Arc<AtomicUsize>,
        releases: Arc<AtomicUsize>,
    }

    fn counter() -> (Arc<AtomicUsize>, Wake) {
        let count = Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        (
            count,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        )
    }

    fn rig() -> Rig {
        let repo = repo_with(4);
        let (wakes, wake) = counter();
        let (releases, release) = counter();
        Rig {
            jobs: Jobs::new(
                RollService::new(repo.clone()),
                stitch_service(),
                wake,
                release,
            ),
            repo,
            workbench: Workbench::new(),
            wakes,
            releases,
        }
    }

    impl Rig {
        /// Puts scans of `folder` in the repository, in this order.
        fn folder(&self, folder: &str, names: &[&str]) {
            let mut images = self.repo.images.lock().unwrap();
            let mut files = Vec::new();
            for name in names {
                let path = format!("{folder}/{name}");
                images.insert(
                    path.clone(),
                    LoadedImage {
                        locator: ImageLocator::new(path.as_str()),
                        name: (*name).to_owned(),
                        image: RgbaImage::from_fn(40, 30, |_, _| [90, 60, 30, 255]),
                        thumbnail: RgbaImage::from_fn(20, 15, |_, _| [0, 0, 0, 255]),
                        metadata: PhotoMetadata::default(),
                        jpeg_quality: None,
                    },
                );
                files.push(path);
            }
            self.repo
                .folders
                .lock()
                .unwrap()
                .insert(folder.to_owned(), files);
        }

        /// Polls until `done` holds or five seconds pass.
        fn poll_until(&mut self, done: impl Fn(&Rig) -> bool) -> Polled {
            let start = Instant::now();
            let mut polled = Polled::default();
            while !done(self) {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "the jobs did not finish"
                );
                let news = self.jobs.poll(&mut self.workbench);
                polled.import_started |= news.import_started;
                polled.files_to_replace.extend(news.files_to_replace);
                std::thread::sleep(Duration::from_millis(1));
            }
            polled
        }

        fn poll_until_idle(&mut self) -> Polled {
            let polled = self.poll_until(|rig| {
                !rig.workbench.is_busy()
                    && rig.jobs.stitch.is_none()
                    && rig.jobs.import.is_none()
                    && rig.jobs.export.is_none()
                    && rig.jobs.planners.is_empty()
                    && rig.jobs.batch.is_none()
                    && rig.jobs.preview_decode.is_none()
            });
            self.jobs.poll(&mut self.workbench);
            polled
        }

        /// Adds frames of the repository without a worker.
        fn frames(&mut self, names: &[&str]) {
            self.workbench.import(&self.jobs.roll_service, names);
        }

        fn export_roll(&mut self, folder: &Path, extension: &str, replace: bool) -> Polled {
            self.jobs.export_roll(
                &mut self.workbench,
                folder,
                extension,
                SaveOptions::default(),
                replace,
            );
            self.poll_until_idle()
        }

        fn saved(&self) -> Vec<String> {
            let saved = self.repo.saved.lock().unwrap();
            saved.iter().map(|file| file.path.clone()).collect()
        }

        fn names(&self) -> Vec<String> {
            self.workbench
                .roll()
                .images()
                .iter()
                .map(|image| image.name.clone())
                .collect()
        }

        fn status(&self) -> WorkbenchStatus {
            self.workbench.status().clone()
        }
    }

    fn ready(message: &str) -> WorkbenchStatus {
        WorkbenchStatus::Ready(message.to_owned())
    }

    #[test]
    fn a_folder_imports_in_name_order_and_names_the_roll() {
        let mut rig = rig();
        rig.folder(
            "/scans/Roll 12",
            &["FSC_10.png", "FSC_9.png", "notes.txt", "FSC_1.png"],
        );
        rig.jobs.open_folder(Path::new("/scans/Roll 12"));
        let polled = rig.poll_until(|rig| rig.jobs.is_importing());
        assert!(polled.import_started);
        assert!(matches!(
            rig.workbench.running(),
            Some(Running::Import(import)) if import.total == 3
        ));
        assert_eq!(rig.workbench.roll_name(), "Roll 12");
        rig.poll_until_idle();
        assert!(!rig.jobs.is_importing());
        assert_eq!(rig.names(), ["FSC_1.png", "FSC_9.png", "FSC_10.png"]);
        assert_eq!(rig.status(), ready("Added 3 photos."));
        assert!(rig.wakes.load(Ordering::SeqCst) >= 4);
        assert_eq!(rig.releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn only_an_untitled_empty_roll_takes_the_folder_name() {
        let mut rig = rig();
        rig.folder("/scans/Roll 12", &["a.png"]);
        rig.folder("/scans/Roll 13", &["b.png"]);
        rig.workbench.rename_roll("Holiday");
        rig.jobs.open_folder(Path::new("/scans/Roll 12"));
        rig.poll_until_idle();
        assert_eq!(rig.workbench.roll_name(), "Holiday");

        let mut rig = self::rig();
        rig.folder("/scans/Roll 12", &["a.png"]);
        rig.folder("/scans/Roll 13", &["b.png"]);
        rig.jobs.open_folder(Path::new("/scans/Roll 12"));
        rig.poll_until_idle();
        rig.jobs.add(vec![PathBuf::from("/scans/Roll 13")]);
        rig.poll_until_idle();
        assert_eq!(rig.workbench.roll_name(), "Roll 12");
        assert_eq!(rig.names(), ["a.png", "b.png"]);
    }

    #[test]
    fn a_folder_without_scans_says_why() {
        let mut rig = rig();
        rig.folder("/scans/raw", &[]);
        rig.repo
            .folders
            .lock()
            .unwrap()
            .insert("/scans/raw".to_owned(), vec!["/scans/raw/a.NEF".to_owned()]);
        rig.folder("/scans/empty", &[]);
        rig.jobs.open_folder(Path::new("/scans/raw"));
        rig.poll_until_idle();
        assert_eq!(rig.status(), ready(RAW_NOT_SUPPORTED));
        rig.jobs.open_folder(Path::new("/scans/empty"));
        rig.poll_until_idle();
        assert_eq!(
            rig.status(),
            WorkbenchStatus::Failed("No supported images were found in /scans/empty.".to_owned())
        );
        assert!(!rig.jobs.is_importing());
        assert!(rig.workbench.roll().is_empty());
    }

    #[test]
    fn chosen_files_without_scans_say_why() {
        let mut rig = rig();
        rig.jobs.add(Vec::new());
        assert!(rig.jobs.planners.is_empty());
        rig.jobs.add(vec![
            PathBuf::from("/scans/a.cr3"),
            PathBuf::from("/scans/notes.txt"),
        ]);
        rig.poll_until_idle();
        assert_eq!(rig.status(), ready(RAW_NOT_SUPPORTED));
        rig.jobs.add(vec![PathBuf::from("/scans/notes.txt")]);
        rig.poll_until_idle();
        assert_eq!(
            rig.status(),
            ready("No supported images (PNG, JPEG, WebP, BMP, TIFF) were found.")
        );
        assert!(!rig.jobs.is_importing());
    }

    #[test]
    fn unreadable_scans_are_counted_and_skipped() {
        let mut rig = rig();
        rig.jobs.add(vec![
            PathBuf::from("image-0.png"),
            PathBuf::from("missing.png"),
        ]);
        rig.poll_until_idle();
        assert_eq!(rig.names(), ["image-0.png"]);
        assert_eq!(
            rig.status(),
            ready("Added 1 photo. 1 file could not be opened.")
        );
    }

    #[test]
    fn scans_wait_while_the_workbench_is_busy() {
        let mut rig = rig();
        rig.frames(&["image-0.png", "image-1.png"]);
        rig.workbench.begin_stitch().unwrap();
        rig.jobs.add(vec![PathBuf::from("image-2.png")]);
        rig.jobs.add(vec![PathBuf::from("image-3.png")]);
        rig.poll_until(|rig| rig.wakes.load(Ordering::SeqCst) >= 2);
        assert_eq!(rig.jobs.poll(&mut rig.workbench), Polled::default());
        assert!(!rig.jobs.is_importing());

        rig.workbench.fail_stitch("stopped");
        let polled = rig.jobs.poll(&mut rig.workbench);
        assert!(polled.import_started);
        rig.poll_until_idle();
        assert_eq!(
            rig.names(),
            ["image-0.png", "image-1.png", "image-2.png", "image-3.png"]
        );
    }

    #[test]
    fn a_stopped_import_keeps_the_frames_it_loaded() {
        let mut rig = rig();
        rig.frames(&["image-0.png"]);
        let paths: Vec<PathBuf> = (0..4)
            .map(|index| PathBuf::from(format!("image-{index}.png")))
            .collect();
        rig.jobs.add(paths);
        rig.poll_until(|rig| rig.jobs.is_importing());
        rig.jobs.stop_import();
        rig.poll_until_idle();
        // Frames that were loading when the stop came still join the roll.
        let added = rig.workbench.roll().len() - 1;
        let expected = if added == 4 {
            "Added 4 photos.".to_owned()
        } else {
            format!(
                "Added {added} photo{}. Stopped before {} more.",
                plural(added),
                4 - added
            )
        };
        assert_eq!(rig.status(), ready(&expected));
    }

    fn panoramas(rig: &mut Rig, count: usize) -> Vec<PanoramaId> {
        for index in 0..count * 2 {
            rig.frames(&[&format!("image-{}.png", index % 4)]);
        }
        let ids = frame_ids(&rig.workbench);
        ids.chunks(2)
            .map(|pair| rig.workbench.group_frames(pair).unwrap())
            .collect()
    }

    #[test]
    fn a_batch_stitches_each_panorama_and_counts_the_failures() {
        let mut rig = rig();
        panoramas(&mut rig, 2);
        assert_eq!(rig.jobs.batch_progress(), None);
        rig.jobs.stitch_all(&mut rig.workbench);
        assert_eq!(rig.jobs.batch_progress(), Some((0, 2)));
        rig.poll_until_idle();
        assert_eq!(rig.jobs.batch_progress(), None);
        // Flat frames have no features to match.
        assert_eq!(
            rig.status(),
            ready("Stitched 0 panoramas. 2 need arranging by hand.")
        );
        assert_eq!(rig.releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_batch_reports_one_failure_in_the_singular() {
        let mut rig = rig();
        let ids = panoramas(&mut rig, 2);
        rig.workbench.begin_stitch_panorama(ids[0]).unwrap();
        rig.workbench.finish_stitch(small_panorama());
        rig.jobs.stitch_all(&mut rig.workbench);
        assert_eq!(rig.jobs.batch_progress(), Some((0, 1)));
        rig.poll_until_idle();
        assert_eq!(
            rig.status(),
            ready("Stitched 0 panoramas. 1 needs arranging by hand.")
        );
        rig.jobs.stitch_all(&mut rig.workbench);
        rig.poll_until_idle();
        assert_eq!(
            rig.status(),
            ready("Stitched 0 panoramas. 1 needs arranging by hand.")
        );
    }

    #[test]
    fn a_rough_placement_stitches_without_matches() {
        let mut rig = rig();
        let ids = panoramas(&mut rig, 1);
        let frames = rig.workbench.arrange_frames();
        rig.workbench
            .set_manual_placement(frames[1], stitch_domain::Homography::translation(30.0, 0.0));
        rig.jobs.stitch(&mut rig.workbench);
        rig.poll_until_idle();
        assert_eq!(
            rig.workbench.panorama_state(ids[0]),
            Some(StitchState::Stitched)
        );
        assert_eq!(rig.status(), ready("Stitched FSC_001 as arranged by hand."));
        assert_eq!(rig.workbench.result().unwrap().scan.width(), 70);

        // Nothing is left to stitch, so the status stays.
        rig.jobs.stitch_all(&mut rig.workbench);
        assert_eq!(rig.jobs.batch_progress(), None);
        assert_eq!(rig.status(), ready("Stitched FSC_001 as arranged by hand."));
        rig.jobs.cancel_batch();
    }

    #[test]
    fn a_batch_without_failures_counts_the_stitched_panoramas() {
        let mut rig = rig();
        panoramas(&mut rig, 1);
        let frames = rig.workbench.arrange_frames();
        rig.workbench
            .set_manual_placement(frames[1], stitch_domain::Homography::translation(30.0, 0.0));
        rig.jobs.stitch_all(&mut rig.workbench);
        rig.poll_until_idle();
        assert_eq!(rig.status(), ready("Stitched 1 panorama."));
    }

    #[test]
    fn a_worker_stitch_keeps_the_panorama_on_disk() {
        let mut rig = rig();
        let cache = tempfile::tempdir().unwrap();
        rig.jobs.roll_service = RollService::new(rig.repo.clone())
            .with_panorama_store(Arc::new(PanoramaFiles::in_folder(cache.path())));
        panoramas(&mut rig, 1);
        let frames = rig.workbench.arrange_frames();
        rig.workbench
            .set_manual_placement(frames[1], stitch_domain::Homography::translation(30.0, 0.0));
        rig.jobs.stitch(&mut rig.workbench);
        rig.poll_until_idle();
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 1);
        let scan = &rig.workbench.result().unwrap().scan;
        assert!(scan.cached_preview(70).is_none(), "no full image in memory");
        assert_eq!(scan.decode().unwrap().width(), 70);
    }

    #[test]
    fn a_batch_waits_while_a_stitch_runs() {
        let mut rig = rig();
        panoramas(&mut rig, 2);
        rig.jobs.stitch(&mut rig.workbench);
        rig.jobs.stitch_all(&mut rig.workbench);
        assert_eq!(rig.jobs.batch_progress(), None);
        rig.poll_until_idle();
    }

    #[test]
    fn imported_frames_join_in_file_order() {
        let mut import = Import {
            worker: None,
            cancel: Arc::new(AtomicBool::new(false)),
            names: ["a", "b", "c", "d"].map(String::from).into(),
            ready: BTreeMap::new(),
            next: 0,
        };
        let next = |import: &mut Import, done| import.next_frame(done).map(|(name, _)| name);
        import.ready.insert(1, Err(CoreError::EmptyRoll));
        // The second frame waits for the first while the worker runs.
        assert_eq!(next(&mut import, false), None);
        import.ready.insert(0, Err(CoreError::EmptyRoll));
        assert_eq!(next(&mut import, false).as_deref(), Some("a"));
        assert_eq!(next(&mut import, false).as_deref(), Some("b"));
        // After a stop leaves a gap, the frames after it still come.
        import.ready.insert(3, Err(CoreError::EmptyRoll));
        assert_eq!(next(&mut import, false), None);
        assert_eq!(next(&mut import, true).as_deref(), Some("d"));
        assert_eq!(next(&mut import, true), None);
        assert!(import.receive());
    }

    /// Work that crashes at once.
    fn crash<T: Send + 'static, P: Send + 'static>() -> Option<Background<T, P>> {
        let wake: Wake = Arc::new(|| {});
        Some(Background::start("a test", &wake, |_| {
            panic!("a crash in a test")
        }))
    }

    #[test]
    fn a_crashed_import_names_each_frame_that_is_missing() {
        let wake: Wake = Arc::new(|| {});
        let worker = Background::start("a test", &wake, |progress| {
            progress((1, Err(CoreError::EmptyRoll)));
            panic!("a crash in a test")
        });
        let mut import = Import {
            worker: Some(worker),
            cancel: Arc::new(AtomicBool::new(false)),
            names: ["a", "b", "c"].map(String::from).into(),
            ready: BTreeMap::new(),
            next: 0,
        };
        while !import.receive() {
            std::thread::yield_now();
        }
        let frames: Vec<_> = std::iter::from_fn(|| import.next_frame(true)).collect();
        let names: Vec<_> = frames.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert!(frames.iter().all(|(_, frame)| frame.is_err()));
        assert!(matches!(frames[1].1, Err(CoreError::EmptyRoll)));
    }

    #[test]
    fn a_scan_that_crashes_the_decoder_is_reported_and_the_others_join() {
        let mut rig = rig();
        rig.folder("/roll", &["a.png", CRASHING_FILE, "z.png"]);
        rig.jobs.open_folder(Path::new("/roll"));
        rig.poll_until_idle();
        assert_eq!(rig.workbench.roll().len(), 2);
        assert_eq!(
            rig.status(),
            ready("Added 2 photos. 1 file could not be opened.")
        );
    }

    #[test]
    fn a_crashed_export_fails_and_the_next_one_works() {
        let mut rig = rig();
        rig.frames(&["image-0.png"]);
        let id = frame_ids(&rig.workbench)[0];
        let photo = RollItem::Single(id);
        rig.workbench.update_photo_edits(
            id,
            EditSettings {
                invert: true,
                ..EditSettings::default()
            },
        );
        let export = |rig: &mut Rig, name: &str| {
            let path = Path::new("/prints").join(name);
            rig.jobs
                .export_photo(&mut rig.workbench, photo, &path, SaveFormat::Png);
            rig.poll_until_idle();
        };
        export(&mut rig, CRASHING_FILE);
        assert!(matches!(rig.status(), WorkbenchStatus::Failed(_)));
        assert_eq!(rig.workbench.unexported_photos(), 1);
        export(&mut rig, "frame.png");
        assert_eq!(rig.workbench.unexported_photos(), 0);
    }

    #[test]
    fn a_crashed_stitch_fails_and_the_batch_goes_on() {
        let mut rig = rig();
        panoramas(&mut rig, 2);
        rig.jobs.stitch_all(&mut rig.workbench);
        rig.jobs.stitch = crash();
        rig.poll_until_idle();
        let failed = |row: &crate::view::PanoramaRow| matches!(row.state, StitchState::Failed(_));
        let view = rig.workbench.roll_view();
        assert!(view
            .panoramas
            .iter()
            .all(|row| { failed(row) || matches!(row.state, StitchState::Stitched) }));
        assert!(view.panoramas.iter().any(failed));
        assert_eq!(rig.jobs.batch_progress(), None);
    }

    #[test]
    fn a_crashed_search_for_scans_fails_and_the_next_import_starts() {
        let mut rig = rig();
        rig.jobs.planners.push_back(ImportPlanner {
            worker: crash(),
            folder: None,
        });
        rig.poll_until(|rig| rig.jobs.planners.is_empty());
        assert!(matches!(rig.status(), WorkbenchStatus::Failed(_)));
        rig.jobs.planners.push_back(ImportPlanner {
            worker: crash(),
            folder: None,
        });
        rig.jobs.add(vec!["image-0.png".into()]);
        rig.poll_until_idle();
        assert_eq!(rig.workbench.roll().len(), 1);
    }

    #[test]
    fn a_preview_that_crashes_is_not_tried_again() {
        let mut rig = rig();
        rig.frames(&["image-0.png"]);
        let item = RollItem::Single(frame_ids(&rig.workbench)[0]);
        rig.jobs.preview_decode = Some(PreviewDecode {
            item,
            size: 7,
            worker: crash(),
        });
        rig.poll_until(|rig| rig.jobs.preview_decode.is_none());
        assert!(rig.workbench.previews.unreadable.contains(&(item, 7)));
    }

    #[test]
    fn stitching_an_empty_roll_fails_at_once() {
        let mut rig = rig();
        rig.jobs.stitch(&mut rig.workbench);
        assert_eq!(
            rig.status(),
            WorkbenchStatus::Failed(CoreError::EmptyRoll.to_string())
        );
        assert!(rig.jobs.stitch.is_none());
    }

    #[test]
    fn a_new_roll_forgets_the_batch() {
        let mut rig = rig();
        panoramas(&mut rig, 2);
        rig.jobs.stitch_all(&mut rig.workbench);
        rig.jobs.cancel_batch();
        assert_eq!(rig.jobs.batch_progress(), None);
        rig.poll_until_idle();
        assert_eq!(rig.jobs.batch_progress(), None);
    }

    #[test]
    fn the_roll_export_creates_its_folder() {
        let mut rig = rig();
        rig.frames(&["image-0.png", "image-1.png"]);
        let folder = rig.workbench.export_folder(Path::new("/prints"));
        assert_eq!(rig.export_roll(&folder, "jpg", false), Polled::default());
        assert_eq!(rig.status(), ready("Exported 2 photos to Untitled Roll."));
        assert!(rig
            .repo
            .is_folder(&ImageLocator::new("/prints/Untitled Roll")));
        assert_eq!(rig.releases.load(Ordering::SeqCst), 1);
        assert!(rig.wakes.load(Ordering::SeqCst) >= 3);
    }

    #[test]
    fn an_export_asks_before_it_replaces_files() {
        let mut rig = rig();
        rig.frames(&["image-0.png"]);
        let folder = Path::new("/prints/Roll");
        rig.export_roll(folder, "jpg", false);
        rig.frames(&["image-1.png"]);

        let before = rig.status();
        let polled = rig.export_roll(folder, "jpg", false);
        assert_eq!(polled.files_to_replace, ["FSC_001.jpg"]);
        assert_eq!(rig.status(), before);
        assert_eq!(rig.saved().len(), 1, "nothing was written");

        let polled = rig.export_roll(folder, "jpg", true);
        assert!(polled.files_to_replace.is_empty());
        assert_eq!(rig.status(), ready("Exported 2 photos to Untitled Roll."));
        assert_eq!(rig.saved().len(), 3);
    }

    #[test]
    fn an_export_counts_the_files_it_wrote() {
        let mut rig = rig();
        rig.frames(&["image-0.png", "image-1.png"]);
        let options = SaveOptions::default();
        let job = rig
            .workbench
            .roll_export(Path::new("/prints"), "png", options);
        let (go_on, wait) = std::sync::mpsc::channel::<()>();
        rig.jobs
            .spawn_export(&mut rig.workbench, job.unwrap(), move |_, _, written| {
                written(1);
                let _ = wait.recv();
                ExportEnd::Done(Ok(String::new()))
            });
        let one = Running::Export { done: 1, total: 2 };
        rig.poll_until(|rig| rig.workbench.running() == Some(&one));
        drop(go_on);
        rig.poll_until_idle();
    }

    #[test]
    fn a_running_export_keeps_the_roll_and_the_edits_it_started_with() {
        let mut rig = rig();
        rig.frames(&["image-0.png", "image-1.png"]);
        let ids = frame_ids(&rig.workbench);
        // The worker cannot save before the test lets go of the files.
        let repo = rig.repo.clone();
        let saved = repo.saved.lock().unwrap();
        rig.jobs.export_roll(
            &mut rig.workbench,
            Path::new("/prints/Roll"),
            "png",
            SaveOptions::default(),
            true,
        );
        assert_eq!(
            rig.workbench.running(),
            Some(&Running::Export { done: 0, total: 2 })
        );
        assert!(!rig.workbench.can_export_roll());
        assert!(rig.workbench.remove_image(ids[0]).is_err());
        rig.workbench
            .apply_edits_to_all(stitch_domain::EditSettings {
                invert: true,
                ..Default::default()
            });
        assert!(rig.workbench.is_busy(), "an edit does not end the export");
        // A second export does not start.
        rig.jobs.export_photo(
            &mut rig.workbench,
            RollItem::Single(ids[0]),
            Path::new("/prints/frame.png"),
            SaveFormat::Png,
        );
        drop(saved);
        rig.poll_until_idle();
        assert_eq!(
            rig.saved(),
            ["/prints/Roll/FSC_001.png", "/prints/Roll/FSC_002.png"]
        );
        let saved = repo.saved.lock().unwrap();
        assert_eq!(
            saved[1].image.pixel(0, 0)[0],
            1,
            "the photo is not inverted"
        );
        assert!(rig.workbench.photo_edits(ids[1]).invert);
    }

    #[test]
    fn quitting_waits_for_the_running_export() {
        let mut rig = rig();
        rig.frames(&["image-0.png", "image-1.png", "image-2.png"]);
        rig.jobs.export_roll(
            &mut rig.workbench,
            Path::new("/prints/Roll"),
            "png",
            SaveOptions::default(),
            false,
        );
        rig.jobs.finish_export();
        assert_eq!(rig.saved().len(), 3);
    }

    #[test]
    fn a_folder_that_cannot_be_created_stops_the_export() {
        let mut rig = rig();
        rig.frames(&["image-0.png"]);
        rig.export_roll(Path::new("/prints/locked"), "jpg", false);
        assert_eq!(
            rig.status(),
            WorkbenchStatus::Failed(
                "Could not create the folder /prints/locked: permission denied".to_owned()
            )
        );
        assert!(rig.saved().is_empty());
    }

    #[test]
    fn a_failed_export_is_an_error() {
        let mut rig = rig();
        rig.export_roll(Path::new("/prints/Roll"), "jpg", false);
        assert_eq!(
            rig.status(),
            WorkbenchStatus::Failed(CoreError::EmptyRoll.to_string())
        );

        let mut rig = self::rig();
        rig.frames(&["image-0.png"]);
        rig.repo.images.lock().unwrap().clear();
        rig.export_roll(Path::new("/prints/Roll"), "jpg", false);
        assert!(matches!(rig.status(), WorkbenchStatus::Failed(_)));
        assert!(rig.saved().is_empty());
    }

    #[test]
    fn export_photo_writes_the_photo_it_was_asked_for() {
        let mut rig = rig();
        rig.frames(&["image-0.png", "image-1.png"]);
        let ids = frame_ids(&rig.workbench);
        let photo = RollItem::Single(ids[0]);
        rig.workbench.select_image(ids[1]).unwrap();
        rig.workbench.update_photo_edits(
            ids[0],
            EditSettings {
                invert: true,
                ..EditSettings::default()
            },
        );
        let export = |rig: &mut Rig, path: &str| {
            let path = Path::new(path);
            rig.jobs
                .export_photo(&mut rig.workbench, photo, path, SaveFormat::Png);
            assert_eq!(rig.workbench.unexported_photos(), 1);
            rig.poll_until_idle();
        };
        export(&mut rig, "/prints/frame.png");
        assert_eq!(rig.status(), ready("Exported frame.png."));
        assert_eq!(rig.saved(), ["/prints/frame.png"]);
        assert_eq!(rig.workbench.unexported_photos(), 0);

        // The panel asked only about the name that the user typed.
        rig.workbench
            .update_photo_edits(ids[0], EditSettings::default());
        export(&mut rig, "/prints/frame");
        assert!(matches!(rig.status(), WorkbenchStatus::Failed(_)));
        assert_eq!(rig.saved().len(), 1, "the file stays as it is");
        export(&mut rig, "/prints/frame.png");
        assert_eq!(rig.saved().len(), 2, "the user agreed to replace it");

        rig.jobs.export_photo(
            &mut rig.workbench,
            photo,
            Path::new("image-0.png"),
            SaveFormat::Png,
        );
        assert!(matches!(rig.status(), WorkbenchStatus::Failed(_)));
    }

    #[test]
    fn new_memory_limits_reach_the_roll_service() {
        let mut rig = rig();
        let mut limits = rig.jobs.roll_service.limits();
        limits.parallel_imports = 777;
        rig.jobs.reconfigure(limits);
        assert_eq!(rig.jobs.roll_service.limits().parallel_imports, 777);
    }

    #[test]
    fn a_frame_preview_decodes_on_a_worker() {
        let mut rig = rig();
        rig.frames(&["image-0.png"]);
        rig.workbench.set_preview_size(17);
        let revision = rig.workbench.preview().unwrap().revision;
        assert!(rig.workbench.pending_preview().is_some());
        rig.jobs.poll(&mut rig.workbench);
        assert!(rig.jobs.preview_decode.is_some());
        rig.poll_until_idle();
        assert!(rig.workbench.pending_preview().is_none());
        assert_eq!(rig.workbench.preview().unwrap().revision, revision + 1);
        assert_eq!(rig.workbench.preview().unwrap().image.width(), 17);
    }

    #[test]
    fn an_unreadable_frame_keeps_its_thumbnail() {
        let mut rig = rig();
        rig.frames(&["image-0.png"]);
        rig.repo.images.lock().unwrap().clear();
        rig.workbench.set_preview_size(17);
        let revision = rig.workbench.preview().unwrap().revision;
        rig.jobs.poll(&mut rig.workbench);
        rig.poll_until_idle();
        assert!(rig.workbench.pending_preview().is_none());
        assert_eq!(rig.workbench.preview().unwrap().revision, revision);
        assert_eq!(rig.workbench.preview().unwrap().image.width(), 20);
    }
}
