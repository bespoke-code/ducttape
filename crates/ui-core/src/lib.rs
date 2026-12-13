//! UI-agnostic presentation state.
//!
//! A UI adapter (egui today, Slint/Qt tomorrow) renders this state and calls the
//! methods below. No egui, windowing or GPU type appears in this crate, which is
//! what makes swapping the UI framework feasible.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use stitch_application::{ProjectService, StitchService};
use stitch_domain::{
    sample_color, suggest_film_base, CoreError, CoreResult, CropRect, EditSettings, Histogram,
    Homography, ImageId, ImageLocator, PhotoMetadata, Project, RgbaImage, SaveOptions, SourceImage,
    StitchOptions, StitchProgress, StitchResult, StitchStage, TonePoint, DEFAULT_JPEG_QUALITY,
    MAX_IMAGES,
};

/// Longest side used for an edited preview.
const PREVIEW_DIMENSION: u32 = 3072;

/// What the preview viewport is currently showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewTarget {
    Image(ImageId),
    Stitched,
}

/// Lifecycle of the current operation.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkbenchStatus {
    Empty,
    Ready(String),
    Busy {
        stage: StitchStage,
        fraction: Option<f32>,
        message: String,
    },
    Failed(String),
}

impl WorkbenchStatus {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Busy { .. })
    }
}

/// Everything the viewport needs to draw a frame.
#[derive(Clone, Debug)]
pub struct PreviewInfo {
    pub image: Arc<RgbaImage>,
    pub label: String,
    pub revision: u64,
}

/// Preview of the rotated source before cropping, for the crop viewport.
#[derive(Clone, Debug)]
pub struct CropPreview {
    pub image: Arc<RgbaImage>,
    pub label: String,
    pub revision: u64,
    /// Full pixel size of the rotated source.
    pub source_width: u32,
    pub source_height: u32,
}

impl CropPreview {
    pub fn info(&self) -> PreviewInfo {
        PreviewInfo {
            image: self.image.clone(),
            label: self.label.clone(),
            revision: self.revision,
        }
    }
}

/// An immutable job handed to a background worker.
#[derive(Clone, Debug)]
pub struct StitchJob {
    pub images: Vec<SourceImage>,
    pub options: StitchOptions,
    /// Rough source-to-reference placements used when automatic matching fails.
    pub manual: Vec<Option<Homography>>,
    /// Clockwise rotation per image, in degrees.
    pub rotations: Vec<f32>,
    pub revision: u64,
}

#[derive(Clone, Debug)]
struct PreviewCache {
    revision: u64,
    image: Arc<RgbaImage>,
}

/// Geometry-dependent preview base, reused while only tone controls change.
#[derive(Clone, Debug)]
struct PreviewBaseCache {
    source: Arc<RgbaImage>,
    rotation: f32,
    crop: Option<CropRect>,
    image: Arc<RgbaImage>,
}

/// Downscaled, rotated source for the interactive crop viewport.
#[derive(Clone, Debug)]
struct CropPreviewCache {
    source: Arc<RgbaImage>,
    base: Arc<RgbaImage>,
    rotation: f32,
    image: Arc<RgbaImage>,
    source_width: u32,
    source_height: u32,
}

/// Edits and metadata of the panorama stitched from one set of images.
#[derive(Clone, Debug, Default)]
struct Panorama {
    edits: EditSettings,
    metadata: PhotoMetadata,
    /// Images of the last stitch; empty until the set is stitched.
    sources: Vec<ImageId>,
}

impl Panorama {
    fn outlived(&self, project: &Project) -> bool {
        !project
            .images()
            .iter()
            .any(|image| self.sources.contains(&image.id))
    }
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
    project: Project,
    options: StitchOptions,
    selected: Option<ImageId>,
    preview_target: PreviewTarget,
    result: Option<StitchResult>,
    revision: u64,
    status: WorkbenchStatus,
    edits: HashMap<ImageId, EditSettings>,
    metadata: HashMap<ImageId, PhotoMetadata>,
    panorama: Panorama,
    gear: Gear,
    manual: HashMap<ImageId, Homography>,
    show_edits: bool,
    preview_cache: RefCell<Option<PreviewCache>>,
    preview_base_cache: RefCell<Option<PreviewBaseCache>>,
    crop_preview_cache: RefCell<Option<CropPreviewCache>>,
    histogram_cache: RefCell<Option<(u64, Histogram)>>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self::new()
    }
}

