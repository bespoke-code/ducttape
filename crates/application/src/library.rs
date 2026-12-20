//! Use case: load frames into a roll and export results.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use stitch_domain::{
    CoreError, CoreResult, ImageId, ImageLocator, ImageRepository, LoadedFrame, LoadedImage,
    PhotoMetadata, PreviewCache, RgbaImage, Roll, SaveOptions, Scan,
};

use crate::config::MemoryLimits;

/// One loaded frame, or why its file could not be loaded.
pub type FrameLoad = CoreResult<LoadedFrame>;

/// Application service around image persistence.
#[derive(Clone)]
pub struct RollService {
    repository: Arc<dyn ImageRepository>,
    limits: MemoryLimits,
    previews: Arc<PreviewCache>,
    panorama_dir: PathBuf,
}

/// Memory limit used when nothing else is configured.
const DEFAULT_TOTAL: u64 = 4 << 30;

impl RollService {
    pub fn new(repository: Arc<dyn ImageRepository>) -> Self {
        let limits = MemoryLimits::with_total(DEFAULT_TOTAL);
        Self {
            repository,
            limits,
            previews: Arc::new(PreviewCache::new(limits.previews)),
            panorama_dir: std::env::temp_dir(),
        }
    }

    /// Limits the memory that frame previews and the decodes in flight may
    /// use together. The previews get their share; the rest decides how
    /// many images decode at once.
    pub fn with_limits(mut self, limits: MemoryLimits) -> Self {
        self.reconfigure(limits);
        self
    }

    /// Applies new limits. The preview cache is shared by all copies of the
    /// service and drops previews at once; an import that runs keeps the
    /// number of workers it started with.
    pub fn reconfigure(&mut self, limits: MemoryLimits) {
        self.limits = limits;
        self.previews.set_limit(limits.previews);
    }

    pub const fn limits(&self) -> MemoryLimits {
        self.limits
    }

    pub fn repository(&self) -> &Arc<dyn ImageRepository> {
        &self.repository
    }

    pub fn previews(&self) -> &Arc<PreviewCache> {
        &self.previews
    }

    /// Loads all locators and appends them to the roll.
    ///
    /// Loading is transactional per call: if any image fails to load, the
    /// roll is left untouched.
    pub fn add_images(
        &self,
        roll: &mut Roll,
        locators: &[ImageLocator],
    ) -> CoreResult<Vec<ImageId>> {
        let added = self.add_images_with_metadata(roll, locators)?;
        Ok(added.into_iter().map(|(id, _)| id).collect())
    }

    /// Loads images and returns the metadata read from each file.
    pub fn add_images_with_metadata(
        &self,
        roll: &mut Roll,
        locators: &[ImageLocator],
    ) -> CoreResult<Vec<(ImageId, PhotoMetadata)>> {
        if locators.is_empty() {
            return Ok(Vec::new());
        }
        let frames = self.load_all(locators)?;
        Ok(frames
            .into_iter()
            .map(|mut frame| {
                let metadata = std::mem::take(&mut frame.metadata);
                (roll.add_loaded(frame), metadata)
            })
            .collect())
    }

    /// Decodes one image and keeps only its thumbnail and preview.
    fn load_frame(&self, locator: &ImageLocator) -> FrameLoad {
        let loaded = self.repository.load(locator)?;
        let scan = Scan::on_disk(
            &loaded.image,
            loaded.locator.clone(),
            self.repository.clone(),
            self.previews.clone(),
            self.limits.preview_size,
        );
        Ok(LoadedFrame::new(loaded, scan))
    }

    /// Decodes the locators on parallel workers and returns them in order.
    fn load_all(&self, locators: &[ImageLocator]) -> CoreResult<Vec<LoadedFrame>> {
        let arrived = Mutex::new(Vec::with_capacity(locators.len()));
        self.load_frames(locators, &AtomicBool::new(false), &|index, result| {
            arrived
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((index, result));
        });
        let mut arrived = arrived
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        arrived.sort_unstable_by_key(|(index, _)| *index);
        arrived.into_iter().map(|(_, result)| result).collect()
    }

