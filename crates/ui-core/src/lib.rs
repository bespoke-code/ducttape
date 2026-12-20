//! UI-agnostic presentation state.
//!
//! A UI adapter (egui today, Slint/Qt tomorrow) renders this state and calls the
//! methods below. No egui, windowing or GPU type appears in this crate, which is
//! what makes swapping the UI framework feasible.
//!
//! The workbench presents one film roll. The domain [`Roll`] owns frames,
//! panoramas, numbering and file names; the workbench adds what only matters
//! while the user works: edits, stitch results, selection and previews.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use stitch_application::{MemoryConfig, RollService, StitchService};
use stitch_domain::{
    fit_preview, sample_color, suggest_film_base, CoreError, CoreResult, CropRect, EditSettings,
    Histogram, Homography, ImageId, ImageLocator, LoadedFrame, PhotoMetadata, RgbaImage, Roll,
    SaveOptions, SourceImage, StitchOptions, StitchProgress, StitchResult, StitchStage, TonePoint,
};

pub use stitch_domain::{PanoramaId, RollItem};

/// What the preview viewport is currently showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewTarget {
    Image(ImageId),
    /// The stitched result of the active panorama.
    Stitched,
}

/// Lifecycle of the current operation.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkbenchStatus {
    Empty,
    Ready(String),
    /// Frames are loading in the background.
    Loading {
        done: usize,
        total: usize,
    },
    Busy {
        stage: StitchStage,
        fraction: Option<f32>,
        message: String,
    },
    Failed(String),
}

impl WorkbenchStatus {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Busy { .. } | Self::Loading { .. })
    }
}

/// Where a panorama is in the stitching process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StitchState {
    #[default]
    NotStitched,
    Queued,
    Stitching,
    Stitched,
    /// The message is for logs and the debug view only.
    Failed(String),
}

/// A frame as the sidebar shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRow {
    pub id: ImageId,
    pub number: usize,
    pub file_name: String,
    pub monochrome: bool,
}

/// A panorama as the sidebar shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PanoramaRow {
    pub id: PanoramaId,
    /// The user's name, or `FSC_` and the rank.
    pub name: String,
    pub named: bool,
    pub frames: Vec<FrameRow>,
    pub state: StitchState,
}

/// The roll in list order: panoramas, then single photos.
#[derive(Clone, Debug, PartialEq)]
pub struct RollView {
    pub name: String,
    pub panoramas: Vec<PanoramaRow>,
    pub singles: Vec<FrameRow>,
}

/// A file the roll export writes, or skips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportEntry {
    pub item: RollItem,
    pub file_name: String,
    /// False for a panorama that is not stitched yet.
    pub ready: bool,
    /// "Panorama" or "Frame 7".
    pub source: String,
}

/// Everything the viewport needs to draw a frame.
#[derive(Clone, Debug)]
pub struct PreviewInfo {
    pub image: Arc<RgbaImage>,
    pub label: String,
    pub revision: u64,
    /// Pixel size of the photo `image` shows, which can be larger.
    pub size: (u32, u32),
}

/// The photo as the viewer shows it, only without the crop, for the crop
/// viewport.
#[derive(Clone, Debug)]
pub struct CropPreview {
    pub image: Arc<RgbaImage>,
    pub label: String,
    pub revision: u64,
    /// Full pixel size of the rotated source.
    pub source_width: u32,
    pub source_height: u32,
    /// Full pixel size of the source before the rotation.
    pub photo_size: (u32, u32),
}

impl CropPreview {
    pub fn info(&self) -> PreviewInfo {
        PreviewInfo {
            image: self.image.clone(),
            label: self.label.clone(),
            revision: self.revision,
            size: (self.source_width, self.source_height),
        }
    }
}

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

/// Work on one panorama of the roll: its stitched result and the edits and
/// metadata of that result.
#[derive(Clone, Debug, Default)]
struct PanoramaWork {
    edits: EditSettings,
    metadata: PhotoMetadata,
    result: Option<StitchedPanorama>,
    state: StitchState,
}

impl PanoramaWork {
    fn invalidate(&mut self) {
        self.result = None;
        self.state = StitchState::NotStitched;
    }
}

/// A stitched panorama. Its scan keeps the full image on disk and only a
/// preview in memory, as for frames.
#[derive(Clone, Debug)]
pub struct StitchedPanorama {
    pub scan: stitch_domain::Scan,
    pub placements: Vec<stitch_domain::ImagePlacement>,
    pub diagnostics: stitch_domain::StitchDiagnostics,
}

impl StitchedPanorama {
    /// Writes the full image to the cache directory of `service` and drops
    /// it from memory. When the write fails, the image stays in memory.
    pub fn store(result: StitchResult, service: &RollService) -> Self {
        let scan = service
            .store_panorama(&result.image)
            .unwrap_or_else(|error| {
                log::warn!("cannot write the panorama to the cache directory: {error}");
                stitch_domain::Scan::decoded(result.image.clone())
            });
        Self {
            scan,
            placements: result.placements,
            diagnostics: result.diagnostics,
        }
    }
}

/// Keeps the full image in memory, for headless use and tests.
impl From<StitchResult> for StitchedPanorama {
    fn from(result: StitchResult) -> Self {
        Self {
            scan: stitch_domain::Scan::decoded(result.image),
            placements: result.placements,
            diagnostics: result.diagnostics,
        }
    }
}

#[derive(Clone, Debug)]
struct PreviewCache {
    revision: u64,
    image: Arc<RgbaImage>,
}

/// The rotated, flipped, cropped and fitted preview, reused while only tone
/// controls change.
#[derive(Clone, Debug)]
struct PreparedPreviewCache {
    source: Arc<RgbaImage>,
    /// The edits that made `image`. Only rotation and flips count.
    orientation: EditSettings,
    crop: Option<CropRect>,
    image: Arc<RgbaImage>,
}

/// The crop viewport image in its three steps, so a crop drag reuses all of
/// them and a tone change develops only the last one.
#[derive(Clone, Debug)]
struct CropPreviewCache {
    source: Arc<RgbaImage>,
    fitted: Arc<RgbaImage>,
    /// The edits that made `oriented`. Only rotation and flips count.
    orientation: EditSettings,
    oriented: Arc<RgbaImage>,
    /// The tone edits that made `image`, or `None` when it shows no tones.
    tones: Option<EditSettings>,
    image: Arc<RgbaImage>,
}

/// Frames that load in the background and join the roll one by one.
#[derive(Clone, Debug, Default)]
struct Import {
    total: usize,
    added: usize,
    failed: Vec<String>,
}

impl Import {
    /// Frames that were added or could not be opened.
    fn done(&self) -> usize {
        self.added + self.failed.len()
    }

    /// What the import added and what it did not, one sentence each.
    fn summary(&self, cancelled: bool) -> String {
        let mut sentences = vec![format!("Added {} photo{}.", self.added, plural(self.added))];
        let failed = self.failed.len();
        if failed > 0 {
            sentences.push(format!(
                "{failed} file{} could not be opened.",
                plural(failed)
            ));
        }
        let skipped = self.total - self.done();
        if cancelled && skipped > 0 {
            sentences.push(format!("Stopped before {skipped} more."));
        }
        sentences.join(" ")
    }
}

/// The unedited image the preview starts from.
struct UneditedImage {
    image: Arc<RgbaImage>,
    label: String,
    /// Size of the full-resolution image that `image` shows.
    photo_size: (u32, u32),
}

/// Camera and lens the user entered, carried over to new images because
/// they rarely change between frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Gear {
    camera: String,
    lens: String,
}

impl Gear {
    fn of(metadata: &PhotoMetadata) -> Self {
        Self {
            camera: metadata.camera.clone(),
            lens: metadata.lens.clone(),
        }
    }

    fn fill(&self, metadata: &mut PhotoMetadata) {
        if !self.camera.trim().is_empty() {
            metadata.camera.clone_from(&self.camera);
        }
        if !self.lens.trim().is_empty() {
            metadata.lens.clone_from(&self.lens);
        }
    }
}

/// The UI-agnostic application state machine.
#[derive(Clone, Debug)]
pub struct Workbench {
    roll: Roll,
    options: StitchOptions,
    selected: Option<ImageId>,
    preview_target: PreviewTarget,
    revision: u64,
    status: WorkbenchStatus,
    edits: HashMap<ImageId, EditSettings>,
    metadata: HashMap<ImageId, PhotoMetadata>,
    work: HashMap<PanoramaId, PanoramaWork>,
    /// The panorama the panorama commands and [`PreviewTarget::Stitched`] use.
    active: Option<PanoramaId>,
    /// The panorama a worker is stitching.
    running: Option<PanoramaId>,
    import: Option<Import>,
    gear: Gear,
    /// Rough placements relative to the reference frame of their panorama.
    manual: HashMap<ImageId, Homography>,
    show_edits: bool,
    preview_cache: RefCell<Option<PreviewCache>>,
    prepared_preview_cache: RefCell<Option<PreparedPreviewCache>>,
    crop_preview_cache: RefCell<Option<CropPreviewCache>>,
    histogram_cache: RefCell<Option<(u64, Histogram)>>,
    /// Longest side of the image shown on the canvas.
    preview_size: u32,
    /// Frames and preview sizes a worker could not decode.
    unreadable_previews: std::collections::HashSet<(ImageId, u32)>,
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
            running: None,
            import: None,
            gear: Gear::default(),
            manual: HashMap::new(),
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

    // ----- roll -----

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

    fn frame_row(&self, id: ImageId) -> Option<FrameRow> {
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

    pub fn panorama_state(&self, id: PanoramaId) -> Option<StitchState> {
        self.roll.panorama(id)?;
        Some(
            self.work
                .get(&id)
                .map(|work| work.state.clone())
                .unwrap_or_default(),
        )
    }

    pub fn panorama_result(&self, id: PanoramaId) -> Option<&StitchedPanorama> {
        self.work.get(&id).and_then(|work| work.result.as_ref())
    }

    /// Groups frames into a new panorama and makes it active.
    pub fn group_frames(&mut self, frames: &[ImageId]) -> CoreResult<PanoramaId> {
        self.ensure_idle()?;
        let references = self.references();
        let (id, changed) = self.roll.group(frames)?;
        self.after_roll_change(&references, &changed);
        self.active = Some(id);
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

    pub fn set_monochrome(&mut self, frames: &[ImageId], monochrome: bool) {
        for id in frames {
            let mut settings = self.edits(*id);
            settings.monochrome = monochrome;
            self.update_edits(*id, settings);
        }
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
                self.work.entry(*id).or_default().state = StitchState::Queued;
            }
        }
    }