impl Workbench {
    pub fn new() -> Self {
        Self {
            project: Project::new(),
            options: StitchOptions::default(),
            selected: None,
            preview_target: PreviewTarget::Stitched,
            result: None,
            revision: 0,
            status: WorkbenchStatus::Empty,
            edits: HashMap::new(),
            metadata: HashMap::new(),
            panorama: Panorama::default(),
            gear: Gear::default(),
            manual: HashMap::new(),
            show_edits: true,
            preview_cache: RefCell::new(None),
            preview_base_cache: RefCell::new(None),
            crop_preview_cache: RefCell::new(None),
            histogram_cache: RefCell::new(None),
        }
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn options(&self) -> &StitchOptions {
        &self.options
    }

    pub fn status(&self) -> &WorkbenchStatus {
        &self.status
    }

    pub fn result(&self) -> Option<&StitchResult> {
        self.result.as_ref()
    }

    pub fn selected(&self) -> Option<ImageId> {
        self.selected
    }

    pub fn preview_target(&self) -> PreviewTarget {
        self.preview_target
    }

    /// The unedited image currently selected for preview, with rotation applied.
    pub fn base_preview(&self) -> Option<PreviewInfo> {
        let (image, label) = self.base_image()?;
        let rotation = self.current_edits().rotation;
        let image = if stitch_domain::rotation_is_identity(rotation) {
            image
        } else {
            Arc::new(image.rotated(rotation))
        };
        Some(PreviewInfo {
            image,
            label,
            revision: self.revision,
        })
    }

    /// The rotated source without cropping, downscaled for the crop viewport.
    ///
    /// The full rotated dimensions are returned so the UI can turn a
    /// normalized selection into source-pixel crop coordinates.
    pub fn crop_preview(&self) -> Option<CropPreview> {
        let (base, label) = self.base_image()?;
        let rotation = self.current_edits().rotation;
        let cached = {
            let cache = self.crop_preview_cache.borrow();
            cache
                .as_ref()
                .filter(|cache| Arc::ptr_eq(&cache.source, &base))
                .map(|cache| {
                    (
                        cache.base.clone(),
                        cache.rotation,
                        cache.image.clone(),
                        cache.source_width,
                        cache.source_height,
                    )
                })
        };
        let (image, source_width, source_height) = match cached {
            Some((_, cached_rotation, cached_image, width, height))
                if cached_rotation.to_bits() == rotation.to_bits() =>
            {
                (cached_image, width, height)
            }
            Some((cached_base, _, _, _, _)) => {
                let (image, width, height) = rotated_crop_image(&cached_base, &base, rotation);
                *self.crop_preview_cache.borrow_mut() = Some(CropPreviewCache {
                    source: base.clone(),
                    base: cached_base,
                    rotation,
                    image: image.clone(),
                    source_width: width,
                    source_height: height,
                });
                (image, width, height)
            }
            None => {
                let fitted = Arc::new(base.resized_to_fit(PREVIEW_DIMENSION));
                let (image, width, height) = rotated_crop_image(&fitted, &base, rotation);
                *self.crop_preview_cache.borrow_mut() = Some(CropPreviewCache {
                    source: base.clone(),
                    base: fitted,
                    rotation,
                    image: image.clone(),
                    source_width: width,
                    source_height: height,
                });
                (image, width, height)
            }
        };
        Some(CropPreview {
            image,
            label,
            revision: self.revision,
            source_width,
            source_height,
        })
    }

    fn base_image(&self) -> Option<(Arc<RgbaImage>, String)> {
        match self.preview_target {
            PreviewTarget::Stitched => self
                .result
                .as_ref()
                .map(|result| (result.image.clone(), "Stitched panorama".to_owned())),
            PreviewTarget::Image(id) => self
                .project
                .get(id)
                .map(|image| (image.image.clone(), image.name.clone())),
        }
    }

    pub fn edits(&self, id: ImageId) -> EditSettings {
        self.edits.get(&id).cloned().unwrap_or_default()
    }

    /// Descriptive metadata for one source image.
    pub fn image_metadata(&self, id: ImageId) -> PhotoMetadata {
        self.metadata.get(&id).cloned().unwrap_or_default()
    }

    /// Metadata for the current preview: the panorama or the selected image.
    pub fn has_preview(&self) -> bool {
        match self.preview_target {
            PreviewTarget::Stitched => self.result.is_some(),
            PreviewTarget::Image(_) => !self.project.is_empty(),
        }
    }

    pub fn current_metadata(&self) -> PhotoMetadata {
        match self.preview_target {
            PreviewTarget::Stitched => self.panorama.metadata.clone(),
            PreviewTarget::Image(id) => self.image_metadata(id),
        }
    }

    pub fn update_image_metadata(&mut self, id: ImageId, metadata: PhotoMetadata) {
        if self.project.get(id).is_none() {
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
                let previous = std::mem::replace(&mut self.panorama.metadata, metadata.clone());
                self.remember_gear(&previous, &metadata);
            }
            PreviewTarget::Image(id) => self.update_image_metadata(id, metadata),
        }
    }

    pub fn reset_current_metadata(&mut self) {
        self.update_current_metadata(PhotoMetadata::default());
    }

    /// Copies metadata to every image and the panorama for batch work.
    pub fn apply_metadata_to_all(&mut self, metadata: PhotoMetadata) {
        let metadata = metadata.bounded();
        self.gear = Gear::of(&metadata);
        let mut changed = false;
        for image in self.project.images() {
            if self.metadata.get(&image.id) != Some(&metadata) {
                self.metadata.insert(image.id, metadata.clone());
                changed = true;
            }
        }
        if self.result.is_some() && self.panorama.metadata != metadata {
            self.panorama.metadata = metadata;
            changed = true;
        }
        if changed {
            self.set_status(WorkbenchStatus::Ready(format!(
                "Applied metadata to {} image{}.",
                self.project.len(),
                if self.project.len() == 1 { "" } else { "s" }
            )));
        }
    }

    /// Rough placements in project order. The reference image has no entry.
    pub fn manual_placements(&self) -> Vec<Option<Homography>> {
        self.project
            .images()
            .iter()
            .enumerate()
            .map(|(index, image)| {
                if index == 0 {
                    None
                } else {
                    self.manual.get(&image.id).copied()
                }
            })
            .collect()
    }

    /// Stores a rough placement. Non-finite transforms are ignored.
    pub fn set_manual_placement(&mut self, id: ImageId, homography: Homography) {
        if self.project.get(id).is_none() || !homography.is_finite() {
            return;
        }
        self.manual.insert(id, homography);
    }

    pub fn clear_manual_placements(&mut self) {
        self.manual.clear();
    }