    /// Decodes the locators on parallel workers and hands each result to
    /// `deliver` with its index as soon as it is ready, in no fixed order.
    ///
    /// Decoding a large scan is single-threaded and takes most of the load
    /// time, so a few workers cut opening a folder by several times. No new
    /// decode starts once `cancel` is set; the call returns when the decodes
    /// in flight are done.
    pub fn load_frames(
        &self,
        locators: &[ImageLocator],
        cancel: &AtomicBool,
        deliver: &(dyn Fn(usize, FrameLoad) + Sync),
    ) {
        let next = AtomicUsize::new(0);
        let work = || loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(locator) = locators.get(index) else {
                break;
            };
            deliver(index, self.load_frame(locator));
        };
        let workers = self.load_workers(locators);
        if workers <= 1 {
            work();
            return;
        }
        thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(work);
            }
        });
    }

    /// How many decodes fit in the memory limit at once.
    ///
    /// The previews may fill their share of the limit. Each decode in
    /// flight needs its full peak on top, because the decoded image is
    /// dropped only after its preview is made. One worker always runs.
    fn load_workers(&self, locators: &[ImageLocator]) -> usize {
        let most = self.limits.parallel_imports;
        let peak = locators
            .iter()
            .filter_map(|locator| self.repository.estimate_load(locator))
            .map(|estimate| estimate.peak)
            .max()
            .unwrap_or(0);
        let fitting = match peak {
            0 => most,
            _ => (self.limits.total.saturating_sub(self.limits.previews) / peak)
                .try_into()
                .unwrap_or(usize::MAX),
        };
        fitting.clamp(1, most).min(locators.len().max(1))
    }

    pub fn export(&self, locator: &ImageLocator, image: &RgbaImage) -> CoreResult<()> {
        self.repository.save(locator, image)
    }

    /// Exports an image and embeds the given descriptive metadata when possible.
    pub fn export_with_metadata(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
    ) -> CoreResult<()> {
        self.repository.save_with_metadata(locator, image, metadata)
    }

    /// Exports an image with metadata and explicit encoder settings.
    pub fn export_with_metadata_and_options(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        self.repository
            .save_with_metadata_and_options(locator, image, metadata, options)
    }

    /// Writes stitched panoramas into `directory`, the cache directory of
    /// the app, in place of the system temporary directory.
    pub fn with_cache_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.panorama_dir = directory.into();
        self
    }

    /// Writes a stitched panorama to the cache directory and keeps only its
    /// preview in memory, as for frames. The file is deleted when the last
    /// copy of the returned scan is dropped.
    pub fn store_panorama(&self, panorama: &RgbaImage) -> CoreResult<Scan> {
        let file = PanoramaFile::write(&self.panorama_dir, panorama)?;
        let locator = ImageLocator::from(file.path.as_path());
        Ok(Scan::on_disk(
            panorama,
            locator,
            Arc::new(file),
            self.previews.clone(),
            self.limits.preview_size,
        ))
    }
}

/// Raw pixels of a stitched panorama in the cache directory: width and
/// height as little-endian `u32`, then the RGBA rows. No encoder runs, so
/// a panorama of hundreds of megabytes writes and reads at disk speed.
struct PanoramaFile {
    path: PathBuf,
}

static NEXT_PANORAMA_FILE: AtomicU64 = AtomicU64::new(0);