    /// Clears the waiting state of panoramas a batch did not reach.
    pub fn cancel_queue(&mut self) {
        for work in self.work.values_mut() {
            if work.state == StitchState::Queued {
                work.state = if work.result.is_some() {
                    StitchState::Stitched
                } else {
                    StitchState::NotStitched
                };
            }
        }
    }

    /// The files of the roll export, in list order.
    pub fn export_plan(&self, extension: &str) -> Vec<ExportEntry> {
        self.roll
            .file_names(extension)
            .into_iter()
            .map(|(item, file_name)| {
                let (ready, source) = match item {
                    RollItem::Panorama(id) => {
                        (self.panorama_result(id).is_some(), "Panorama".to_owned())
                    }
                    RollItem::Single(id) => (
                        true,
                        format!("Frame {}", self.roll.frame_number(id).unwrap_or_default()),
                    ),
                };
                ExportEntry {
                    item,
                    file_name,
                    ready,
                    source,
                }
            })
            .collect()
    }

    /// Writes every stitched panorama and every single photo into `folder`.
    /// The caller creates the folder and confirms replacing files.
    pub fn export_roll(
        &self,
        service: &RollService,
        folder: &Path,
        extension: &str,
        options: &SaveOptions,
    ) -> CoreResult<usize> {
        if self.roll.is_empty() {
            return Err(CoreError::EmptyRoll);
        }
        let plan: Vec<(ImageLocator, RollItem)> = self
            .export_plan(extension)
            .into_iter()
            .filter(|entry| entry.ready)
            .map(|entry| {
                (
                    ImageLocator::from(folder.join(&entry.file_name).as_path()),
                    entry.item,
                )
            })
            .collect();
        // A refused file must not leave a partial roll behind.
        for (locator, _) in &plan {
            self.ensure_not_source(locator)?;
        }
        let mut written = 0;
        for (locator, item) in plan {
            let (developed, metadata) = match item {
                RollItem::Single(id) => {
                    let Some(image) = self.roll.get(id) else {
                        continue;
                    };
                    (
                        self.edits(id).develop(image.scan.decode()?.as_ref()),
                        self.image_metadata(id),
                    )
                }
                RollItem::Panorama(id) => {
                    let Some(work) = self.work.get(&id) else {
                        continue;
                    };
                    let Some(result) = &work.result else {
                        continue;
                    };
                    (
                        work.edits.develop(result.scan.decode()?.as_ref()),
                        work.metadata.clone(),
                    )
                }
            };
            service.export_with_metadata_and_options(
                &locator,
                &developed,
                Some(&metadata),
                options,
            )?;
            written += 1;
        }
        log::info!(
            "exported {written} file(s) of roll '{}' to {}",
            self.roll.name(),
            folder.display()
        );
        Ok(written)
    }

    // ----- preview -----

    /// The image currently selected for preview, with rotation and flips
    /// but without the crop and tone adjustments.
    pub fn unedited_preview(&self) -> Option<PreviewInfo> {
        let UneditedImage {
            image,
            label,
            photo_size,
        } = self.unedited_image()?;
        let edits = self.current_edits();
        Some(PreviewInfo {
            image: shared_oriented(&edits, &image),
            label,
            revision: self.revision,
            size: RgbaImage::rotated_dimensions(photo_size.0, photo_size.1, edits.rotation),
        })
    }

    /// Full pixel size of the current photo after the rotation, the space
    /// its crop is in.
    pub fn oriented_size(&self) -> Option<(u32, u32)> {
        let (width, height) = self.unedited_image()?.photo_size;
        Some(RgbaImage::rotated_dimensions(
            width,
            height,
            self.current_edits().rotation,
        ))
    }

    /// The photo as the preview shows it, only without the crop, downscaled
    /// for the crop viewport. Tone adjustments show while edits are shown.
    ///
    /// The full rotated dimensions are returned so the UI can turn a
    /// normalized selection into source-pixel crop coordinates.
    pub fn crop_preview(&self) -> Option<CropPreview> {
        let UneditedImage {
            image: unedited,
            label,
            photo_size,
        } = self.unedited_image()?;
        let edits = self.current_edits();
        let tones =
            (self.show_edits && !edits.same_tones(&EditSettings::default())).then(|| edits.clone());
        let mut cache = self.crop_preview_cache.borrow_mut();
        let reusable = cache
            .take()
            .filter(|cache| Arc::ptr_eq(&cache.source, &unedited));
        let fitted = reusable.as_ref().map_or_else(
            || fit_preview(&unedited, self.preview_size),
            |cache| cache.fitted.clone(),
        );
        let oriented = match &reusable {
            Some(cache) if cache.orientation.same_orientation(&edits) => cache.oriented.clone(),
            _ => shared_oriented(&edits, &fitted),
        };
        let developed = reusable
            .as_ref()
            .filter(|cache| {
                Arc::ptr_eq(&cache.oriented, &oriented)
                    && match (&cache.tones, &tones) {
                        (Some(cached), Some(tones)) => cached.same_tones(tones),
                        (None, None) => true,
                        _ => false,
                    }
            })
            .map(|cache| cache.image.clone());
        let image = developed.unwrap_or_else(|| match &tones {
            Some(tones) => Arc::new(tones.develop_tone(&oriented)),
            None => oriented.clone(),
        });
        *cache = Some(CropPreviewCache {
            source: unedited,
            fitted,
            orientation: edits.clone(),
            oriented,
            tones,
            image: image.clone(),
        });
        let (source_width, source_height) =
            RgbaImage::rotated_dimensions(photo_size.0, photo_size.1, edits.rotation);
        Some(CropPreview {
            image,
            label,
            revision: self.revision,
            source_width,
            source_height,
            photo_size,
        })
    }

    /// Changes the longest side of the canvas image. Frames make their new
    /// preview the next time they are shown.
    pub fn set_preview_size(&mut self, size: u32) {
        if size == self.preview_size {
            return;
        }
        self.preview_size = size;
        self.preview_cache.replace(None);
        self.prepared_preview_cache.replace(None);
        self.crop_preview_cache.replace(None);
        self.revision += 1;
    }

    /// The unedited image of the preview target. A frame gives its cached
    /// preview, which is smaller than the scan.
    fn unedited_image(&self) -> Option<UneditedImage> {
        match self.preview_target {
            PreviewTarget::Stitched => {
                let id = self.active?;
                let label = self.roll.panorama_name(id)?;
                let scan = &self.panorama_result(id)?.scan;
                let image = scan
                    .preview(self.preview_size)
                    .map_err(|error| log::warn!("cannot read {label}: {error}"))
                    .ok()?;
                Some(UneditedImage {
                    photo_size: (scan.width(), scan.height()),
                    image,
                    label,
                })
            }
            PreviewTarget::Image(id) => {
                let frame = self.roll.get(id)?;
                let image = frame
                    .scan
                    .cached_preview(self.preview_size)
                    .unwrap_or_else(|| frame.thumbnail.clone());
                Some(UneditedImage {
                    image,
                    label: frame.name.clone(),
                    photo_size: (frame.width(), frame.height()),
                })
            }
        }
    }

    /// The full-resolution image of the preview target, for export.
    fn full_image(&self) -> CoreResult<Arc<RgbaImage>> {
        match self.preview_target {
            PreviewTarget::Stitched => self
                .result()
                .ok_or(CoreError::NoStitchResult)?
                .scan
                .decode(),
            PreviewTarget::Image(id) => self
                .roll
                .get(id)
                .ok_or(CoreError::UnknownImage(id.0))?
                .scan
                .decode(),
        }
    }

    /// The unedited image of the preview target and the current edits in
    /// its pixels, which can be fewer than the photo has.
    fn unedited_with_edits(&self) -> Option<(UneditedImage, EditSettings)> {
        let unedited = self.unedited_image()?;
        let scale = f64::from(unedited.image.width()) / f64::from(unedited.photo_size.0.max(1));
        Some((unedited, self.current_edits().scaled(scale)))
    }

    /// The frame on the canvas when its preview is not in memory: the frame,
    /// its scan and the preview size to decode. The canvas shows the
    /// thumbnail until [`Self::preview_ready`].
    pub fn pending_preview(&self) -> Option<(ImageId, stitch_domain::Scan, u32)> {
        let PreviewTarget::Image(id) = self.preview_target else {
            return None;
        };
        let frame = self.roll.get(id)?;
        let size = self.preview_size;
        (frame.scan.cached_preview(size).is_none()
            && !self.unreadable_previews.contains(&(id, size)))
        .then(|| (id, frame.scan.clone(), size))
    }

    /// Shows the preview of frame `id` that a worker decoded in place of its
    /// thumbnail.
    pub fn preview_ready(&mut self, id: ImageId) {
        if self.preview_target == PreviewTarget::Image(id) {
            self.bump_revision();
        }
    }

    /// Keeps the thumbnail of frame `id` on the canvas because its file
    /// could not be decoded at `size`.
    pub fn preview_failed(&mut self, id: ImageId, size: u32) {
        self.unreadable_previews.insert((id, size));
    }

    pub fn edits(&self, id: ImageId) -> EditSettings {
        self.edits.get(&id).cloned().unwrap_or_default()
    }

    /// Descriptive metadata for one frame.
    pub fn image_metadata(&self, id: ImageId) -> PhotoMetadata {
        self.metadata.get(&id).cloned().unwrap_or_default()
    }

    /// Whether the viewport has a photo to show.
    pub fn has_preview(&self) -> bool {
        match self.preview_target {
            PreviewTarget::Stitched => self.result().is_some(),
            PreviewTarget::Image(_) => !self.roll.is_empty(),
        }
    }

    /// Metadata for the current preview: the panorama or the selected frame.
    pub fn current_metadata(&self) -> PhotoMetadata {
        match self.preview_target {
            PreviewTarget::Stitched => self
                .active_work()
                .map(|work| work.metadata.clone())
                .unwrap_or_default(),
            PreviewTarget::Image(id) => self.image_metadata(id),
        }
    }

