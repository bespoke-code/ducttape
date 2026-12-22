//! Use case: load frames into a roll and export results.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use stitch_domain::{
    CoreResult, ImageId, ImageLocator, ImageRepository, LoadedFrame, PanoramaStore, PhotoMetadata,
    PreviewCache, RgbaImage, Roll, SaveOptions, Scan,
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
    panoramas: Option<Arc<dyn PanoramaStore>>,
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
            panoramas: None,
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

    /// Keeps stitched panoramas in `store`. Without one, they stay in memory.
    pub fn with_panorama_store(mut self, store: Arc<dyn PanoramaStore>) -> Self {
        self.panoramas = Some(store);
        self
    }

    /// Stores a stitched panorama and keeps only its preview in memory, as
    /// for frames. The stored image is deleted when the last copy of the
    /// returned scan is dropped.
    pub fn store_panorama(&self, panorama: &RgbaImage) -> CoreResult<Scan> {
        let Some(store) = &self.panoramas else {
            return Ok(Scan::decoded(panorama.clone()));
        };
        let (locator, repository) = store.store(panorama)?;
        Ok(Scan::on_disk(
            panorama,
            locator,
            repository,
            self.previews.clone(),
            self.limits.preview_size,
        ))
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
}