impl PanoramaFile {
    fn write(directory: &Path, panorama: &RgbaImage) -> CoreResult<Self> {
        let number = NEXT_PANORAMA_FILE.fetch_add(1, Ordering::Relaxed);
        let file = Self {
            path: directory.join(format!("panorama-{}-{number}.rgba", std::process::id())),
        };
        let write = || -> io::Result<()> {
            fs::create_dir_all(directory)?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file.path)?;
            out.write_all(&panorama.width().to_le_bytes())?;
            out.write_all(&panorama.height().to_le_bytes())?;
            out.write_all(panorama.pixels())
        };
        // On an error `file` is dropped and removes the partial file.
        write().map_err(|error| file.io_error(&error))?;
        Ok(file)
    }

    fn read(&self) -> CoreResult<RgbaImage> {
        let read = || -> io::Result<(u32, u32, Vec<u8>)> {
            let mut input = File::open(&self.path)?;
            let mut size = [0; 8];
            input.read_exact(&mut size)?;
            let [w0, w1, w2, w3, h0, h1, h2, h3] = size;
            let width = u32::from_le_bytes([w0, w1, w2, w3]);
            let height = u32::from_le_bytes([h0, h1, h2, h3]);
            let mut pixels = vec![0; width as usize * height as usize * 4];
            input.read_exact(&mut pixels)?;
            Ok((width, height, pixels))
        };
        let (width, height, pixels) = read().map_err(|error| self.io_error(&error))?;
        RgbaImage::new(width, height, pixels)
    }

    fn io_error(&self, error: &io::Error) -> CoreError {
        CoreError::Io {
            path: self.path.display().to_string(),
            message: error.to_string(),
        }
    }
}

impl ImageRepository for PanoramaFile {
    fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
        let image = self.read()?;
        Ok(LoadedImage {
            locator: locator.clone(),
            name: locator.display_name(),
            thumbnail: image.thumbnail(32),
            image,
            metadata: PhotoMetadata::default(),
            jpeg_quality: None,
        })
    }

    fn load_pixels(&self, _: &ImageLocator) -> CoreResult<RgbaImage> {
        self.read()
    }

    fn save(&self, locator: &ImageLocator, _: &RgbaImage) -> CoreResult<()> {
        Err(CoreError::UnsupportedFormat(locator.as_str().to_owned()))
    }
}

