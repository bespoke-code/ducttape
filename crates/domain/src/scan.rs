//! Scans that stay on disk until a step needs their full resolution.
//!
//! A roll can hold dozens of large scans. Only the downscaled preview of a
//! frame stays in memory, in a cache with a byte limit that all frames share.
//! Stitching and export decode the full image again and release it after use.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::image::RgbaImage;
use crate::locator::ImageLocator;
use crate::ports::ImageRepository;
use crate::CoreResult;

/// Previews of scans on disk, least recently used first out.
pub struct PreviewCache {
    limit: AtomicU64,
    next_key: AtomicU64,
    state: Mutex<CacheState>,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<u64, CacheEntry>,
    bytes: u64,
    clock: u64,
}

struct CacheEntry {
    image: Arc<RgbaImage>,
    /// Longest side the preview was made for.
    size: u32,
    used: u64,
}

impl PreviewCache {
    /// A cache that holds at most `limit` bytes of preview pixels. The most
    /// recent preview always stays, even when it alone is above the limit.
    pub fn new(limit: u64) -> Self {
        Self {
            limit: AtomicU64::new(limit),
            next_key: AtomicU64::new(0),
            state: Mutex::new(CacheState::default()),
        }
    }

    fn limit(&self) -> u64 {
        self.limit.load(Ordering::Relaxed)
    }

    /// Changes the byte limit and drops the least recently used previews
    /// that no longer fit.
    pub fn set_limit(&self, limit: u64) {
        self.limit.store(limit, Ordering::Relaxed);
        let mut state = self.lock();
        Self::evict(&mut state, limit, None);
    }

    fn key(&self) -> u64 {
        self.next_key.fetch_add(1, Ordering::Relaxed)
    }

    fn get(&self, key: u64, size: u32) -> Option<Arc<RgbaImage>> {
        let mut state = self.lock();
        state.clock += 1;
        let clock = state.clock;
        let entry = state
            .entries
            .get_mut(&key)
            .filter(|entry| entry.size == size)?;
        entry.used = clock;
        Some(entry.image.clone())
    }

    fn insert(&self, key: u64, size: u32, image: Arc<RgbaImage>) {
        let mut state = self.lock();
        state.clock += 1;
        let used = state.clock;
        let bytes = image.pixels().len() as u64;
        let entry = CacheEntry { image, size, used };
        if let Some(old) = state.entries.insert(key, entry) {
            state.bytes -= old.image.pixels().len() as u64;
        }
        state.bytes += bytes;
        Self::evict(&mut state, self.limit(), Some(key));
    }

    /// Drops the least recently used previews, except `keep`, until the
    /// cache fits in `limit`.
    fn evict(state: &mut CacheState, limit: u64, keep: Option<u64>) {
        while state.bytes > limit {
            let Some(oldest) = state
                .entries
                .iter()
                .filter(|(other, _)| Some(**other) != keep)
                .min_by_key(|(_, entry)| entry.used)
                .map(|(other, _)| *other)
            else {
                break;
            };
            if let Some(entry) = state.entries.remove(&oldest) {
                state.bytes -= entry.image.pixels().len() as u64;
            }
        }
    }

    fn remove(&self, key: u64) {
        let mut state = self.lock();
        if let Some(entry) = state.entries.remove(&key) {
            state.bytes -= entry.image.pixels().len() as u64;
        }
    }

    fn lock(&self) -> MutexGuard<'_, CacheState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// How large the preview of a photo is, by the size of the photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewSize {
    /// Longest side of the preview, as a part of the longest side of the photo.
    pub percent: u8,
    /// Smallest longest side in pixels. A smaller photo is its own preview.
    pub min: u32,
    /// Largest longest side in pixels.
    pub max: u32,
}

