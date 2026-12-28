//! Fixtures shared by the tests of the workbench modules.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stitch_application::{
    FeatureService, FilmService, RegistrationService, RollService, StitchService, SystemClock,
};
use stitch_domain::edit::Flip;
use stitch_domain::{
    CoreError, CoreResult, Crop, CropSelection, ImageId, ImageLocator, ImageRepository,
    LoadedImage, Orientation, PanoramaId, PhotoMetadata, PreviewSize, RgbaImage, RollItem,
    RollList, SaveOptions, Scan, StitchResult,
};
use stitch_testkit::{
    InMemoryCompositor, InMemoryFeatureExtractor, InMemoryHomographyEstimator, InMemoryMatcher,
    InMemoryOverlapAligner,
};

use crate::previews::Previews;
use crate::*;

/// A stitcher that finds no matches in flat frames.
pub(crate) fn stitch_service() -> StitchService {
    StitchService::new(
        RegistrationService::new(
            FeatureService::new(
                Arc::new(InMemoryFeatureExtractor),
                Arc::new(InMemoryMatcher),
                Arc::new(InMemoryHomographyEstimator),
            ),
            FilmService::new(Arc::new(InMemoryOverlapAligner)),
        ),
        Arc::new(InMemoryCompositor),
        Arc::new(SystemClock),
    )
}

/// Stitches the active panorama on the calling thread.
pub(crate) fn stitch_now(workbench: &mut Workbench, service: &RollService) -> CoreResult<()> {
    let job = workbench.begin_stitch()?;
    let panorama = job
        .run(&stitch_service(), service, &|_| {})
        .inspect_err(|error| workbench.fail_stitch_error(error))?;
    workbench.finish_stitch(panorama);
    Ok(())
}

impl Workbench {
    /// Makes previews with the longest side `size`, whatever the photo.
    pub(crate) fn set_preview_size(&mut self, size: u32) {
        let size = PreviewSize {
            percent: 100,
            min: size,
            max: size,
        };
        self.previews = Previews::new(size, self.previews.crop_size);
        self.revision += 1;
    }

    /// Imports scans with [`Jobs`], as the app does, and waits for them. The
    /// first new frame is selected.
    pub(crate) fn import<S: AsRef<str>>(
        &mut self,
        service: &RollService,
        names: &[S],
    ) -> Vec<ImageId> {
        self.ensure_idle().unwrap();
        let before = self.roll().len();
        let mut jobs = Jobs::new(
            service.clone(),
            stitch_service(),
            Arc::new(|| {}),
            Arc::new(|| {}),
        );
        jobs.add(names.iter().map(|name| name.as_ref().into()).collect());
        while !jobs.is_idle(self) {
            jobs.poll(self);
            std::thread::sleep(Duration::from_millis(1));
        }
        let added = frame_ids(self).split_off(before);
        assert_eq!(added.len(), names.len(), "every scan loads");
        added
    }
}

pub(crate) fn workbench_with_frame(name: &str, frame: RgbaImage) -> (Workbench, ImageId) {
    let repo = Arc::new(MemoryRepo::default());
    repo.images.lock().unwrap().insert(
        name.to_owned(),
        LoadedImage {
            locator: ImageLocator::new(name),
            name: name.to_owned(),
            image: frame,
            thumbnail: RgbaImage::from_fn(8, 6, |_, _| [0, 0, 0, 255]),
            metadata: PhotoMetadata::default(),
            jpeg_quality: None,
        },
    );
    let mut workbench = Workbench::new();
    workbench.import(&RollService::new(repo), &[name]);
    let id = workbench.shown_frame().unwrap();
    (workbench, id)
}

/// One display frame at 60 Hz.
pub(crate) const FRAME_BUDGET: Duration = Duration::from_micros(16_667);

pub(crate) fn patterned_image(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        let noise = x.wrapping_mul(31) ^ y.wrapping_mul(17);
        [noise as u8, (noise >> 8) as u8, (noise >> 16) as u8, 255]
    })
}

pub(crate) fn workbench_with(image: RgbaImage) -> Workbench {
    workbench_with_frame("frame.png", image).0
}