impl Drop for PanoramaFile {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.path) {
            if error.kind() != io::ErrorKind::NotFound {
                log::warn!("cannot delete {}: {error}", self.path.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use stitch_domain::{CoreError, LoadEstimate, LoadedImage};

    /// Records how many loads overlap and fails one named locator.
    #[derive(Default)]
    struct SlowRepository {
        active: AtomicUsize,
        peak: AtomicUsize,
        estimate: Option<LoadEstimate>,
    }

    impl ImageRepository for SlowRepository {
        fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(30));
            self.active.fetch_sub(1, Ordering::SeqCst);
            if locator.as_str() == "broken" {
                return Err(CoreError::NotFound("broken".to_owned()));
            }
            let index: u8 = locator.as_str().parse().unwrap();
            Ok(LoadedImage {
                locator: locator.clone(),
                name: locator.as_str().to_owned(),
                image: RgbaImage::filled(2, 2, [index, 0, 0, 255]),
                thumbnail: RgbaImage::filled(1, 1, [index, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            })
        }

        fn estimate_load(&self, _locator: &ImageLocator) -> Option<LoadEstimate> {
            self.estimate
        }

        fn save(&self, _locator: &ImageLocator, _image: &RgbaImage) -> CoreResult<()> {
            Ok(())
        }
    }

    #[test]
    fn the_memory_limit_bounds_parallel_loads() {
        let estimate = LoadEstimate {
            retained: 1_000,
            peak: 3_000,
        };
        let repository = Arc::new(SlowRepository {
            estimate: Some(estimate),
            ..SlowRepository::default()
        });
        // Previews may keep 2,000 bytes; 6,000 more fit two decodes.
        let service =
            RollService::new(repository.clone()).with_limits(MemoryLimits::with_total(8_000));
        let locators: Vec<ImageLocator> =
            (0..8).map(|i| ImageLocator::new(i.to_string())).collect();
        let mut roll = Roll::new();
        assert_eq!(
            service.load_workers(&locators),
            2.min(
                thread::available_parallelism()
                    .map(|c| c.get())
                    .unwrap_or(1)
            )
        );
        service.add_images(&mut roll, &locators).unwrap();
        assert!(repository.peak.load(Ordering::SeqCst) <= 2);

        let tight = RollService::new(repository).with_limits(MemoryLimits::with_total(1_000));
        assert_eq!(tight.load_workers(&locators), 1);
    }

    #[test]
    fn images_load_in_parallel_and_keep_their_order() {
        let repository = Arc::new(SlowRepository::default());
        let service = RollService::new(repository.clone());
        let locators: Vec<ImageLocator> =
            (0..8).map(|i| ImageLocator::new(i.to_string())).collect();
        let mut roll = Roll::new();
        service.add_images(&mut roll, &locators).unwrap();

        let order: Vec<u8> = roll
            .images()
            .iter()
            .map(|image| image.scan.preview(3072).unwrap().pixel(0, 0)[0])
            .collect();
        assert_eq!(order, (0..8).collect::<Vec<u8>>());
        let cores = thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1);
        if cores > 1 {
            assert!(
                repository.peak.load(Ordering::SeqCst) > 1,
                "loads ran one at a time"
            );
        }
        assert!(repository.peak.load(Ordering::SeqCst) <= cores);
    }

    #[test]
    fn frames_arrive_one_by_one_until_cancelled() {
        let service = RollService::new(Arc::new(SlowRepository::default()));
        let locators: Vec<ImageLocator> =
            (0..40).map(|i| ImageLocator::new(i.to_string())).collect();
        let cancel = AtomicBool::new(false);
        let arrived = Mutex::new(Vec::new());
        service.load_frames(&locators, &cancel, &|index, result| {
            assert!(result.is_ok());
            let mut arrived = arrived.lock().unwrap();
            arrived.push(index);
            if arrived.len() == 3 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        let arrived = arrived.into_inner().unwrap();
        // Decodes already in flight still finish, but no new one starts.
        let cores = thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1);
        assert!(arrived.len() >= 3 && arrived.len() < 3 + cores);
    }

    #[test]
    fn one_failed_load_leaves_the_roll_unchanged() {
        let service = RollService::new(Arc::new(SlowRepository::default()));
        let locators = ["0", "1", "broken", "3"].map(ImageLocator::new);
        let mut roll = Roll::new();
        assert!(matches!(
            service.add_images(&mut roll, &locators),
            Err(CoreError::NotFound(_))
        ));
        assert!(roll.is_empty());
    }

    fn files_in(directory: &Path) -> usize {
        fs::read_dir(directory).map_or(0, Iterator::count)
    }

    #[test]
    fn a_stored_panorama_keeps_only_its_preview_until_the_last_copy_drops() {
        let directory =
            std::env::temp_dir().join(format!("scan-to-img-test-panoramas-{}", std::process::id()));
        let service =
            RollService::new(Arc::new(SlowRepository::default())).with_cache_dir(&directory);
        let panorama = Arc::new(RgbaImage::from_fn(5000, 40, |x, y| {
            [(x % 256) as u8, y as u8, 9, 255]
        }));

        let scan = service.store_panorama(&panorama).unwrap();
        assert_eq!(Arc::strong_count(&panorama), 1);
        assert!(format!("{scan:?}").contains("on disk"));
        assert_eq!(files_in(&directory), 1);
        assert_eq!(scan.preview(3072).unwrap().width(), 3072);
        assert_eq!(scan.decode().unwrap().pixels(), panorama.pixels());

        let copy = scan.clone();
        drop(scan);
        assert_eq!(files_in(&directory), 1);
        drop(copy);
        assert_eq!(files_in(&directory), 0);
        fs::remove_dir(&directory).unwrap();
    }
}