impl PreviewSize {
    /// The longest side of the preview of a photo with the longest side `photo`.
    pub fn of(self, photo: u32) -> u32 {
        let part = u64::from(photo) * u64::from(self.percent) / 100;
        u32::try_from(part)
            .unwrap_or(u32::MAX)
            .clamp(self.min, self.max)
    }
}

/// The scan of one frame: its size, and its pixels in memory or on disk.
#[derive(Clone)]
pub struct Scan {
    width: u32,
    height: u32,
    source: Source,
}

#[derive(Clone)]
enum Source {
    /// Kept in memory, for images that do not come from a file.
    Decoded {
        image: Arc<RgbaImage>,
        preview: Arc<Mutex<Option<SizedPreview>>>,
    },
    /// Decoded again from the repository when needed.
    OnDisk(Arc<ScanFile>),
}

/// A preview and the longest side it was made for.
type SizedPreview = (u32, Arc<RgbaImage>);

struct ScanFile {
    locator: ImageLocator,
    repository: Arc<dyn ImageRepository>,
    cache: Arc<PreviewCache>,
    key: u64,
}

impl Drop for ScanFile {
    fn drop(&mut self) {
        self.cache.remove(self.key);
    }
}

impl Scan {
    pub fn decoded(image: impl Into<Arc<RgbaImage>>) -> Self {
        let image = image.into();
        Self {
            width: image.width(),
            height: image.height(),
            source: Source::Decoded {
                image,
                preview: Arc::new(Mutex::new(None)),
            },
        }
    }

    /// Keeps a preview of `image` in `cache` and drops the full pixels. They
    /// are loaded again from `repository` when needed.
    pub fn on_disk(
        image: &RgbaImage,
        locator: ImageLocator,
        repository: Arc<dyn ImageRepository>,
        cache: Arc<PreviewCache>,
        preview_size: PreviewSize,
    ) -> Self {
        let key = cache.key();
        let preview_size = preview_size.of(image.width().max(image.height()));
        cache.insert(
            key,
            preview_size,
            Arc::new(image.resized_to_fit(preview_size)),
        );
        Self {
            width: image.width(),
            height: image.height(),
            source: Source::OnDisk(Arc::new(ScanFile {
                locator,
                repository,
                cache,
                key,
            })),
        }
    }

    /// Width of the full image.
    pub const fn width(&self) -> u32 {
        self.width
    }

    pub fn longest_side(&self) -> u32 {
        self.width.max(self.height)
    }

    /// Height of the full image.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The full-resolution image. A scan on disk is decoded again on every call, so
    /// callers keep the result only while they need it.
    pub fn decode(&self) -> CoreResult<Arc<RgbaImage>> {
        match &self.source {
            Source::Decoded { image, .. } => Ok(image.clone()),
            Source::OnDisk(file) => Ok(Arc::new(file.load()?)),
        }
    }

    /// The image with its longest side fitted into `size`. Repeated calls
    /// with the same size return the same allocation while it stays cached.
    pub fn preview(&self, size: u32) -> CoreResult<Arc<RgbaImage>> {
        match &self.source {
            Source::Decoded { image, preview } => {
                let mut preview = preview
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match preview.as_ref() {
                    Some((made_for, cached)) if *made_for == size => Ok(cached.clone()),
                    _ => {
                        let fitted = fit_preview(image, size);
                        *preview = Some((size, fitted.clone()));
                        Ok(fitted)
                    }
                }
            }
            Source::OnDisk(file) => {
                if let Some(preview) = file.cache.get(file.key, size) {
                    return Ok(preview);
                }
                let preview = Arc::new(file.load()?.resized_to_fit(size));
                file.cache.insert(file.key, size, preview.clone());
                Ok(preview)
            }
        }
    }

    /// The preview when it is ready without a file decode: the cached
    /// preview of a scan on disk, or the preview of a scan in memory.
    pub fn cached_preview(&self, size: u32) -> Option<Arc<RgbaImage>> {
        match &self.source {
            Source::Decoded { .. } => self.preview(size).ok(),
            Source::OnDisk(file) => file.cache.get(file.key, size),
        }
    }
}