    pub fn current_edits(&self) -> EditSettings {
        match self.preview_target {
            PreviewTarget::Stitched => self.panorama.edits.clone(),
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
        if self.project.get(id).is_none() {
            return;
        }
        let mut settings = settings.sanitized();
        let rotation_changed = self.edits(id).rotation != settings.rotation;
        if rotation_changed {
            // The crop is in rotated pixel coordinates and would select an
            // unrelated region after the rotation changes.
            settings.crop = None;
        }
        if self.edits.get(&id) != Some(&settings) {
            self.edits.insert(id, settings);
            if rotation_changed {
                if self.project.position(id) == Some(0) {
                    self.manual.clear();
                } else {
                    self.manual.remove(&id);
                }
            }
            self.bump_revision();
        }
    }

    pub fn update_current_edits(&mut self, settings: EditSettings) {
        match self.preview_target {
            PreviewTarget::Stitched => {
                let mut settings = settings.sanitized();
                if self.panorama.edits.rotation != settings.rotation {
                    settings.crop = None;
                }
                if self.panorama.edits != settings {
                    self.panorama.edits = settings;
                    self.bump_revision();
                }
            }
            PreviewTarget::Image(id) => self.update_edits(id, settings),
        }
    }

    /// Copies the given adjustments to every loaded image for batch work.
    ///
    /// Each target keeps its own crop and rotation because both are defined
    /// in that image's own pixel coordinates. The stitched panorama receives
    /// the same tone and color settings.
    pub fn apply_edits_to_all(&mut self, settings: EditSettings) {
        let settings = settings.sanitized();
        let mut changed = false;
        for image in self.project.images() {
            let mut target = settings.clone();
            let current = self.edits.get(&image.id);
            target.rotation = current.map(|current| current.rotation).unwrap_or(0.0);
            target.crop = current.and_then(|current| current.crop);
            if current != Some(&target) {
                self.edits.insert(image.id, target);
                changed = true;
            }
        }
        if self.result.is_some() {
            let mut target = settings.clone();
            target.rotation = self.panorama.edits.rotation;
            target.crop = self.panorama.edits.crop;
            if self.panorama.edits != target {
                self.panorama.edits = target;
                changed = true;
            }
        }
        if changed {
            self.bump_revision();
            let panorama = if self.result.is_some() {
                " and the panorama"
            } else {
                ""
            };
            self.set_status(WorkbenchStatus::Ready(format!(
                "Applied adjustments to {} image{}{}.",
                self.project.len(),
                if self.project.len() == 1 { "" } else { "s" },
                panorama
            )));
        }
    }

    pub fn reset_current_edits(&mut self) {
        self.update_current_edits(EditSettings::default());
    }

    /// Suggests a film base from the selected preview and stores it.
    pub fn auto_film_base(&mut self) -> CoreResult<[u8; 3]> {
        let (image, _) = self.base_image().ok_or(CoreError::NoStitchResult)?;
        let base = suggest_film_base(&image);
        let mut settings = self.current_edits();
        settings.film_base = Some(base);
        self.update_current_edits(settings);
        Ok(base)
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
        let image = if self.show_edits {
            self.base_preview()?.image
        } else {
            self.base_image()?.0
        };
        let crop = self
            .current_edits()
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

    pub fn can_add(&self) -> bool {
        !self.project.is_full()
    }

    pub fn can_stitch(&self) -> bool {
        !self.project.is_empty() && !self.is_busy()
    }

    pub fn can_export(&self) -> bool {
        !self.is_busy() && (self.result.is_some() || self.selected.is_some())
    }

    pub fn remaining_slots(&self) -> usize {
        self.project.remaining_slots()
    }

    pub fn update_options(&mut self, options: StitchOptions) {
        let options = options.sanitized();
        if options != self.options && !self.is_busy() {
            self.options = options;
            self.invalidate_result();
            self.set_status(WorkbenchStatus::Ready(
                "Settings changed; stitch again to apply them.".to_owned(),
            ));
        }
    }

    /// Loads and appends images. The project is unchanged if loading fails.
    pub fn add_images(
        &mut self,
        service: &ProjectService,
        locators: &[ImageLocator],
    ) -> CoreResult<Vec<ImageId>> {
        if locators.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_idle()?;
        if self.project.is_full() {
            return Err(CoreError::TooManyImages { max: MAX_IMAGES });
        }
        let added = service.add_images_with_metadata(&mut self.project, locators)?;
        let mut ids = Vec::with_capacity(added.len());
        for (id, mut metadata) in added {
            self.gear.fill(&mut metadata);
            self.edits.insert(id, EditSettings::default());
            self.metadata.insert(id, metadata);
            ids.push(id);
        }
        if let Some(&id) = ids.first() {
            self.selected = Some(id);
        }
        self.invalidate_result();
        self.preview_selection();
        self.set_status(WorkbenchStatus::Ready(format!(
            "Added {} image{} ({} of {}).",
            ids.len(),
            if ids.len() == 1 { "" } else { "s" },
            self.project.len(),
            MAX_IMAGES
        )));
        Ok(ids)
    }

    pub fn remove_image(&mut self, id: ImageId) -> CoreResult<()> {
        self.ensure_idle()?;
        self.project.remove(id)?;
        self.edits.remove(&id);
        self.metadata.remove(&id);
        self.manual.clear();
        if self.selected == Some(id) {
            self.selected = self.project.images().first().map(|image| image.id);
        }
        self.invalidate_result();
        if self.panorama.outlived(&self.project) {
            self.panorama = Panorama::default();
        }
        self.preview_selection();
        if self.project.is_empty() {
            self.set_status(WorkbenchStatus::Empty);
        } else {
            self.set_status(WorkbenchStatus::Ready(format!(
                "Removed image; {} remaining.",
                self.project.len()
            )));
        }
        Ok(())
    }

    pub fn move_up(&mut self, id: ImageId) -> CoreResult<()> {
        self.ensure_idle()?;
        self.project.move_up(id)?;
        self.manual.clear();
        self.invalidate_result();
        self.set_status(WorkbenchStatus::Ready("Image order updated.".to_owned()));
        Ok(())
    }

    pub fn move_down(&mut self, id: ImageId) -> CoreResult<()> {
        self.ensure_idle()?;
        self.project.move_down(id)?;
        self.manual.clear();
        self.invalidate_result();
        self.set_status(WorkbenchStatus::Ready("Image order updated.".to_owned()));
        Ok(())
    }

    pub fn clear(&mut self) {
        if self.is_busy() {
            return;
        }
        self.project.clear();
        self.selected = None;
        self.result = None;
        self.edits.clear();
        self.metadata.clear();
        self.manual.clear();
        self.panorama = Panorama::default();
        self.preview_target = PreviewTarget::Stitched;
        self.bump_revision();
        self.set_status(WorkbenchStatus::Empty);
    }

    pub fn select_image(&mut self, id: ImageId) -> CoreResult<()> {
        if self.project.get(id).is_none() {
            return Err(CoreError::UnknownImage(id.0));
        }
        self.selected = Some(id);
        self.preview_target = PreviewTarget::Image(id);
        self.bump_revision();
        Ok(())
    }

    pub fn show_stitched(&mut self) -> CoreResult<()> {
        if self.result.is_none() {
            return Err(CoreError::NoStitchResult);
        }
        self.preview_target = PreviewTarget::Stitched;
        self.bump_revision();
        Ok(())
    }

    pub fn preview(&self) -> Option<PreviewInfo> {
        let (base, label) = self.base_image()?;
        let settings = self.current_edits();
        let image = if self.show_edits && !settings.is_identity() {
            if let Some(cache) = self.preview_cache.borrow().as_ref() {
                if cache.revision == self.revision {
                    return Some(PreviewInfo {
                        image: cache.image.clone(),
                        label,
                        revision: self.revision,
                    });
                }
            }
            let prepared = self.preview_base(&base, &settings);
            let developed = Arc::new(settings.develop_tone(&prepared));
            *self.preview_cache.borrow_mut() = Some(PreviewCache {
                revision: self.revision,
                image: developed.clone(),
            });
            developed
        } else {
            base
        };
        Some(PreviewInfo {
            image,
            label,
            revision: self.revision,
        })
    }

    /// Rotation, crop and fitting are expensive but do not change while a tone
    /// slider moves, so the result is cached per source image and geometry.
    fn preview_base(&self, base: &Arc<RgbaImage>, settings: &EditSettings) -> Arc<RgbaImage> {
        if let Some(cache) = self.preview_base_cache.borrow().as_ref() {
            if Arc::ptr_eq(&cache.source, base)
                && cache.rotation.to_bits() == settings.rotation.to_bits()
                && cache.crop == settings.crop
            {
                return cache.image.clone();
            }
        }
        let prepared = settings.prepared(base);
        let fitted = Arc::new(prepared.as_ref().resized_to_fit(PREVIEW_DIMENSION));
        *self.preview_base_cache.borrow_mut() = Some(PreviewBaseCache {
            source: base.clone(),
            rotation: settings.rotation,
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
        let (base, _) = self.base_image()?;
        let settings = self.current_edits();
        let histogram = if self.show_edits && !settings.is_identity() {
            let source = self.preview_base(&base, &settings);
            settings.histogram(&source)
        } else {
            Histogram::from_image(&base)
        };
        *self.histogram_cache.borrow_mut() = Some((self.revision, histogram.clone()));
        Some(histogram)
    }

    /// Creates a snapshot for a background worker and marks the workbench busy.
    pub fn begin_stitch(&mut self) -> CoreResult<StitchJob> {
        if self.project.is_empty() {
            return Err(CoreError::EmptyProject);
        }
        self.ensure_idle()?;
        self.set_status(WorkbenchStatus::Busy {
            stage: StitchStage::ExtractingFeatures,
            fraction: Some(0.0),
            message: "Preparing…".to_owned(),
        });
        Ok(StitchJob {
            images: self.project.images().to_vec(),
            options: self.options.clone(),
            manual: self.manual_placements(),
            rotations: self
                .project
                .images()
                .iter()
                .map(|image| self.edits(image.id).rotation)
                .collect(),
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

    pub fn finish_stitch(&mut self, result: StitchResult) {
        let summary = format!(
            "Panorama {}×{} from {} images in {:.1}s ({} matches, {} inliers).",
            result.diagnostics.output_width,
            result.diagnostics.output_height,
            result.placements.len(),
            result.diagnostics.duration_ms as f64 / 1000.0,
            result
                .diagnostics
                .pairs
                .iter()
                .map(|pair| pair.num_matches)
                .sum::<usize>(),
            result
                .diagnostics
                .pairs
                .iter()
                .filter(|pair| pair.used_for_alignment)
                .map(|pair| pair.num_inliers)
                .sum::<usize>(),
        );
        let size_changed = self.result.as_ref().is_some_and(|previous| {
            previous.image.width() != result.image.width()
                || previous.image.height() != result.image.height()
        });
        if self.panorama.edits.is_identity() {
            if let Some(image) = self.project.images().first() {
                let mut inherited = self.edits(image.id);
                inherited.crop = None;
                inherited.rotation = 0.0;
                self.panorama.edits = inherited;
            }
        } else if size_changed {
            self.panorama.edits.crop = None;
        }
        if self.result.is_none() && self.panorama.metadata.is_empty() {
            if let Some(image) = self.project.images().first() {
                self.panorama.metadata = self.image_metadata(image.id);
            }
        }
        self.panorama.sources = self.project.images().iter().map(|image| image.id).collect();
        self.result = Some(result);
        self.preview_target = PreviewTarget::Stitched;
        self.bump_revision();
        self.set_status(WorkbenchStatus::Ready(summary));
    }

    pub fn fail_stitch(&mut self, message: impl Into<String>) {
        self.set_status(WorkbenchStatus::Failed(message.into()));
    }

    pub fn acknowledge_error(&mut self) {
        if matches!(self.status, WorkbenchStatus::Failed(_)) {
            self.set_status(WorkbenchStatus::Ready(
                "Fix the problem and try again.".to_owned(),
            ));
        }
    }

    /// Shows a short informational message without changing the project.
    pub fn notify(&mut self, message: impl Into<String>) {
        if !self.is_busy() {
            self.set_status(WorkbenchStatus::Ready(message.into()));
        }
    }

    /// Quality of the source JPEG for the current preview.
    ///
    /// A panorama uses the lowest source quality because every stitched frame
    /// is limited by its weakest input.
    pub fn source_jpeg_quality(&self) -> Option<u8> {
        match self.preview_target {
            PreviewTarget::Stitched => self.lowest_source_jpeg_quality(self.project.images()),
            PreviewTarget::Image(id) => self.project.get(id).and_then(|image| image.jpeg_quality),
        }
    }

    /// JPEG quality offered first when exporting the current preview.
    pub fn default_export_jpeg_quality(&self) -> u8 {
        self.source_jpeg_quality().unwrap_or(DEFAULT_JPEG_QUALITY)
    }

    /// JPEG quality offered first when exporting the whole project.
    pub fn default_batch_jpeg_quality(&self) -> u8 {
        self.lowest_source_jpeg_quality(self.project.images())
            .unwrap_or(DEFAULT_JPEG_QUALITY)
    }

    fn lowest_source_jpeg_quality(&self, images: &[SourceImage]) -> Option<u8> {
        images.iter().filter_map(|image| image.jpeg_quality).min()
    }

    pub fn export(&self, service: &ProjectService, locator: &ImageLocator) -> CoreResult<()> {
        self.export_with_options(
            service,
            locator,
            &SaveOptions {
                jpeg_quality: self.default_export_jpeg_quality(),
            },
        )
    }

    pub fn export_with_options(
        &self,
        service: &ProjectService,
        locator: &ImageLocator,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        let (base, _) = self.base_image().ok_or(CoreError::NoStitchResult)?;
        self.ensure_not_source(locator)?;
        let image = self.current_edits().develop(&base);
        service.export_with_metadata_and_options(
            locator,
            &image,
            Some(&self.current_metadata()),
            options,
        )
    }

    /// Writes every loaded image and, when present, the panorama to a folder.
    pub fn export_all(
        &self,
        service: &ProjectService,
        folder: &Path,
        extension: &str,
    ) -> CoreResult<usize> {
        self.export_all_with_options(
            service,
            folder,
            extension,
            &SaveOptions {
                jpeg_quality: self.default_batch_jpeg_quality(),
            },
        )
    }

    pub fn export_all_with_options(
        &self,
        service: &ProjectService,
        folder: &Path,
        extension: &str,
        options: &SaveOptions,
    ) -> CoreResult<usize> {
        if self.project.is_empty() {
            return Err(CoreError::EmptyProject);
        }
        let mut used = HashSet::new();
        let mut destination = |stem: String, suffix: &str| {
            let mut candidate = folder.join(format!("{stem}-{suffix}.{extension}"));
            let mut counter = 2;
            while !used.insert(comparable_path(&candidate.to_string_lossy())) {
                candidate = folder.join(format!("{stem}-{suffix}-{counter}.{extension}"));
                counter += 1;
            }
            ImageLocator::from(candidate.as_path())
        };
        let mut jobs = Vec::with_capacity(self.project.len() + 1);
        for image in self.project.images() {
            let locator = destination(export_stem(&image.locator, image.id.0), "edited");
            jobs.push((locator, Some(image)));
        }
        if self.result.is_some() {
            let stem = self
                .project
                .images()
                .first()
                .map(|image| export_stem(&image.locator, image.id.0))
                .unwrap_or_else(|| "panorama".to_owned());
            jobs.push((destination(stem, "stitched"), None));
        }
        // Check every name first so a refused file does not leave a partial
        // batch behind.
        for (locator, _) in &jobs {
            self.ensure_not_source(locator)?;
        }

        let mut written = 0;
        for (locator, image) in jobs {
            let (developed, metadata) = match (image, &self.result) {
                (Some(image), _) => (
                    self.edits(image.id).develop(&image.image),
                    self.image_metadata(image.id),
                ),
                (None, Some(result)) => (
                    self.panorama.edits.develop(&result.image),
                    self.panorama.metadata.clone(),
                ),
                (None, None) => continue,
            };
            service.export_with_metadata_and_options(
                &locator,
                &developed,
                Some(&metadata),
                options,
            )?;
            written += 1;
        }
        Ok(written)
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
                self.fail_stitch(error.to_string());
                Err(error)
            }
        }
    }

    /// The worker stitches a snapshot of the project. Changing the project
    /// meanwhile would attach the finished panorama to different images.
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
            .project
            .images()
            .iter()
            .any(|image| comparable_path(image.locator.as_str()) == target)
        {
            return Err(CoreError::WouldOverwriteSource(locator.display_name()));
        }
        Ok(())
    }

    fn invalidate_result(&mut self) {
        if self.result.take().is_some() {
            self.preview_selection();
        }
    }

    /// Shows the selected image, or the panorama when nothing is selected.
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

fn rotated_crop_image(
    fitted: &Arc<RgbaImage>,
    full: &RgbaImage,
    rotation: f32,
) -> (Arc<RgbaImage>, u32, u32) {
    let (source_width, source_height) =
        RgbaImage::rotated_dimensions(full.width(), full.height(), rotation);
    let image = if stitch_domain::rotation_is_identity(rotation) {
        fitted.clone()
    } else {
        Arc::new(fitted.rotated(rotation))
    };
    (image, source_width, source_height)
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

fn export_stem(locator: &ImageLocator, fallback: u64) -> String {
    Path::new(locator.as_str())
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| format!("image-{fallback}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::hint::black_box;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use stitch_domain::{ImageRepository, LoadedImage};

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
        let service = ProjectService::new(repo);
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
        let service = ProjectService::new(repo);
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
        let service = ProjectService::new(repo);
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
        let service = ProjectService::new(repo);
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

        // The first frame builds the downscaled base; later frames must be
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
        let service = ProjectService::new(repo.clone());
        let locators: Vec<ImageLocator> = (0..count)
            .map(|index| ImageLocator::new(format!("image-{index}.png")))
            .collect();
        workbench.add_images(&service, &locators).unwrap();
    }

    #[test]
    fn add_select_remove_flow() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        assert_eq!(workbench.project().len(), 3);
        assert_eq!(workbench.preview_target(), PreviewTarget::Image(ImageId(1)));
        let id = workbench.project().images()[2].id;
        workbench.select_image(id).unwrap();
        assert_eq!(workbench.preview_target(), PreviewTarget::Image(id));
        workbench.remove_image(id).unwrap();
        assert_eq!(workbench.project().len(), 2);
        assert!(workbench.preview().is_some());
    }

    #[test]
    fn cannot_add_more_than_sixteen() {
        let repo = repo_with(17);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 16);
        let service = ProjectService::new(repo.clone());
        let error = workbench
            .add_images(&service, &[ImageLocator::new("image-16.png")])
            .unwrap_err();
        assert!(matches!(error, CoreError::TooManyImages { max: 16 }));
    }

    #[test]
    fn reordering_invalidates_result_and_updates_status() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.project().images()[0].id;
        workbench.move_down(first).unwrap();
        assert_eq!(workbench.project().images()[1].id, first);
        assert!(matches!(workbench.status(), WorkbenchStatus::Ready(_)));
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

        let service = ProjectService::new(repo.clone());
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
        let service = ProjectService::new(repo);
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
        for image in workbench.project().images() {
            assert_eq!(workbench.edits(image.id), edits);
        }
    }

    #[test]
    fn batch_edits_reach_the_panorama_without_copying_crops() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        workbench.finish_stitch(StitchResult {
            image: Arc::new(RgbaImage::filled(8, 8, [10, 20, 30, 255])),
            placements: Vec::new(),
            diagnostics: stitch_domain::StitchDiagnostics::default(),
        });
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
        for image in workbench.project().images() {
            assert!(workbench.edits(image.id).invert);
            assert!(workbench.edits(image.id).crop.is_none());
        }
    }

    #[test]
    fn batch_edits_keep_each_existing_crop() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.project().images()[0].id;
        let second = workbench.project().images()[1].id;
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
    fn the_project_does_not_change_while_a_stitch_runs() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.project().images()[0].id;
        let job = workbench.begin_stitch().unwrap();
        let service = ProjectService::new(repo.clone());

        assert_eq!(
            workbench.add_images(&service, &[ImageLocator::new("image-2.png")]),
            Err(CoreError::Busy)
        );
        assert_eq!(workbench.remove_image(first), Err(CoreError::Busy));
        assert_eq!(workbench.move_down(first), Err(CoreError::Busy));
        workbench.clear();
        let options = StitchOptions {
            min_inliers: 40,
            ..StitchOptions::default()
        };
        workbench.update_options(options.clone());
        assert!(workbench.is_busy(), "the running job must stay visible");
        assert_eq!(workbench.project().len(), job.images.len());
        assert_eq!(workbench.project().images()[0].id, first);
        assert_ne!(workbench.options(), &options.sanitized());

        workbench.fail_stitch("cancelled");
        workbench.remove_image(first).unwrap();
        assert_eq!(workbench.project().len(), 1);
    }

    #[test]
    fn export_refuses_to_overwrite_a_source_image() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let service = ProjectService::new(repo.clone());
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
    fn batch_export_gives_every_file_its_own_name_and_spares_sources() {
        let repo = Arc::new(MemoryRepo::default());
        for name in [
            "a/scan.png",
            "b/scan.png",
            "c/scan.png",
            "out/scan-edited.png",
        ] {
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
        let service = ProjectService::new(repo.clone());
        let mut workbench = Workbench::new();
        workbench
            .add_images(
                &service,
                &[
                    ImageLocator::new("a/scan.png"),
                    ImageLocator::new("b/scan.png"),
                    ImageLocator::new("c/scan.png"),
                ],
            )
            .unwrap();
        workbench
            .export_all(&service, Path::new("export"), "png")
            .unwrap();
        let saved: Vec<String> = repo
            .saved
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        assert_eq!(
            saved,
            [
                "export/scan-edited.png",
                "export/scan-edited-2.png",
                "export/scan-edited-3.png",
            ]
        );

        workbench
            .add_images(&service, &[ImageLocator::new("out/scan-edited.png")])
            .unwrap();
        repo.saved.lock().unwrap().clear();
        assert!(matches!(
            workbench.export_all(&service, Path::new("out"), "png"),
            Err(CoreError::WouldOverwriteSource(_))
        ));
        assert!(
            repo.saved.lock().unwrap().is_empty(),
            "a refused batch must not write a partial set"
        );
    }

    fn repo_with_jpeg_qualities(qualities: &[Option<u8>]) -> Arc<MemoryRepo> {
        let repo = Arc::new(MemoryRepo::default());
        let mut map = repo.images.lock().unwrap();
        for (index, quality) in qualities.iter().enumerate() {
            let name = format!("image-{index}.jpg");
            map.insert(
                name.clone(),
                LoadedImage {
                    locator: ImageLocator::new(name.clone()),
                    name,
                    image: RgbaImage::filled(40, 30, [index as u8, 0, 0, 255]),
                    thumbnail: RgbaImage::filled(20, 15, [0, 0, 0, 255]),
                    metadata: PhotoMetadata::default(),
                    jpeg_quality: *quality,
                },
            );
        }
        drop(map);
        repo
    }

    fn add_jpegs(workbench: &mut Workbench, repo: &Arc<MemoryRepo>, count: usize) {
        let service = ProjectService::new(repo.clone());
        let locators: Vec<ImageLocator> = (0..count)
            .map(|index| ImageLocator::new(format!("image-{index}.jpg")))
            .collect();
        workbench.add_images(&service, &locators).unwrap();
    }

    #[test]
    fn export_quality_defaults_to_source_jpeg_quality() {
        let repo = repo_with_jpeg_qualities(&[Some(92), Some(80)]);
        let mut workbench = Workbench::new();
        add_jpegs(&mut workbench, &repo, 2);
        let first = workbench.project().images()[0].id;
        workbench.select_image(first).unwrap();
        assert_eq!(workbench.default_export_jpeg_quality(), 92);
        assert_eq!(workbench.default_batch_jpeg_quality(), 80);

        workbench.finish_stitch(StitchResult {
            image: Arc::new(RgbaImage::filled(8, 8, [10, 20, 30, 255])),
            placements: Vec::new(),
            diagnostics: stitch_domain::StitchDiagnostics::default(),
        });
        workbench.show_stitched().unwrap();
        assert_eq!(workbench.source_jpeg_quality(), Some(80));
        assert_eq!(workbench.default_export_jpeg_quality(), 80);

        let service = ProjectService::new(repo.clone());
        workbench
            .export(&service, &ImageLocator::new("out.jpg"))
            .unwrap();
        workbench
            .export_all(&service, Path::new("/tmp"), "jpg")
            .unwrap();
        let options = repo.saved_options.lock().unwrap();
        assert_eq!(options.len(), 4);
        assert!(options.iter().all(|(_, quality)| *quality == 80));
    }

    #[test]
    fn export_quality_falls_back_when_sources_are_not_jpeg() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        assert_eq!(
            workbench.default_export_jpeg_quality(),
            stitch_domain::DEFAULT_JPEG_QUALITY
        );
        assert_eq!(
            workbench.default_batch_jpeg_quality(),
            stitch_domain::DEFAULT_JPEG_QUALITY
        );
    }

    #[test]
    fn batch_export_writes_every_image() {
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
        let service = ProjectService::new(repo.clone());
        let count = workbench
            .export_all(&service, Path::new("/tmp"), "png")
            .unwrap();
        assert_eq!(count, 2);
        let saved = repo.saved.lock().unwrap();
        assert!(saved[0].0.ends_with("image-0-edited.png"));
        assert!(saved[1].0.ends_with("image-1-edited.png"));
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
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let job = workbench.begin_stitch().unwrap();
        assert_eq!(job.images.len(), 1);
        assert!(workbench.is_busy());
        assert!(workbench.begin_stitch().is_err());
        workbench.fail_stitch("cancelled");
        assert!(!workbench.is_busy());
    }

    #[test]
    fn panorama_keeps_tone_edits_across_restitches() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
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
        workbench.finish_stitch(result(8, 8));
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
        workbench.finish_stitch(result(8, 8));
        assert!(workbench.current_edits().crop.is_some());

        workbench.finish_stitch(result(12, 8));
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
    fn removing_part_of_the_set_keeps_the_panorama_edits() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        workbench.finish_stitch(small_panorama());
        let edited = EditSettings {
            invert: true,
            ..EditSettings::default()
        };
        workbench.update_current_edits(edited.clone());

        workbench
            .remove_image(workbench.project().images()[0].id)
            .unwrap();
        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.current_edits(), edited);
    }

    #[test]
    fn clearing_the_project_drops_the_panorama_edits() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        workbench.finish_stitch(small_panorama());
        workbench.update_current_edits(EditSettings {
            invert: true,
            ..EditSettings::default()
        });

        workbench.clear();
        add(&mut workbench, &repo, 1);
        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.current_edits(), EditSettings::default());
    }

    #[test]
    fn a_new_image_set_keeps_only_the_camera_and_lens() {
        let repo = repo_with(4);
        let service = ProjectService::new(repo);
        let mut workbench = Workbench::new();
        let load = |workbench: &mut Workbench, names: &[&str]| {
            let locators: Vec<ImageLocator> =
                names.iter().map(|name| ImageLocator::new(*name)).collect();
            workbench.add_images(&service, &locators).unwrap()
        };
        let old = load(&mut workbench, &["image-0.png", "image-1.png"]);
        workbench.finish_stitch(small_panorama());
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

        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.current_edits(), EditSettings::default());
        let metadata = workbench.current_metadata();
        assert_eq!(metadata.camera, "Nikon FM2");
        assert_eq!(metadata.lens, "Nikkor 50mm f/1.8");
        assert!(metadata.film.is_empty());
    }

    #[test]
    fn rough_placements_travel_with_the_job() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let second = workbench.project().images()[1].id;
        let placement = Homography::translation(12.0, 4.0);
        workbench.set_manual_placement(second, placement);
        let job = workbench.begin_stitch().unwrap();
        assert_eq!(job.manual, vec![None, Some(placement)]);
        workbench.fail_stitch("cancelled");

        workbench.move_down(second).unwrap();
        assert_eq!(workbench.manual_placements(), vec![None, None]);
    }

    #[test]
    fn rotation_reaches_the_job_and_the_base_preview() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.project().images()[0].id;
        workbench.update_edits(
            first,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        let preview = workbench.base_preview().unwrap();
        assert_eq!((preview.image.width(), preview.image.height()), (30, 40));
        let job = workbench.begin_stitch().unwrap();
        assert_eq!(job.rotations, vec![90.0, 0.0]);
    }

    #[test]
    fn batch_edits_preserve_each_image_rotation() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.project().images()[0].id;
        let second = workbench.project().images()[1].id;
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
        let ids: Vec<ImageId> = workbench.project().images().iter().map(|i| i.id).collect();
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
            vec![None, None, Some(placement)]
        );

        workbench.update_edits(ids[0], rotated);
        assert_eq!(workbench.manual_placements(), vec![None, None, None]);
    }

    #[test]
    fn panorama_inherits_and_exports_the_source_metadata() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let id = workbench.selected().unwrap();
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            film: "Kodak Portra 400".to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.update_image_metadata(id, metadata.clone());
        workbench.finish_stitch(StitchResult {
            image: Arc::new(RgbaImage::filled(8, 8, [10, 20, 30, 255])),
            placements: Vec::new(),
            diagnostics: stitch_domain::StitchDiagnostics::default(),
        });
        workbench.show_stitched().unwrap();
        assert_eq!(workbench.current_metadata(), metadata);

        let service = ProjectService::new(repo.clone());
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
        for image in workbench.project().images() {
            assert_eq!(workbench.image_metadata(image.id), metadata);
        }

        workbench.finish_stitch(small_panorama());
        let panorama = PhotoMetadata {
            film: "Ilford HP5".to_owned(),
            ..metadata
        };
        workbench.apply_metadata_to_all(panorama.clone());
        assert_eq!(workbench.current_metadata(), panorama);
    }

    #[test]
    fn the_panorama_takes_its_metadata_from_the_first_image_once() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let ids: Vec<ImageId> = workbench.project().images().iter().map(|i| i.id).collect();
        let film = |name: &str| PhotoMetadata {
            film: name.to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.apply_metadata_to_all(film("Kodak Portra 400"));
        workbench.update_image_metadata(ids[0], film("Kodak Ektar 100"));
        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.current_metadata(), film("Kodak Ektar 100"));

        workbench.update_current_metadata(film("Ilford HP5"));
        workbench.move_down(ids[0]).unwrap();
        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.current_metadata(), film("Ilford HP5"));
    }

    #[test]
    fn preview_follows_every_edit_and_image() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let ids: Vec<ImageId> = workbench.project().images().iter().map(|i| i.id).collect();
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
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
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

        workbench.finish_stitch(small_panorama());
        assert_eq!(size(&workbench), (8, 8));
        workbench.finish_stitch(StitchResult {
            image: Arc::new(RgbaImage::filled(12, 6, [10, 20, 30, 255])),
            ..small_panorama()
        });
        assert_eq!(size(&workbench), (12, 6));
    }

    #[test]
    fn histogram_follows_edits_and_images() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let ids: Vec<ImageId> = workbench.project().images().iter().map(|i| i.id).collect();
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
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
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
    fn actions_follow_the_project_and_the_job() {
        let repo = repo_with(MAX_IMAGES);
        let mut workbench = Workbench::new();
        assert!(workbench.can_add());
        assert!(!workbench.can_stitch());
        assert!(!workbench.can_export());
        assert!(!workbench.has_preview());
        assert_eq!(workbench.remaining_slots(), MAX_IMAGES);

        add(&mut workbench, &repo, 1);
        assert!(workbench.can_stitch());
        assert!(workbench.can_export());
        assert!(workbench.has_preview());

        workbench.begin_stitch().unwrap();
        assert!(!workbench.can_stitch());
        assert!(!workbench.can_export());
        workbench.finish_stitch(small_panorama());

        let service = ProjectService::new(repo);
        let rest: Vec<ImageLocator> = (1..MAX_IMAGES)
            .map(|index| ImageLocator::new(format!("image-{index}.png")))
            .collect();
        workbench.add_images(&service, &rest).unwrap();
        assert!(!workbench.can_add());
        assert_eq!(workbench.remaining_slots(), 0);
    }

    #[test]
    fn changing_options_drops_the_result() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        workbench.finish_stitch(small_panorama());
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
        let second = workbench.project().images()[1].id;
        workbench.set_manual_placement(second, Homography::translation(f64::NAN, 0.0));
        assert_eq!(workbench.manual_placements(), vec![None, None]);

        let placement = Homography::translation(12.0, 4.0);
        workbench.set_manual_placement(second, placement);
        assert_eq!(workbench.manual_placements(), vec![None, Some(placement)]);
        workbench.clear_manual_placements();
        assert_eq!(workbench.manual_placements(), vec![None, None]);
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
        let service = ProjectService::new(repo.clone());
        workbench
            .add_images(&service, &[ImageLocator::new("image-0.png")])
            .unwrap();

        let id = workbench.selected().unwrap();
        assert_eq!(workbench.image_metadata(id), metadata);
        assert_eq!(workbench.current_metadata(), metadata);
    }

    #[test]
    fn panorama_does_not_inherit_the_source_rotation() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let id = workbench.selected().unwrap();
        workbench.update_edits(
            id,
            EditSettings {
                invert: true,
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        workbench.finish_stitch(StitchResult {
            image: Arc::new(RgbaImage::filled(10, 20, [1, 2, 3, 255])),
            placements: Vec::new(),
            diagnostics: stitch_domain::StitchDiagnostics::default(),
        });
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert_eq!(panorama.rotation, 0.0);
    }
}