    pub fn update_image_metadata(&mut self, id: ImageId, metadata: PhotoMetadata) {
        if self.roll.get(id).is_none() {
            return;
        }
        let metadata = metadata.bounded();
        if let Some(previous) = self.metadata.insert(id, metadata.clone()) {
            self.remember_gear(&previous, &metadata);
        }
    }

    pub fn update_current_metadata(&mut self, metadata: PhotoMetadata) {
        match self.preview_target {
            PreviewTarget::Stitched => {
                let metadata = metadata.bounded();
                let Some(work) = self.active_work_mut() else {
                    return;
                };
                let previous = std::mem::replace(&mut work.metadata, metadata.clone());
                self.remember_gear(&previous, &metadata);
            }
            PreviewTarget::Image(id) => self.update_image_metadata(id, metadata),
        }
    }

    pub fn reset_current_metadata(&mut self) {
        self.update_current_metadata(PhotoMetadata::default());
    }

    /// Copies metadata to every frame and every stitched panorama.
    pub fn apply_metadata_to_all(&mut self, metadata: PhotoMetadata) {
        let metadata = metadata.bounded();
        self.gear = Gear::of(&metadata);
        let mut changed = false;
        for image in self.roll.images() {
            if self.metadata.get(&image.id) != Some(&metadata) {
                self.metadata.insert(image.id, metadata.clone());
                changed = true;
            }
        }
        for work in self.work.values_mut() {
            if work.result.is_some() && work.metadata != metadata {
                work.metadata = metadata.clone();
                changed = true;
            }
        }
        if changed {
            self.set_status(WorkbenchStatus::Ready(format!(
                "Applied metadata to {} photo{}.",
                self.roll.len(),
                plural(self.roll.len())
            )));
        }
    }