/// The image with its longest side fitted into `size`, without a copy when
/// it already fits.
pub fn fit_preview(image: &Arc<RgbaImage>, size: u32) -> Arc<RgbaImage> {
    if image.width().max(image.height()) <= size {
        image.clone()
    } else {
        Arc::new(image.resized_to_fit(size))
    }
}

impl ScanFile {
    fn load(&self) -> CoreResult<RgbaImage> {
        self.repository.load_pixels(&self.locator)
    }
}

impl fmt::Debug for Scan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match &self.source {
            Source::Decoded { .. } => "decoded",
            Source::OnDisk(_) => "on disk",
        };
        f.debug_struct("Scan")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("source", &kind)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{LoadedImage, SaveOptions};
    use crate::{CoreError, PhotoMetadata};
    use std::sync::atomic::AtomicUsize;

    const PREVIEW: u32 = 3072;

    impl PreviewCache {
        /// Bytes of preview pixels in the cache now.
        fn bytes(&self) -> u64 {
            self.lock().bytes
        }
    }

    #[derive(Default)]
    struct CountingRepo {
        loads: AtomicUsize,
    }

    impl ImageRepository for CountingRepo {
        fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
            self.loads.fetch_add(1, Ordering::Relaxed);
            let image = RgbaImage::from_fn(4000, 100, |_, _| [7, 7, 7, 255]);
            Ok(LoadedImage {
                locator: locator.clone(),
                name: locator.display_name(),
                thumbnail: image.thumbnail(32),
                image,
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            })
        }

        fn save(
            &self,
            _: &ImageLocator,
            _: &RgbaImage,
            _: Option<&PhotoMetadata>,
            _: &SaveOptions,
        ) -> CoreResult<()> {
            Err(CoreError::InvalidImage("read only".to_owned()))
        }
    }

    fn on_disk(repo: &Arc<CountingRepo>, cache: &Arc<PreviewCache>) -> Scan {
        let image = RgbaImage::from_fn(4000, 100, |_, _| [7, 7, 7, 255]);
        Scan::on_disk(
            &image,
            ImageLocator::new("frame.tif"),
            repo.clone(),
            cache.clone(),
            PreviewSize {
                percent: 100,
                min: PREVIEW,
                max: PREVIEW,
            },
        )
    }

    #[test]
    fn a_preview_is_a_part_of_its_photo_within_limits() {
        let size = PreviewSize {
            percent: 80,
            min: 2048,
            max: 8192,
        };
        assert_eq!(size.of(6000), 4800);
        assert_eq!(size.of(2400), 2048);
        assert_eq!(size.of(1000), 2048);
        assert_eq!(size.of(12_000), 8192);
    }

    #[test]
    fn a_scan_on_disk_keeps_only_its_preview() {
        let repo = Arc::new(CountingRepo::default());
        let cache = Arc::new(PreviewCache::new(u64::MAX));
        let scan = on_disk(&repo, &cache);

        assert_eq!((scan.width(), scan.height()), (4000, 100));
        let preview = scan.preview(PREVIEW).unwrap();
        assert_eq!(preview.width(), PREVIEW);
        assert!(Arc::ptr_eq(&preview, &scan.preview(PREVIEW).unwrap()));
        assert_eq!(cache.bytes(), preview.pixels().len() as u64);
        assert_eq!(repo.loads.load(Ordering::Relaxed), 0);

        assert_eq!(scan.decode().unwrap().width(), 4000);
        assert_eq!(repo.loads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn the_limit_evicts_the_least_recently_used_preview() {
        let repo = Arc::new(CountingRepo::default());
        let one = PREVIEW as u64 * 77 * 4;
        let cache = Arc::new(PreviewCache::new(one * 2));
        let first = on_disk(&repo, &cache);
        let second = on_disk(&repo, &cache);
        first.preview(PREVIEW).unwrap();
        let _third = on_disk(&repo, &cache);

        assert_eq!(cache.bytes(), one * 2);
        first.preview(PREVIEW).unwrap();
        assert_eq!(repo.loads.load(Ordering::Relaxed), 0);
        second.preview(PREVIEW).unwrap();
        assert_eq!(repo.loads.load(Ordering::Relaxed), 1);
        assert_eq!(cache.bytes(), one * 2);
    }

    #[test]
    fn a_lower_limit_drops_previews_at_once() {
        let repo = Arc::new(CountingRepo::default());
        let one = PREVIEW as u64 * 77 * 4;
        let cache = Arc::new(PreviewCache::new(one * 3));
        let _frames: Vec<_> = (0..3).map(|_| on_disk(&repo, &cache)).collect();
        assert_eq!(cache.bytes(), one * 3);

        cache.set_limit(one);
        assert_eq!(cache.bytes(), one);
    }

    #[test]
    fn a_new_preview_size_makes_a_new_preview() {
        let repo = Arc::new(CountingRepo::default());
        let cache = Arc::new(PreviewCache::new(u64::MAX));
        let scan = on_disk(&repo, &cache);

        assert_eq!(scan.preview(1000).unwrap().width(), 1000);
        assert_eq!(repo.loads.load(Ordering::Relaxed), 1);
        let decoded = Scan::decoded(RgbaImage::from_fn(4000, 100, |_, _| [0; 4]));
        assert_eq!(decoded.preview(1000).unwrap().width(), 1000);
        assert_eq!(decoded.preview(PREVIEW).unwrap().width(), PREVIEW);
    }

    #[test]
    fn dropping_the_last_handle_frees_the_preview() {
        let repo = Arc::new(CountingRepo::default());
        let cache = Arc::new(PreviewCache::new(u64::MAX));
        let scan = on_disk(&repo, &cache);
        let copy = scan.clone();
        drop(scan);
        assert!(cache.bytes() > 0);
        drop(copy);
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn a_small_decoded_scan_is_its_own_preview() {
        let image = Arc::new(RgbaImage::from_fn(40, 30, |_, _| [1, 2, 3, 255]));
        let scan = Scan::decoded(image.clone());
        assert!(Arc::ptr_eq(&image, &scan.preview(PREVIEW).unwrap()));
        assert!(Arc::ptr_eq(&image, &scan.decode().unwrap()));
    }

    #[test]
    fn a_cached_preview_never_decodes_the_file() {
        let repo = Arc::new(CountingRepo::default());
        let cache = Arc::new(PreviewCache::new(u64::MAX));
        let scan = on_disk(&repo, &cache);

        let cached = scan.cached_preview(PREVIEW).unwrap();
        assert!(Arc::ptr_eq(&cached, &scan.preview(PREVIEW).unwrap()));
        assert!(scan.cached_preview(1000).is_none());
        assert_eq!(repo.loads.load(Ordering::Relaxed), 0);

        scan.preview(1000).unwrap();
        assert_eq!(scan.cached_preview(1000).unwrap().width(), 1000);
        assert_eq!(repo.loads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn an_evicted_preview_is_not_cached() {
        let repo = Arc::new(CountingRepo::default());
        let one = PREVIEW as u64 * 77 * 4;
        let cache = Arc::new(PreviewCache::new(one));
        let first = on_disk(&repo, &cache);
        let _second = on_disk(&repo, &cache);

        assert!(first.cached_preview(PREVIEW).is_none());
        assert_eq!(repo.loads.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_decoded_scan_always_has_a_cached_preview() {
        let scan = Scan::decoded(RgbaImage::from_fn(4000, 100, |_, _| [0; 4]));
        assert_eq!(scan.cached_preview(1000).unwrap().width(), 1000);
    }
}