#[derive(Clone, Debug)]
pub(crate) struct SavedFile {
    pub(crate) path: String,
    pub(crate) image: RgbaImage,
    pub(crate) metadata: Option<PhotoMetadata>,
    pub(crate) jpeg_quality: u8,
}

#[derive(Default)]
pub(crate) struct MemoryRepo {
    pub(crate) images: Mutex<HashMap<String, LoadedImage>>,
    pub(crate) saved: Mutex<Vec<SavedFile>>,
    /// Folders and the files in them.
    pub(crate) folders: Mutex<HashMap<String, Vec<String>>>,
}

/// A folder name [`MemoryRepo`] refuses to create.
pub(crate) const LOCKED_FOLDER: &str = "locked";

/// Loading or saving a file with this name panics.
pub(crate) const CRASHING_FILE: &str = "crash.png";

fn crash_at(locator: &ImageLocator) {
    assert_ne!(locator.display_name(), CRASHING_FILE, "a crash in a test");
}

impl ImageRepository for MemoryRepo {
    fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
        crash_at(locator);
        self.images
            .lock()
            .unwrap()
            .get(locator.as_str())
            .cloned()
            .ok_or_else(|| CoreError::NotFound(locator.as_str().to_owned()))
    }

    fn save(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        crash_at(locator);
        self.saved.lock().unwrap().push(SavedFile {
            path: locator.as_str().to_owned(),
            image: image.clone(),
            metadata: metadata.cloned(),
            jpeg_quality: options.jpeg_quality,
        });
        Ok(())
    }

    fn is_folder(&self, locator: &ImageLocator) -> bool {
        self.folders.lock().unwrap().contains_key(locator.as_str())
    }

    fn files_in(&self, folder: &ImageLocator) -> Vec<ImageLocator> {
        self.folders
            .lock()
            .unwrap()
            .get(folder.as_str())
            .map(|files| {
                files
                    .iter()
                    .map(|file| ImageLocator::new(file.as_str()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn exists(&self, locator: &ImageLocator) -> bool {
        self.images.lock().unwrap().contains_key(locator.as_str())
            || self.is_folder(locator)
            || self
                .saved
                .lock()
                .unwrap()
                .iter()
                .any(|saved| saved.path == locator.as_str())
    }

    fn create_folder(&self, folder: &ImageLocator) -> CoreResult<()> {
        if folder.display_name() == LOCKED_FOLDER {
            return Err(CoreError::Io {
                path: folder.as_str().to_owned(),
                message: "permission denied".to_owned(),
            });
        }
        self.folders
            .lock()
            .unwrap()
            .entry(folder.as_str().to_owned())
            .or_default();
        Ok(())
    }
}

pub(crate) fn repo_with(count: usize) -> Arc<MemoryRepo> {
    let repo = Arc::new(MemoryRepo::default());
    let mut map = repo.images.lock().unwrap();
    for index in 0..count {
        let name = format!("image-{index}.png");
        map.insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: RgbaImage::from_fn(40, 30, |_, _| [index as u8, 0, 0, 255]),
                thumbnail: RgbaImage::from_fn(20, 15, |_, _| [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
    }
    drop(map);
    repo
}

pub(crate) fn add(workbench: &mut Workbench, repo: &Arc<MemoryRepo>, count: usize) {
    let service = RollService::new(repo.clone());
    let names: Vec<String> = (0..count)
        .map(|index| format!("image-{index}.png"))
        .collect();
    workbench.import(&service, &names);
}

pub(crate) fn frame_ids(workbench: &Workbench) -> Vec<ImageId> {
    workbench
        .roll()
        .images()
        .iter()
        .map(|image| image.id)
        .collect()
}

pub(crate) fn stitch(workbench: &mut Workbench, result: StitchResult) {
    workbench.begin_stitch().unwrap();
    workbench.finish_stitch(result);
}

pub(crate) fn stitch_panorama(workbench: &mut Workbench, id: PanoramaId) {
    workbench.begin_stitch_panorama(id).unwrap();
    workbench.finish_stitch(small_panorama());
}

pub(crate) fn roll_with_named_panorama(repo: &Arc<MemoryRepo>) -> Workbench {
    let mut workbench = Workbench::new();
    add(&mut workbench, repo, 5);
    let ids = frame_ids(&workbench);
    let lake = workbench.group_frames(&ids[0..2]).unwrap();
    workbench.group_frames(&ids[2..4]).unwrap();
    workbench.rename_panorama(lake, "Lake at Dusk");
    stitch_panorama(&mut workbench, lake);
    workbench
}

/// Keeps the full image in memory. Outside tests every result is stored.
impl From<StitchResult> for StitchedPanorama {
    fn from(result: StitchResult) -> Self {
        Self {
            thumbnail: result.image.clone(),
            scan: Scan::decoded(result.image),
            placements: result.placements,
            diagnostics: result.diagnostics,
        }
    }
}

pub(crate) fn small_panorama() -> StitchResult {
    StitchResult {
        image: Arc::new(RgbaImage::from_fn(8, 8, |_, _| [10, 20, 30, 255])),
        placements: Vec::new(),
        diagnostics: stitch_domain::StitchDiagnostics::default(),
    }
}

/// A crop to the pixels `[x, y, width, height]` of a photo that lies as in
/// `drawn`. `photo_size` is the size before the rotation.
pub(crate) fn crop_of(
    [x, y, width, height]: [u32; 4],
    photo_size: (u32, u32),
    drawn: Orientation,
) -> Crop {
    let (across, down) = RgbaImage::rotated_dimensions(photo_size.0, photo_size.1, drawn.rotation);
    let part = |pixels: u32, side: u32| pixels as f32 / side as f32;
    let selection = CropSelection {
        left: part(x, across),
        top: part(y, down),
        right: part(x + width, across),
        bottom: part(y + height, down),
    };
    Crop::new(selection, drawn)
}

/// The pixels `[x, y, width, height]` that the crop of a photo keeps.
pub(crate) fn cropped_pixels(workbench: &Workbench, photo: RollItem) -> Option<[u32; 4]> {
    let size = workbench.photo_size(photo)?;
    let crop = workbench.photo_edits(photo).crop_rect(size)?;
    Some([crop.x, crop.y, crop.width, crop.height])
}

/// The pixels that the crop of the shown photo keeps.
pub(crate) fn shown_crop(workbench: &Workbench) -> Option<[u32; 4]> {
    cropped_pixels(workbench, workbench.shown_photo()?)
}

/// The unedited preview of the photo on the canvas.
pub(crate) fn shown_unedited(workbench: &Workbench) -> Option<PreviewInfo> {
    let shown = workbench.showing(workbench.shown_photo()?);
    workbench.previews.unedited(&shown)
}

pub(crate) fn frame(id: u64) -> FrameRow {
    FrameRow {
        id: ImageId(id),
        number: id as usize,
        file_name: format!("scan_{id}.tif"),
        monochrome: false,
    }
}

/// A panorama of the frames 1 and 2, then the single photos 3 and 4.
pub(crate) fn small_view() -> RollView {
    let mut list = RollList::new(ids(&[1, 2, 3, 4]));
    list.group(&ids(&[1, 2])).unwrap();
    RollView {
        name: "Roll 12".to_owned(),
        list,
        panoramas: vec![PanoramaRow {
            id: PanoramaId(1),
            name: "FSC_001".to_owned(),
            named: false,
            frames: vec![frame(1), frame(2)],
            state: StitchState::NotStitched,
        }],
        singles: vec![frame(3), frame(4)],
    }
}

pub(crate) fn ids(values: &[u64]) -> Vec<ImageId> {
    values.iter().map(|v| ImageId(*v)).collect()
}

/// Turns the shown photo to `degrees` as the viewer sees it.
pub(crate) fn turn_to(workbench: &mut Workbench, degrees: f32) {
    let mut edits = workbench.current_edits();
    edits.set_view_rotation(degrees);
    workbench.update_current_edits(edits);
}

/// Mirrors the shown photo, if there is one.
pub(crate) fn flip(workbench: &mut Workbench, flip: Flip) {
    let mut edits = workbench.current_edits();
    edits.toggle_flip(flip);
    workbench.update_current_edits(edits);
}