    /// Frames the stitch commands work on: the active panorama, or the whole
    /// roll while it has no panorama.
    fn stitch_frames(&self) -> Vec<ImageId> {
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

    fn placements_of(&self, frames: &[ImageId]) -> Vec<Option<Homography>> {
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

    pub fn current_edits(&self) -> EditSettings {
        match self.preview_target {
            PreviewTarget::Stitched => self
                .active_work()
                .map(|work| work.edits.clone())
                .unwrap_or_default(),
            PreviewTarget::Image(id) => self.edits(id),
        }
    }

    pub fn show_edits(&self) -> bool {
        self.show_edits
    }

    pub fn set_show_edits(&mut self, show: bool) {
        if self.show_edits != show {
            self.show_edits = show;
            self.bump_revision();
        }
    }

    pub fn update_edits(&mut self, id: ImageId, settings: EditSettings) {
        if self.roll.get(id).is_none() {
            return;
        }
        let mut settings = settings.sanitized();
        let rotation_changed = self.edits(id).rotation != settings.rotation;
        if rotation_changed {
            // The crop is in rotated pixel coordinates and would select an
            // unrelated region after the rotation changes.
            settings.crop = None;
        }
        if self.edits.get(&id) == Some(&settings) {
            return;
        }
        self.edits.insert(id, settings);
        if rotation_changed {
            if self.reference_of(id) == Some(id) {
                let references = self.references();
                self.manual
                    .retain(|frame, _| references.get(frame) != Some(&id));
            } else {
                self.manual.remove(&id);
            }
        }
        self.bump_revision();
    }

    pub fn update_current_edits(&mut self, settings: EditSettings) {
        match self.preview_target {
            PreviewTarget::Stitched => {
                let mut settings = settings.sanitized();
                let Some(work) = self.active_work_mut() else {
                    return;
                };
                if work.edits.rotation != settings.rotation {
                    settings.crop = None;
                }
                if work.edits != settings {
                    work.edits = settings;
                    self.bump_revision();
                }
            }
            PreviewTarget::Image(id) => self.update_edits(id, settings),
        }
    }

    /// Copies the given adjustments to every frame for batch work.
    ///
    /// Each target keeps its own crop and rotation because both are defined
    /// in its own pixel coordinates. Stitched panoramas receive the same tone
    /// and color settings.
    pub fn apply_edits_to_all(&mut self, settings: EditSettings) {
        let settings = settings.sanitized();
        let mut changed = false;
        for image in self.roll.images() {
            let mut target = settings.clone();
            let current = self.edits.get(&image.id);
            target.rotation = current.map(|current| current.rotation).unwrap_or(0.0);
            target.crop = current.and_then(|current| current.crop);
            target.flip_horizontal = current.is_some_and(|current| current.flip_horizontal);
            target.flip_vertical = current.is_some_and(|current| current.flip_vertical);
            if current != Some(&target) {
                self.edits.insert(image.id, target);
                changed = true;
            }
        }
        let mut panoramas = 0;
        for work in self.work.values_mut() {
            if work.result.is_none() {
                continue;
            }
            panoramas += 1;
            let mut target = settings.clone();
            target.rotation = work.edits.rotation;
            target.crop = work.edits.crop;
            target.flip_horizontal = work.edits.flip_horizontal;
            target.flip_vertical = work.edits.flip_vertical;
            if work.edits != target {
                work.edits = target;
                changed = true;
            }
        }
        if changed {
            self.bump_revision();
            let panoramas = match panoramas {
                0 => String::new(),
                1 => " and 1 panorama".to_owned(),
                count => format!(" and {count} panoramas"),
            };
            self.set_status(WorkbenchStatus::Ready(format!(
                "Applied adjustments to {} photo{}{}.",
                self.roll.len(),
                plural(self.roll.len()),
                panoramas
            )));
        }
    }

    pub fn reset_current_edits(&mut self) {
        self.update_current_edits(EditSettings::default());
    }

    /// Suggests a film base from the selected preview and stores it.
    pub fn auto_film_base(&mut self) -> CoreResult<[u8; 3]> {
        let image = self
            .unedited_image()
            .ok_or(CoreError::NoStitchResult)?
            .image;
        let film_base = suggest_film_base(&image);
        let mut settings = self.current_edits();
        settings.film_base = Some(film_base);
        self.update_current_edits(settings);
        Ok(film_base)
    }

    /// Stores the source color under a point of the preview as the film base.
    ///
    /// The point is in normalized coordinates of the shown preview.
    pub fn pick_film_base(&mut self, x: f32, y: f32) -> bool {
        let Some((image, x, y)) = self.source_point(x, y) else {
            return false;
        };
        let pixel = image.pixel(x, y);
        let mut settings = self.current_edits();
        settings.film_base = Some([pixel[0], pixel[1], pixel[2]]);
        self.update_current_edits(settings);
        true
    }

    /// Makes the tone under a point of the preview pure black or pure white.
    ///
    /// The point is in normalized coordinates of the shown preview. A small
    /// area is averaged so film grain does not decide the result.
    pub fn pick_tone_point(&mut self, point: TonePoint, x: f32, y: f32) -> bool {
        let Some((image, x, y)) = self.source_point(x, y) else {
            return false;
        };
        let radius = (image.width().max(image.height()) / 1000).max(2);
        let Some(sample) = sample_color(&image, x, y, radius) else {
            return false;
        };
        let mut settings = self.current_edits();
        settings.set_tone_point(point, sample);
        self.update_current_edits(settings);
        true
    }

    /// The full-resolution source pixel under a normalized preview point.
    ///
    /// With edits shown, the preview is the rotated and cropped source;
    /// "Original" shows the untouched source.
    fn source_point(&self, x: f32, y: f32) -> Option<(Arc<RgbaImage>, u32, u32)> {
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return None;
        }
        let (unedited, edits) = self.unedited_with_edits()?;
        let image = if self.show_edits {
            shared_oriented(&edits, &unedited.image)
        } else {
            unedited.image
        };
        let crop = edits
            .crop
            .filter(|_| self.show_edits)
            .and_then(|crop| crop.clamped(image.width(), image.height()));
        let (left, top, width, height) = match crop {
            Some(crop) => (crop.x, crop.y, crop.width, crop.height),
            None => (0, 0, image.width(), image.height()),
        };
        let px = (left as f32 + x * width as f32).min((left + width).saturating_sub(1) as f32);
        let py = (top as f32 + y * height as f32).min((top + height).saturating_sub(1) as f32);
        Some((image, px as u32, py as u32))
    }

    pub fn is_busy(&self) -> bool {
        self.status.is_busy()
    }

    pub fn can_stitch(&self) -> bool {
        !self.stitch_frames().is_empty() && !self.is_busy()
    }

    pub fn can_export(&self) -> bool {
        !self.is_busy() && (self.result().is_some() || self.selected.is_some())
    }

    pub fn update_options(&mut self, options: StitchOptions) {
        let options = options.sanitized();
        if options == self.options || self.is_busy() {
            return;
        }
        self.options = options;
        let mut dropped = false;
        for work in self.work.values_mut() {
            dropped |= work.result.is_some();
            work.invalidate();
        }
        if dropped && self.preview_target == PreviewTarget::Stitched {
            self.preview_selection();
        }
        self.set_status(WorkbenchStatus::Ready(
            "Settings changed. Stitch again to apply them.".to_owned(),
        ));
    }

    /// Loads frames and appends them to the roll as single photos. The roll
    /// is unchanged if loading fails.
    pub fn add_images(
        &mut self,
        service: &RollService,
        locators: &[ImageLocator],
    ) -> CoreResult<Vec<ImageId>> {
        if locators.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_idle()?;
        let references = self.references();
        let added = service.add_images_with_metadata(&mut self.roll, locators)?;
        let mut ids = Vec::with_capacity(added.len());
        for (id, mut metadata) in added {
            self.gear.fill(&mut metadata);
            self.edits.insert(id, EditSettings::default());
            self.metadata.insert(id, metadata);
            ids.push(id);
        }
        self.after_roll_change(&references, &[]);
        if let Some(&id) = ids.first() {
            self.selected = Some(id);
        }
        self.preview_selection();
        self.set_status(WorkbenchStatus::Ready(format!(
            "Added {} photo{}.",
            ids.len(),
            plural(ids.len())
        )));
        Ok(ids)
    }

    /// Starts adding `total` frames that a worker loads one by one. The roll
    /// takes no other change until [`Self::finish_import`].
    pub fn begin_import(&mut self, total: usize) -> CoreResult<()> {
        self.ensure_idle()?;
        self.import = Some(Import {
            total,
            ..Import::default()
        });
        self.set_status(WorkbenchStatus::Loading { done: 0, total });
        Ok(())
    }

    /// Appends a loaded frame as a single photo. The first frame of an
    /// import is selected, so it can be viewed while the rest load.
    pub fn add_loaded_frame(&mut self, mut frame: LoadedFrame) -> ImageId {
        let mut metadata = std::mem::take(&mut frame.metadata);
        let references = self.references();
        let id = self.roll.add_loaded(frame);
        self.gear.fill(&mut metadata);
        self.edits.insert(id, EditSettings::default());
        self.metadata.insert(id, metadata);
        self.after_roll_change(&references, &[]);
        if let Some(import) = self.import.as_mut() {
            import.added += 1;
        }
        let first_of_import = self.import.as_ref().is_some_and(|import| import.added == 1);
        if first_of_import || self.selected.is_none() {
            self.selected = Some(id);
            self.preview_selection();
        }
        self.report_import();
        id
    }

    /// Counts a file of the import that could not be loaded.
    pub fn skip_frame(&mut self, name: &str, error: &CoreError) {
        log::warn!("could not open {name}: {error}");
        if let Some(import) = self.import.as_mut() {
            import.failed.push(name.to_owned());
        }
        self.report_import();
    }

    /// Ends the import and reports what was added and what was not.
    pub fn finish_import(&mut self, cancelled: bool) {
        let Some(import) = self.import.take() else {
            return;
        };
        let message = import.summary(cancelled);
        let status = match (import.added, import.failed.is_empty()) {
            (0, true) if self.roll.is_empty() => WorkbenchStatus::Empty,
            (0, false) => WorkbenchStatus::Failed(message),
            _ => WorkbenchStatus::Ready(message),
        };
        self.set_status(status);
    }

    fn report_import(&mut self) {
        if let Some(import) = &self.import {
            self.set_status(WorkbenchStatus::Loading {
                done: import.done(),
                total: import.total,
            });
        }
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
        self.preview_selection();
        if self.roll.is_empty() {
            self.set_status(WorkbenchStatus::Empty);
        } else {
            self.set_status(WorkbenchStatus::Ready("Removed photo.".to_owned()));
        }
        Ok(())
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

    pub fn preview(&self) -> Option<PreviewInfo> {
        let (unedited, settings) = self.unedited_with_edits()?;
        let size = self.edited_size(unedited.photo_size);
        let label = unedited.label;
        let image = if self.show_edits && !settings.is_identity() {
            if let Some(cache) = self.preview_cache.borrow().as_ref() {
                if cache.revision == self.revision {
                    return Some(PreviewInfo {
                        image: cache.image.clone(),
                        label,
                        revision: self.revision,
                        size,
                    });
                }
            }
            let prepared = self.prepared_preview(&unedited.image, &settings);
            let developed = Arc::new(settings.develop_tone(&prepared));
            *self.preview_cache.borrow_mut() = Some(PreviewCache {
                revision: self.revision,
                image: developed.clone(),
            });
            developed
        } else {
            unedited.image
        };
        Some(PreviewInfo {
            image,
            label,
            revision: self.revision,
            size,
        })
    }

    /// Size of the photo the preview shows: the full image after rotation
    /// and crop, or untouched when the edits are hidden.
    fn edited_size(&self, (width, height): (u32, u32)) -> (u32, u32) {
        if !self.show_edits {
            return (width, height);
        }
        let edits = self.current_edits();
        let (width, height) = RgbaImage::rotated_dimensions(width, height, edits.rotation);
        edits
            .crop
            .and_then(|crop| crop.clamped(width, height))
            .map_or((width, height), |crop| (crop.width, crop.height))
    }

    /// Rotation, flips, crop and fitting are expensive but do not change while a tone
    /// slider moves, so the result is cached per source image and geometry.
    fn prepared_preview(
        &self,
        unedited: &Arc<RgbaImage>,
        settings: &EditSettings,
    ) -> Arc<RgbaImage> {
        if let Some(cache) = self.prepared_preview_cache.borrow().as_ref() {
            if Arc::ptr_eq(&cache.source, unedited)
                && cache.orientation.same_orientation(settings)
                && cache.crop == settings.crop
            {
                return cache.image.clone();
            }
        }
        let prepared = settings.prepared(unedited);
        let fitted = match prepared {
            Cow::Borrowed(_) => fit_preview(unedited, self.preview_size),
            Cow::Owned(prepared) => fit_preview(&Arc::new(prepared), self.preview_size),
        };
        *self.prepared_preview_cache.borrow_mut() = Some(PreparedPreviewCache {
            source: unedited.clone(),
            orientation: settings.clone(),
            crop: settings.crop,
            image: fitted.clone(),
        });
        fitted
    }

    /// Tone counts for the current preview, computed from the source before
    /// quantisation so exposure and contrast do not leave gaps in the curve.
    pub fn histogram(&self) -> Option<Histogram> {
        if let Some((revision, histogram)) = self.histogram_cache.borrow().as_ref() {
            if *revision == self.revision {
                return Some(histogram.clone());
            }
        }
        let (unedited, settings) = self.unedited_with_edits()?;
        let histogram = if self.show_edits && !settings.is_identity() {
            settings.histogram(&self.prepared_preview(&unedited.image, &settings))
        } else {
            Histogram::from_image(&unedited.image)
        };
        *self.histogram_cache.borrow_mut() = Some((self.revision, histogram.clone()));
        Some(histogram)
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
            .map(|frame| self.edits(*frame).rotation)
            .collect();
        self.work.entry(id).or_default().state = StitchState::Stitching;
        self.running = Some(id);
        self.set_status(WorkbenchStatus::Busy {
            stage: StitchStage::ExtractingFeatures,
            fraction: Some(0.0),
            message: "Preparing…".to_owned(),
        });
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
        self.set_status(WorkbenchStatus::Busy {
            stage: progress.stage,
            fraction: progress.fraction(),
            message: progress.message,
        });
    }

    /// Stores the result of the running stitch.
    pub fn finish_stitch(&mut self, result: impl Into<StitchedPanorama>) {
        let result = result.into();
        let Some(id) = self.running.take().or(self.active) else {
            return;
        };
        let Some(first) = self
            .roll
            .panorama(id)
            .and_then(|panorama| panorama.frames().first().copied())
        else {
            return;
        };
        let name = self.roll.panorama_name(id).unwrap_or_default();
        log_stitch(&name, &result);
        let mut inherited_edits = self.edits(first);
        inherited_edits.crop = None;
        inherited_edits.rotation = 0.0;
        let inherited_metadata = self.image_metadata(first);
        let work = self.work.entry(id).or_default();
        let size_changed = work.result.as_ref().is_some_and(|previous| {
            previous.scan.width() != result.scan.width()
                || previous.scan.height() != result.scan.height()
        });
        if work.edits.is_identity() {
            work.edits = inherited_edits;
        } else if size_changed {
            work.edits.crop = None;
        }
        if work.result.is_none() && work.metadata.is_empty() {
            work.metadata = inherited_metadata;
        }
        work.result = Some(result);
        work.state = StitchState::Stitched;
        if self.active.is_none() || self.active == Some(id) {
            self.active = Some(id);
            self.preview_target = PreviewTarget::Stitched;
        }
        self.bump_revision();
        self.set_status(WorkbenchStatus::Ready(format!("Stitched {name}.")));
    }

    /// Marks the running panorama as failed. Without a running stitch the
    /// message is an error for the user.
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
        let Some(id) = self.running.take() else {
            self.set_status(WorkbenchStatus::Failed(message));
            return;
        };
        let name = self.roll.panorama_name(id).unwrap_or_default();
        log::warn!("could not stitch '{name}': {message}");
        if self.roll.panorama(id).is_some() {
            self.work.entry(id).or_default().state = StitchState::Failed(message);
        }
        self.set_status(WorkbenchStatus::Ready(match reason {
            Some(reason) => format!("{name} could not be stitched: {reason}."),
            None => format!("{name} could not be stitched."),
        }));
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

    pub fn export(&self, service: &RollService, locator: &ImageLocator) -> CoreResult<()> {
        self.export_with_options(service, locator, &SaveOptions::default())
    }

    /// Writes the current preview with its edits to one file.
    pub fn export_with_options(
        &self,
        service: &RollService,
        locator: &ImageLocator,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        self.ensure_not_source(locator)?;
        let unedited = self.full_image()?;
        let image = self.current_edits().develop(&unedited);
        service.export_with_metadata_and_options(
            locator,
            &image,
            Some(&self.current_metadata()),
            options,
        )
    }

    /// Runs the use case synchronously. Kept for tests, headless use and simple
    /// integrations; the egui adapter uses [`Self::begin_stitch`] on a worker.
    pub fn stitch_sync(&mut self, service: &StitchService) -> CoreResult<()> {
        let job = self.begin_stitch()?;
        match service.stitch_with_rotations(
            &job.images,
            &job.rotations,
            &job.manual,
            &job.options,
            &stitch_domain::NoProgress,
        ) {
            Ok(result) => {
                self.finish_stitch(result);
                Ok(())
            }
            Err(error) => {
                self.fail_stitch_error(&error);
                Err(error)
            }
        }
    }

    /// The worker stitches a snapshot of the roll. Changing the roll
    /// meanwhile would attach the finished panorama to different frames.
    fn ensure_idle(&self) -> CoreResult<()> {
        if self.is_busy() {
            Err(CoreError::Busy)
        } else {
            Ok(())
        }
    }

    /// Refuses a destination that is one of the loaded source files.
    fn ensure_not_source(&self, locator: &ImageLocator) -> CoreResult<()> {
        let target = comparable_path(locator.as_str());
        if self
            .roll
            .images()
            .iter()
            .any(|image| comparable_path(image.locator.as_str()) == target)
        {
            return Err(CoreError::WouldOverwriteSource(locator.display_name()));
        }
        Ok(())
    }

    fn active_work(&self) -> Option<&PanoramaWork> {
        self.active.and_then(|id| self.work.get(&id))
    }

    fn active_work_mut(&mut self) -> Option<&mut PanoramaWork> {
        let id = self.active?;
        self.work.get_mut(&id)
    }

    /// The frame a rough placement is relative to: the first frame of the
    /// panorama, or of the roll while it has no panorama.
    fn reference_of(&self, frame: ImageId) -> Option<ImageId> {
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

    fn references(&self) -> HashMap<ImageId, ImageId> {
        self.roll
            .images()
            .iter()
            .filter_map(|image| Some((image.id, self.reference_of(image.id)?)))
            .collect()
    }

    /// Drops the stitched results of the panoramas the roll reports as
    /// changed, the work of dissolved panoramas and the rough placements
    /// whose reference frame changed.
    fn after_roll_change(&mut self, before: &HashMap<ImageId, ImageId>, changed: &[PanoramaId]) {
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
        if self.preview_target == PreviewTarget::Stitched && self.result().is_none() {
            self.preview_selection();
        } else {
            self.bump_revision();
        }
    }

    /// Shows the selected frame, or the panorama when nothing is selected.
    fn preview_selection(&mut self) {
        self.preview_target = self
            .selected
            .map(PreviewTarget::Image)
            .unwrap_or(PreviewTarget::Stitched);
        self.bump_revision();
    }

    /// Remembers the camera and lens only when the user changes them.
    fn remember_gear(&mut self, previous: &PhotoMetadata, current: &PhotoMetadata) {
        let gear = Gear::of(current);
        if Gear::of(previous) != gear {
            self.gear = gear;
        }
    }

    fn set_status(&mut self, status: WorkbenchStatus) {
        self.status = status;
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

/// Stitch internals go to the log, never to the status line.
fn log_stitch(name: &str, result: &StitchedPanorama) {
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

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// The image after the rotation and flips of `edits`, shared when they
/// leave it as it is.
fn shared_oriented(edits: &EditSettings, image: &Arc<RgbaImage>) -> Arc<RgbaImage> {
    match edits.oriented(image) {
        Cow::Borrowed(_) => image.clone(),
        Cow::Owned(oriented) => Arc::new(oriented),
    }
}

/// Lexically normalized, case-folded path used to detect that two locators
/// name the same file. Case folding errs toward refusing a write on
/// case-insensitive file systems such as the macOS default.
fn comparable_path(raw: &str) -> String {
    let mut normalized = PathBuf::new();
    for component in Path::new(raw).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push("..");
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::hint::black_box;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use stitch_domain::{ImageRepository, LoadedImage, MAX_PANORAMA_FRAMES};

    fn workbench_with_frame(name: &str, frame: RgbaImage) -> (Workbench, ImageId) {
        let repo = Arc::new(MemoryRepo::default());
        repo.images.lock().unwrap().insert(
            name.to_owned(),
            LoadedImage {
                locator: ImageLocator::new(name),
                name: name.to_owned(),
                image: frame,
                thumbnail: RgbaImage::filled(8, 6, [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        workbench
            .add_images(&RollService::new(repo), &[ImageLocator::new(name)])
            .unwrap();
        let id = workbench.selected().unwrap();
        (workbench, id)
    }

    #[test]
    fn crop_preview_shows_the_edited_photo_without_the_crop() {
        let frame = patterned_image(120, 80);
        let (mut workbench, id) = workbench_with_frame("negative.png", frame.clone());
        let edits = EditSettings {
            invert: true,
            exposure: 0.5,
            rotation: 90.0,
            flip_horizontal: true,
            crop: Some(CropRect {
                x: 4,
                y: 6,
                width: 30,
                height: 40,
            }),
            ..EditSettings::default()
        };
        // A new rotation drops the crop, so the rotation goes first.
        workbench.update_edits(
            id,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        workbench.update_edits(id, edits.clone());
        assert_eq!(workbench.edits(id), edits);

        let preview = workbench.crop_preview().unwrap();
        let uncropped = EditSettings {
            crop: None,
            ..edits.clone()
        };
        assert_eq!(preview.image.as_ref(), &uncropped.develop(&frame));
        assert_eq!((preview.source_width, preview.source_height), (80, 120));
        assert_eq!(preview.photo_size, (120, 80));
        assert_eq!(
            workbench.preview().unwrap().image.as_ref(),
            &edits.develop(&frame)
        );

        workbench.set_show_edits(false);
        let unedited = workbench.crop_preview().unwrap();
        assert_eq!(unedited.image.as_ref(), uncropped.oriented(&frame).as_ref());
    }

    #[test]
    fn crop_preview_develops_tones_again_only_when_they_change() {
        let (mut workbench, id) = workbench_with_frame("frame.png", patterned_image(90, 60));
        let mut edits = EditSettings {
            invert: true,
            rotation: 3.0,
            ..EditSettings::default()
        };
        workbench.update_edits(id, edits.clone());
        let first = workbench.crop_preview().unwrap().image;

        edits.crop = Some(CropRect {
            x: 10,
            y: 10,
            width: 40,
            height: 30,
        });
        workbench.update_edits(id, edits.clone());
        assert!(Arc::ptr_eq(
            &first,
            &workbench.crop_preview().unwrap().image
        ));

        edits.exposure = 1.0;
        workbench.update_edits(id, edits.clone());
        let brighter = workbench.crop_preview().unwrap().image;
        assert!(!Arc::ptr_eq(&first, &brighter));
        assert_ne!(first.as_ref(), brighter.as_ref());

        edits.flip_vertical = true;
        workbench.update_edits(id, edits);
        let flipped = workbench.crop_preview().unwrap().image;
        let mut expected = brighter.as_ref().clone();
        expected.flip_vertical();
        assert_eq!(flipped.as_ref(), &expected);
    }

    #[test]
    fn copy_to_all_keeps_the_flips_of_each_photo() {
        let (mut workbench, id) = workbench_with_frame("flipped.png", patterned_image(30, 20));
        workbench.update_edits(
            id,
            EditSettings {
                flip_horizontal: true,
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            flip_vertical: true,
            ..EditSettings::default()
        });
        let edits = workbench.edits(id);
        assert!(edits.invert && edits.flip_horizontal && !edits.flip_vertical);
        assert_eq!(workbench.oriented_size(), Some((30, 20)));
    }

    /// One display frame at 60 Hz.
    const FRAME_BUDGET: Duration = Duration::from_micros(16_667);

    fn patterned_image(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let noise = x.wrapping_mul(31) ^ y.wrapping_mul(17);
            [noise as u8, (noise >> 8) as u8, (noise >> 16) as u8, 255]
        })
    }

    #[test]
    fn crop_preview_uses_rotated_dimensions_without_crop() {
        let repo = Arc::new(MemoryRepo::default());
        let name = "crop.png".to_owned();
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: patterned_image(400, 200),
                thumbnail: RgbaImage::filled(20, 10, [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench
            .add_images(&service, &[ImageLocator::new("crop.png")])
            .unwrap();
        let id = workbench.selected().unwrap();
        workbench.update_edits(
            id,
            EditSettings {
                rotation: 90.0,
                crop: Some(CropRect {
                    x: 10,
                    y: 10,
                    width: 50,
                    height: 50,
                }),
                exposure: 1.0,
                ..EditSettings::default()
            },
        );

        let preview = workbench.crop_preview().unwrap();
        assert_eq!((preview.source_width, preview.source_height), (200, 400));
        assert_eq!((preview.image.width(), preview.image.height()), (200, 400));
    }

    fn workbench_with(image: RgbaImage) -> Workbench {
        let repo = Arc::new(MemoryRepo::default());
        let name = "frame.png".to_owned();
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image,
                thumbnail: RgbaImage::filled(4, 4, [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench
            .add_images(&service, &[ImageLocator::new("frame.png")])
            .unwrap();
        workbench
    }

    #[test]
    fn picked_black_and_white_points_give_the_full_range() {
        // Left half dark grey, right half light grey.
        let mut workbench = workbench_with(RgbaImage::from_fn(100, 50, |x, _| {
            if x < 50 {
                [60, 70, 80, 255]
            } else {
                [190, 180, 170, 255]
            }
        }));
        assert!(workbench.pick_tone_point(TonePoint::Black, 0.2, 0.5));
        assert!(workbench.pick_tone_point(TonePoint::White, 0.8, 0.5));
        let preview = workbench.preview().unwrap();
        assert_eq!(preview.image.pixel(10, 25), [0, 0, 0, 255]);
        let last = preview.image.width() - 1;
        assert_eq!(preview.image.pixel(last, 25), [255, 255, 255, 255]);
    }

    #[test]
    fn picking_follows_the_crop_of_the_shown_preview() {
        let mut workbench = workbench_with(RgbaImage::from_fn(100, 50, |x, _| {
            if x < 50 {
                [60, 60, 60, 255]
            } else {
                [190, 190, 190, 255]
            }
        }));
        let id = workbench.selected().unwrap();
        workbench.update_edits(
            id,
            EditSettings {
                crop: Some(CropRect {
                    x: 60,
                    y: 0,
                    width: 40,
                    height: 50,
                }),
                ..EditSettings::default()
            },
        );
        // The left edge of the crop is light, although the source is dark there.
        assert!(workbench.pick_film_base(0.0, 0.5));
        assert_eq!(workbench.current_edits().film_base, Some([190, 190, 190]));
        assert!(!workbench.pick_tone_point(TonePoint::White, 1.5, 0.5));
    }

    #[test]
    fn a_new_preview_size_shows_a_new_preview() {
        let mut workbench = workbench_with(RgbaImage::filled(5000, 50, [9, 9, 9, 255]));
        assert_eq!(workbench.preview().unwrap().image.width(), 3072);

        workbench.set_preview_size(1024);
        let (id, scan, size) = workbench.pending_preview().unwrap();
        scan.preview(size).unwrap();
        workbench.preview_ready(id);
        let preview = workbench.preview().unwrap();
        assert_eq!(preview.image.width(), 1024);
        assert_eq!(preview.size, (5000, 50));
    }

    #[test]
    fn a_large_scan_previews_its_crop_and_exports_at_full_size() {
        let width = MemoryConfig::default().preview_size * 2;
        let mut workbench = workbench_with(RgbaImage::from_fn(width, 40, |x, _| {
            if x < width / 2 {
                [60, 60, 60, 255]
            } else {
                [190, 190, 190, 255]
            }
        }));
        let id = workbench.selected().unwrap();
        let crop = CropRect {
            x: width / 2 + 200,
            y: 0,
            width: 1000,
            height: 40,
        };
        workbench.update_edits(
            id,
            EditSettings {
                crop: Some(crop),
                ..EditSettings::default()
            },
        );

        let preview = workbench.preview().unwrap();
        assert_eq!((preview.image.width(), preview.image.height()), (500, 20));
        assert_eq!(preview.size, (1000, 40));
        assert_eq!(preview.image.pixel(0, 0), [190, 190, 190, 255]);
        let crop_preview = workbench.crop_preview().unwrap();
        assert_eq!(crop_preview.source_width, width);
        assert!(workbench.pick_film_base(0.0, 0.5));
        assert_eq!(workbench.current_edits().film_base, Some([190, 190, 190]));

        let repo = Arc::new(MemoryRepo::default());
        let service = RollService::new(repo.clone());
        workbench
            .export(&service, &ImageLocator::new("out.png"))
            .unwrap();
        let saved = repo.saved.lock().unwrap();
        assert_eq!((saved[0].1.width(), saved[0].1.height()), (1000, 40));
    }

    #[test]
    #[ignore = "performance test; run with `just perf`"]
    fn repeated_tone_slider_changes_render_within_a_frame() {
        let repo = Arc::new(MemoryRepo::default());
        let name = "large.png".to_owned();
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: patterned_image(3840, 2560),
                thumbnail: RgbaImage::filled(20, 15, [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench
            .add_images(&service, &[ImageLocator::new("large.png")])
            .unwrap();
        let id = workbench.selected().unwrap();

        let render = |workbench: &mut Workbench, exposure: f32| {
            workbench.update_edits(
                id,
                EditSettings {
                    invert: true,
                    film_base: Some([190, 140, 100]),
                    exposure,
                    contrast: 0.3,
                    levels: stitch_domain::Levels {
                        red: stitch_domain::ChannelLevels {
                            black: 0.03,
                            white: 0.92,
                            gamma: 1.05,
                        },
                        ..stitch_domain::Levels::default()
                    },
                    ..EditSettings::default()
                },
            );
            black_box(workbench.preview());
        };

        // The first render includes the one-off rotation, crop and downscale.
        render(&mut workbench, 0.35);
        let best = (0..6)
            .map(|sample| {
                let start = Instant::now();
                render(&mut workbench, 0.35 + sample as f32 * 0.01);
                start.elapsed()
            })
            .min()
            .unwrap_or_default();
        assert!(
            best < FRAME_BUDGET,
            "tone preview took {best:?}, above the {FRAME_BUDGET:?} frame budget"
        );
    }

    #[test]
    #[ignore = "performance test; run with `just perf`"]
    fn repeated_crop_preview_frames_render_within_a_frame() {
        let repo = Arc::new(MemoryRepo::default());
        let name = "crop-large.png".to_owned();
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: patterned_image(6000, 4000),
                thumbnail: RgbaImage::filled(20, 15, [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench
            .add_images(&service, &[ImageLocator::new("crop-large.png")])
            .unwrap();
        let id = workbench.selected().unwrap();
        workbench.update_edits(
            id,
            EditSettings {
                rotation: 3.0,
                ..EditSettings::default()
            },
        );

        // The first frame builds the prepared preview; later frames must be
        // immediate while the user drags crop handles.
        black_box(workbench.crop_preview());
        let best = (0..6)
            .map(|_| {
                let start = Instant::now();
                black_box(workbench.crop_preview());
                start.elapsed()
            })
            .min()
            .unwrap_or_default();
        assert!(
            best < FRAME_BUDGET,
            "crop preview took {best:?}, above the {FRAME_BUDGET:?} frame budget"
        );
    }

    #[derive(Default)]
    struct MemoryRepo {
        images: Mutex<HashMap<String, LoadedImage>>,
        saved: Mutex<Vec<(String, RgbaImage)>>,
        saved_metadata: Mutex<Vec<(String, Option<PhotoMetadata>)>>,
        saved_options: Mutex<Vec<(String, u8)>>,
    }

    impl ImageRepository for MemoryRepo {
        fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
            self.images
                .lock()
                .unwrap()
                .get(locator.as_str())
                .cloned()
                .ok_or_else(|| CoreError::NotFound(locator.as_str().to_owned()))
        }

        fn save(&self, locator: &ImageLocator, image: &RgbaImage) -> CoreResult<()> {
            self.saved
                .lock()
                .unwrap()
                .push((locator.as_str().to_owned(), image.clone()));
            Ok(())
        }

        fn save_with_metadata(
            &self,
            locator: &ImageLocator,
            image: &RgbaImage,
            metadata: Option<&PhotoMetadata>,
        ) -> CoreResult<()> {
            self.saved_metadata
                .lock()
                .unwrap()
                .push((locator.as_str().to_owned(), metadata.cloned()));
            self.save(locator, image)
        }

        fn save_with_metadata_and_options(
            &self,
            locator: &ImageLocator,
            image: &RgbaImage,
            metadata: Option<&PhotoMetadata>,
            options: &SaveOptions,
        ) -> CoreResult<()> {
            self.saved_options
                .lock()
                .unwrap()
                .push((locator.as_str().to_owned(), options.jpeg_quality));
            self.save_with_metadata(locator, image, metadata)
        }
    }

    fn repo_with(count: usize) -> Arc<MemoryRepo> {
        let repo = Arc::new(MemoryRepo::default());
        let mut map = repo.images.lock().unwrap();
        for index in 0..count {
            let name = format!("image-{index}.png");
            map.insert(
                name.clone(),
                LoadedImage {
                    locator: ImageLocator::new(name.clone()),
                    name,
                    image: RgbaImage::filled(40, 30, [index as u8, 0, 0, 255]),
                    thumbnail: RgbaImage::filled(20, 15, [0, 0, 0, 255]),
                    metadata: PhotoMetadata::default(),
                    jpeg_quality: None,
                },
            );
        }
        drop(map);
        repo
    }

    fn add(workbench: &mut Workbench, repo: &Arc<MemoryRepo>, count: usize) {
        let service = RollService::new(repo.clone());
        let locators: Vec<ImageLocator> = (0..count)
            .map(|index| ImageLocator::new(format!("image-{index}.png")))
            .collect();
        workbench.add_images(&service, &locators).unwrap();
    }

    fn frame_ids(workbench: &Workbench) -> Vec<ImageId> {
        workbench
            .roll()
            .images()
            .iter()
            .map(|image| image.id)
            .collect()
    }

    fn stitch(workbench: &mut Workbench, result: StitchResult) {
        workbench.begin_stitch().unwrap();
        workbench.finish_stitch(result);
    }

    fn stitch_panorama(workbench: &mut Workbench, id: PanoramaId) {
        workbench.begin_stitch_panorama(id).unwrap();
        workbench.finish_stitch(small_panorama());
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

        workbench.fail_stitch("disk full");
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Failed("disk full".to_owned())
        );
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

    fn roll_with_named_panorama(repo: &Arc<MemoryRepo>) -> Workbench {
        let mut workbench = Workbench::new();
        add(&mut workbench, repo, 5);
        let ids = frame_ids(&workbench);
        let lake = workbench.group_frames(&ids[0..2]).unwrap();
        workbench.group_frames(&ids[2..4]).unwrap();
        workbench.rename_panorama(lake, "Lake at Dusk");
        stitch_panorama(&mut workbench, lake);
        workbench
    }

    #[test]
    fn export_plan_names_files_by_rank() {
        let repo = repo_with(5);
        let workbench = roll_with_named_panorama(&repo);
        let plan: Vec<(String, bool, String)> = workbench
            .export_plan("jpg")
            .into_iter()
            .map(|entry| (entry.file_name, entry.ready, entry.source))
            .collect();
        assert_eq!(
            plan,
            [
                (
                    "FSC_001_Lake_at_Dusk.jpg".to_owned(),
                    true,
                    "Panorama".to_owned()
                ),
                ("FSC_002.jpg".to_owned(), false, "Panorama".to_owned()),
                ("FSC_003.jpg".to_owned(), true, "Frame 5".to_owned()),
            ]
        );
    }

    #[test]
    fn roll_export_writes_only_ready_entries_at_default_quality() {
        let repo = repo_with(5);
        let workbench = roll_with_named_panorama(&repo);
        let service = RollService::new(repo.clone());
        let written = workbench
            .export_roll(
                &service,
                Path::new("Roll 12"),
                "jpg",
                &SaveOptions::default(),
            )
            .unwrap();
        assert_eq!(written, 2);
        let options = repo.saved_options.lock().unwrap();
        assert_eq!(
            *options,
            [
                ("Roll 12/FSC_001_Lake_at_Dusk.jpg".to_owned(), 95),
                ("Roll 12/FSC_003.jpg".to_owned(), 95),
            ]
        );
        assert!(matches!(
            Workbench::new().export_roll(&service, Path::new("x"), "jpg", &SaveOptions::default()),
            Err(CoreError::EmptyRoll)
        ));
    }

    #[test]
    fn a_background_import_adds_frames_one_by_one() {
        let repo = repo_with(3);
        let service = RollService::new(repo);
        let locators: Vec<ImageLocator> = ["image-0.png", "missing.png", "image-2.png"]
            .into_iter()
            .map(ImageLocator::new)
            .collect();
        let results = std::sync::Mutex::new(Vec::new());
        let cancel = std::sync::atomic::AtomicBool::new(false);
        service.load_frames(&locators, &cancel, &|index, result| {
            results.lock().unwrap().push((index, result));
        });
        let mut results = results.into_inner().unwrap();
        results.sort_by_key(|(index, _)| *index);

        let mut workbench = Workbench::new();
        workbench.begin_import(locators.len()).unwrap();
        assert!(workbench.is_busy());
        let mut added = Vec::new();
        for (index, result) in results {
            match result {
                Ok(frame) => added.push(workbench.add_loaded_frame(frame)),
                Err(error) => workbench.skip_frame(locators[index].as_str(), &error),
            }
            if index == 0 {
                assert_eq!(workbench.selected(), Some(added[0]));
                assert!(workbench.preview().is_some());
                assert_eq!(
                    workbench.status(),
                    &WorkbenchStatus::Loading { done: 1, total: 3 }
                );
            }
        }
        assert_eq!(workbench.group_frames(&added), Err(CoreError::Busy));
        workbench.finish_import(false);

        assert!(!workbench.is_busy());
        assert_eq!(workbench.roll().len(), 2);
        assert_eq!(workbench.selected(), Some(added[0]));
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Ready("Added 2 photos. 1 file could not be opened.".to_owned())
        );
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
    fn inversion_applies_to_preview_and_export() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let id = workbench.selected().unwrap();
        let edits = EditSettings {
            invert: true,
            ..EditSettings::default()
        };
        workbench.update_edits(id, edits);
        let preview = workbench.preview().unwrap();
        assert_eq!(preview.image.pixel(0, 0)[0], 255);

        let service = RollService::new(repo.clone());
        workbench
            .export(&service, &ImageLocator::new("out.png"))
            .unwrap();
        let saved = repo.saved.lock().unwrap();
        assert_eq!(saved[0].1.pixel(0, 0)[0], 255);
    }

    #[test]
    fn adjusted_histogram_has_no_quantisation_gaps() {
        let repo = Arc::new(MemoryRepo::default());
        let name = "ramp.png".to_owned();
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: RgbaImage::from_fn(256, 1, |x, _| [x as u8, x as u8, x as u8, 255]),
                thumbnail: RgbaImage::filled(20, 1, [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench
            .add_images(&service, &[ImageLocator::new("ramp.png")])
            .unwrap();
        let id = workbench.selected().unwrap();
        workbench.update_edits(
            id,
            EditSettings {
                exposure: 0.4,
                contrast: 0.3,
                ..EditSettings::default()
            },
        );

        let histogram = workbench.histogram().unwrap();
        assert!(
            histogram.red.iter().all(|count| *count > 0.0),
            "histogram still has empty bins"
        );
    }

    #[test]
    fn batch_edits_reach_every_image() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let edits = EditSettings {
            invert: true,
            monochrome: true,
            ..EditSettings::default()
        };
        workbench.apply_edits_to_all(edits.clone());
        for image in workbench.roll().images() {
            assert_eq!(workbench.edits(image.id), edits);
        }
    }

    #[test]
    fn batch_edits_reach_the_panorama_without_copying_crops() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        stitch(
            &mut workbench,
            StitchResult {
                image: Arc::new(RgbaImage::filled(8, 8, [10, 20, 30, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
        let edits = EditSettings {
            invert: true,
            crop: Some(stitch_domain::CropRect {
                x: 1,
                y: 1,
                width: 4,
                height: 4,
            }),
            ..EditSettings::default()
        };
        workbench.apply_edits_to_all(edits);
        workbench.show_stitched().unwrap();
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert!(panorama.crop.is_none());
        for image in workbench.roll().images() {
            assert!(workbench.edits(image.id).invert);
            assert!(workbench.edits(image.id).crop.is_none());
        }
    }

    #[test]
    fn batch_edits_keep_each_existing_crop() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
        let own_crop = CropRect {
            x: 3,
            y: 2,
            width: 10,
            height: 8,
        };
        workbench.update_edits(
            second,
            EditSettings {
                crop: Some(own_crop),
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            crop: Some(CropRect {
                x: 0,
                y: 0,
                width: 5,
                height: 5,
            }),
            ..EditSettings::default()
        });
        assert!(workbench.edits(first).invert);
        assert_eq!(workbench.edits(first).crop, None);
        assert!(workbench.edits(second).invert);
        assert_eq!(workbench.edits(second).crop, Some(own_crop));
    }

    #[test]
    fn changing_the_rotation_drops_the_crop() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let crop = CropRect {
            x: 2,
            y: 2,
            width: 20,
            height: 10,
        };
        workbench.update_current_edits(EditSettings {
            crop: Some(crop),
            ..EditSettings::default()
        });
        workbench.update_current_edits(EditSettings {
            invert: true,
            crop: Some(crop),
            ..EditSettings::default()
        });
        assert_eq!(workbench.current_edits().crop, Some(crop));
        workbench.update_current_edits(EditSettings {
            rotation: 90.0,
            crop: Some(crop),
            ..EditSettings::default()
        });
        assert_eq!(workbench.current_edits().crop, None);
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
    fn export_refuses_to_overwrite_a_source_image() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let service = RollService::new(repo.clone());
        for name in ["image-0.png", "./IMAGE-0.png", "other/../image-0.png"] {
            assert!(
                matches!(
                    workbench.export(&service, &ImageLocator::new(name)),
                    Err(CoreError::WouldOverwriteSource(_))
                ),
                "{name} was not refused"
            );
        }
        assert!(repo.saved.lock().unwrap().is_empty());
        workbench
            .export(&service, &ImageLocator::new("image-0-edited.png"))
            .unwrap();
    }

    #[test]
    fn roll_export_spares_sources_and_writes_nothing_when_refused() {
        let repo = Arc::new(MemoryRepo::default());
        for name in ["a/scan.png", "b/scan.png", "out/FSC_002.png"] {
            repo.images.lock().unwrap().insert(
                name.to_owned(),
                LoadedImage {
                    locator: ImageLocator::new(name),
                    name: name.to_owned(),
                    image: RgbaImage::filled(4, 4, [9, 9, 9, 255]),
                    thumbnail: RgbaImage::filled(4, 4, [9, 9, 9, 255]),
                    metadata: PhotoMetadata::default(),
                    jpeg_quality: None,
                },
            );
        }
        let service = RollService::new(repo.clone());
        let mut workbench = Workbench::new();
        workbench
            .add_images(
                &service,
                &[
                    ImageLocator::new("a/scan.png"),
                    ImageLocator::new("out/FSC_002.png"),
                    ImageLocator::new("b/scan.png"),
                ],
            )
            .unwrap();
        assert!(matches!(
            workbench.export_roll(&service, Path::new("out"), "png", &SaveOptions::default()),
            Err(CoreError::WouldOverwriteSource(_))
        ));
        assert!(
            repo.saved.lock().unwrap().is_empty(),
            "a refused export must not write a partial roll"
        );
        assert_eq!(
            workbench
                .export_roll(
                    &service,
                    Path::new("export"),
                    "png",
                    &SaveOptions::default()
                )
                .unwrap(),
            3
        );
    }

    #[test]
    fn roll_export_writes_edited_single_photos() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        workbench.update_edits(
            workbench.selected().unwrap(),
            EditSettings {
                invert: true,
                ..EditSettings::default()
            },
        );
        let service = RollService::new(repo.clone());
        let count = workbench
            .export_roll(&service, Path::new("roll"), "png", &SaveOptions::default())
            .unwrap();
        assert_eq!(count, 2);
        let saved = repo.saved.lock().unwrap();
        assert_eq!(saved[0].0, "roll/FSC_001.png");
        assert_eq!(saved[1].0, "roll/FSC_002.png");
        assert_eq!(saved[0].1.pixel(0, 0)[0], 255);
        assert_eq!(saved[1].1.pixel(0, 0)[0], 1);
    }
    #[test]
    fn hiding_edits_shows_the_original() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let id = workbench.selected().unwrap();
        workbench.update_edits(
            id,
            EditSettings {
                invert: true,
                ..EditSettings::default()
            },
        );
        workbench.set_show_edits(false);
        assert!(!workbench.show_edits());
        assert_eq!(workbench.preview().unwrap().image.pixel(0, 0)[0], 0);
        workbench.set_show_edits(true);
        assert!(workbench.show_edits());
        assert_eq!(workbench.preview().unwrap().image.pixel(0, 0)[0], 255);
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
        workbench.update_edits(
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
            image: Arc::new(RgbaImage::filled(width, height, [10, 20, 30, 255])),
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

    fn small_panorama() -> StitchResult {
        StitchResult {
            image: Arc::new(RgbaImage::filled(8, 8, [10, 20, 30, 255])),
            placements: Vec::new(),
            diagnostics: stitch_domain::StitchDiagnostics::default(),
        }
    }

    #[test]
    fn a_stitched_panorama_stays_on_disk_until_it_is_dropped() {
        let repo = repo_with(4);
        let cache = tempfile::tempdir().unwrap();
        let service = RollService::new(repo.clone()).with_cache_dir(cache.path());
        let files = || std::fs::read_dir(cache.path()).unwrap().count();
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        let a = workbench.group_frames(&ids[0..2]).unwrap();
        let b = workbench.group_frames(&ids[2..4]).unwrap();
        let canvas = Arc::new(RgbaImage::filled(5000, 40, [10, 20, 30, 255]));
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
        assert!(format!("{:?}", workbench.result().unwrap().scan).contains("on disk"));
        assert_eq!(files(), 1);
        let preview = workbench.unedited_preview().unwrap();
        assert_eq!(preview.size, (5000, 40));
        assert!(preview.image.width() < 5000);
        assert_eq!(workbench.full_image().unwrap().pixels(), canvas.pixels());

        stitch_on_disk(&mut workbench, a);
        assert_eq!(files(), 1, "a new stitch deletes the old file");
        stitch_on_disk(&mut workbench, b);
        assert_eq!(files(), 2);
        workbench.ungroup(b).unwrap();
        assert_eq!(files(), 1);
        workbench.clear();
        assert_eq!(files(), 0);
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
    fn a_new_image_set_keeps_only_the_camera_and_lens() {
        let repo = repo_with(4);
        let service = RollService::new(repo);
        let mut workbench = Workbench::new();
        let load = |workbench: &mut Workbench, names: &[&str]| {
            let locators: Vec<ImageLocator> =
                names.iter().map(|name| ImageLocator::new(*name)).collect();
            workbench.add_images(&service, &locators).unwrap()
        };
        let old = load(&mut workbench, &["image-0.png", "image-1.png"]);
        stitch(&mut workbench, small_panorama());
        workbench.update_current_edits(EditSettings {
            invert: true,
            film_base: Some([190, 140, 100]),
            crop: Some(stitch_domain::CropRect {
                x: 1,
                y: 1,
                width: 4,
                height: 4,
            }),
            ..EditSettings::default()
        });
        workbench.update_current_metadata(PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            lens: "Nikkor 50mm f/1.8".to_owned(),
            film: "Kodak Portra 400".to_owned(),
            ..PhotoMetadata::default()
        });

        let new = load(&mut workbench, &["image-2.png", "image-3.png"]);
        for id in old {
            workbench.remove_image(id).unwrap();
        }
        assert_eq!(workbench.edits(new[0]), EditSettings::default());
        assert_eq!(workbench.image_metadata(new[0]).camera, "Nikon FM2");

        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_edits(), EditSettings::default());
        let metadata = workbench.current_metadata();
        assert_eq!(metadata.camera, "Nikon FM2");
        assert_eq!(metadata.lens, "Nikkor 50mm f/1.8");
        assert!(metadata.film.is_empty());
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
        workbench.update_edits(
            first,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        let preview = workbench.unedited_preview().unwrap();
        assert_eq!((preview.image.width(), preview.image.height()), (30, 40));
        let job = workbench.begin_stitch().unwrap();
        assert_eq!(job.rotations, vec![90.0, 0.0]);
    }

    #[test]
    fn batch_edits_preserve_each_image_rotation() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
        workbench.update_edits(
            first,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        workbench.update_edits(
            second,
            EditSettings {
                rotation: 180.0,
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            rotation: 45.0,
            ..EditSettings::default()
        });
        assert!(workbench.edits(first).invert);
        assert!(workbench.edits(second).invert);
        assert_eq!(workbench.edits(first).rotation, 90.0);
        assert_eq!(workbench.edits(second).rotation, 180.0);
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

        workbench.update_edits(ids[1], rotated.clone());
        assert_eq!(
            workbench.manual_placements(),
            HashMap::from([(ids[2], placement)])
        );

        workbench.update_edits(ids[0], rotated);
        assert!(workbench.manual_placements().is_empty());
    }

    #[test]
    fn panorama_inherits_and_exports_the_source_metadata() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let id = workbench.selected().unwrap();
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            film: "Kodak Portra 400".to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.update_image_metadata(id, metadata.clone());
        stitch(
            &mut workbench,
            StitchResult {
                image: Arc::new(RgbaImage::filled(8, 8, [10, 20, 30, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
        workbench.show_stitched().unwrap();
        assert_eq!(workbench.current_metadata(), metadata);

        let service = RollService::new(repo.clone());
        workbench
            .export(&service, &ImageLocator::new("panorama.png"))
            .unwrap();
        let saved = repo.saved_metadata.lock().unwrap();
        assert_eq!(saved.last().unwrap().1, Some(metadata));
    }

    #[test]
    fn metadata_can_be_applied_to_every_image() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.apply_metadata_to_all(metadata.clone());
        for image in workbench.roll().images() {
            assert_eq!(workbench.image_metadata(image.id), metadata);
        }

        stitch(&mut workbench, small_panorama());
        let panorama = PhotoMetadata {
            film: "Ilford HP5".to_owned(),
            ..metadata
        };
        workbench.apply_metadata_to_all(panorama.clone());
        assert_eq!(workbench.current_metadata(), panorama);
    }

    #[test]
    fn the_panorama_takes_its_metadata_from_the_first_image_once() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        workbench.group_frames(&ids[..2]).unwrap();
        let film = |name: &str| PhotoMetadata {
            film: name.to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.apply_metadata_to_all(film("Kodak Portra 400"));
        workbench.update_image_metadata(ids[0], film("Kodak Ektar 100"));
        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_metadata(), film("Kodak Ektar 100"));

        workbench.update_current_metadata(film("Ilford HP5"));
        let panorama = workbench.active_panorama().unwrap();
        workbench.add_to_panorama(&[ids[2]], panorama).unwrap();
        assert!(workbench.result().is_none());
        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_metadata(), film("Ilford HP5"));
    }

    #[test]
    fn preview_follows_every_edit_and_image() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let ids: Vec<ImageId> = workbench.roll().images().iter().map(|i| i.id).collect();
        let inverted = EditSettings {
            invert: true,
            ..EditSettings::default()
        };
        workbench.update_edits(ids[0], inverted.clone());
        workbench.update_edits(ids[1], inverted.clone());
        let shown = |workbench: &Workbench| {
            let image = workbench.preview().unwrap().image;
            (image.width(), image.height(), image.pixel(0, 0)[0])
        };

        workbench.select_image(ids[0]).unwrap();
        assert_eq!(shown(&workbench), (40, 30, 255));
        let first = workbench.preview().unwrap().image;
        assert!(Arc::ptr_eq(&first, &workbench.preview().unwrap().image));

        workbench.select_image(ids[1]).unwrap();
        assert_eq!(shown(&workbench), (40, 30, 254));

        let rotated = EditSettings {
            rotation: 90.0,
            ..inverted
        };
        workbench.update_edits(ids[1], rotated.clone());
        assert_eq!(shown(&workbench), (30, 40, 254));

        workbench.update_edits(
            ids[1],
            EditSettings {
                crop: Some(CropRect {
                    x: 0,
                    y: 0,
                    width: 10,
                    height: 5,
                }),
                ..rotated
            },
        );
        assert_eq!(shown(&workbench), (10, 5, 254));
    }

    #[test]
    fn crop_preview_follows_the_rotation_and_the_panorama() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let id = workbench.selected().unwrap();
        let size = |workbench: &Workbench| {
            let preview = workbench.crop_preview().unwrap();
            (preview.source_width, preview.source_height)
        };
        workbench.update_edits(
            id,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        let first = workbench.crop_preview().unwrap().image;
        assert!(Arc::ptr_eq(
            &first,
            &workbench.crop_preview().unwrap().image
        ));
        assert_eq!(size(&workbench), (30, 40));

        workbench.update_edits(id, EditSettings::default());
        assert_eq!(size(&workbench), (40, 30));

        stitch(&mut workbench, small_panorama());
        assert_eq!(size(&workbench), (8, 8));
        stitch(
            &mut workbench,
            StitchResult {
                image: Arc::new(RgbaImage::filled(12, 6, [10, 20, 30, 255])),
                ..small_panorama()
            },
        );
        assert_eq!(size(&workbench), (12, 6));
    }

    #[test]
    fn histogram_follows_edits_and_images() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let ids: Vec<ImageId> = workbench.roll().images().iter().map(|i| i.id).collect();
        let peak = |workbench: &Workbench| {
            let red = workbench.histogram().unwrap().red;
            (0..red.len()).max_by(|&a, &b| red[a].total_cmp(&red[b]))
        };
        workbench.select_image(ids[0]).unwrap();
        assert_eq!(peak(&workbench), Some(0));

        workbench.update_edits(
            ids[0],
            EditSettings {
                invert: true,
                ..EditSettings::default()
            },
        );
        assert!(peak(&workbench) > Some(250));
        workbench.set_show_edits(false);
        assert_eq!(peak(&workbench), Some(0));

        workbench.select_image(ids[1]).unwrap();
        assert_eq!(peak(&workbench), Some(1));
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
    fn resetting_clears_the_current_edits_and_metadata() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        workbench.update_current_edits(EditSettings {
            invert: true,
            ..EditSettings::default()
        });
        workbench.update_current_metadata(PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            ..PhotoMetadata::default()
        });
        workbench.reset_current_edits();
        workbench.reset_current_metadata();
        assert_eq!(workbench.current_edits(), EditSettings::default());
        assert_eq!(workbench.current_metadata(), PhotoMetadata::default());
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
    fn loaded_metadata_reaches_the_editor() {
        let repo = Arc::new(MemoryRepo::default());
        let name = "image-0.png".to_owned();
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            iso: "400".to_owned(),
            ..PhotoMetadata::default()
        };
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: RgbaImage::filled(40, 30, [1, 2, 3, 255]),
                thumbnail: RgbaImage::filled(20, 15, [0, 0, 0, 255]),
                metadata: metadata.clone(),
                jpeg_quality: None,
            },
        );

        let mut workbench = Workbench::new();
        let service = RollService::new(repo.clone());
        workbench
            .add_images(&service, &[ImageLocator::new("image-0.png")])
            .unwrap();

        let id = workbench.selected().unwrap();
        assert_eq!(workbench.image_metadata(id), metadata);
        assert_eq!(workbench.current_metadata(), metadata);
    }

    #[test]
    fn panorama_does_not_inherit_the_source_rotation() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let id = workbench.selected().unwrap();
        workbench.update_edits(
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
                image: Arc::new(RgbaImage::filled(10, 20, [1, 2, 3, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert_eq!(panorama.rotation, 0.0);
    }

    #[test]
    fn a_frame_without_a_cached_preview_shows_its_thumbnail_until_it_is_ready() {
        let mut workbench = workbench_with(RgbaImage::filled(5000, 50, [9, 9, 9, 255]));
        assert!(workbench.pending_preview().is_none());

        workbench.set_preview_size(1024);
        let thumbnail = workbench.unedited_preview().unwrap();
        assert_eq!(thumbnail.image.width(), 4);
        assert_eq!(thumbnail.size, (5000, 50));
        let crop = workbench.crop_preview().unwrap();
        assert_eq!((crop.source_width, crop.source_height), (5000, 50));

        let (id, scan, size) = workbench.pending_preview().unwrap();
        assert_eq!(size, 1024);
        scan.preview(size).unwrap();
        workbench.preview_ready(id);

        assert!(workbench.pending_preview().is_none());
        let preview = workbench.unedited_preview().unwrap();
        assert_eq!(preview.image.width(), 1024);
        assert_ne!(preview.revision, thumbnail.revision);
        assert_eq!(workbench.preview().unwrap().image.width(), 1024);
        assert_eq!(workbench.crop_preview().unwrap().image.width(), 1024);
    }

    #[test]
    fn a_stale_preview_does_not_refresh_the_canvas() {
        let mut workbench = workbench_with(RgbaImage::filled(50, 50, [9, 9, 9, 255]));
        let revision = workbench.preview().unwrap().revision;
        workbench.preview_ready(ImageId(99));
        assert_eq!(workbench.preview().unwrap().revision, revision);
    }

    #[test]
    fn an_unreadable_preview_is_not_decoded_again() {
        let mut workbench = workbench_with(RgbaImage::filled(5000, 50, [9, 9, 9, 255]));
        workbench.set_preview_size(1024);
        let (id, _, size) = workbench.pending_preview().unwrap();
        workbench.preview_failed(id, size);
        assert!(workbench.pending_preview().is_none());

        workbench.set_preview_size(2048);
        assert!(workbench.pending_preview().is_some());
    }
}
