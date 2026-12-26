//! Stitched panoramas in the cache directory.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use stitch_domain::{
    CoreError, CoreResult, ImageLocator, ImageRepository, LoadedImage, PanoramaStore,
    PhotoMetadata, RgbaImage, SaveOptions, SharedRepository,
};

/// Writes each panorama to a file of its own.
pub struct PanoramaFiles {
    folder: PathBuf,
}

impl PanoramaFiles {
    pub fn in_folder(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }
}

impl PanoramaStore for PanoramaFiles {
    fn store(&self, panorama: &RgbaImage) -> CoreResult<(ImageLocator, SharedRepository)> {
        let file = PanoramaFile::write(&self.folder, panorama)?;
        Ok((ImageLocator::from(file.path.as_path()), Arc::new(file)))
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

    fn save(
        &self,
        locator: &ImageLocator,
        _: &RgbaImage,
        _: Option<&PhotoMetadata>,
        _: &SaveOptions,
    ) -> CoreResult<()> {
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
    use stitch_application::RollService;
    use stitch_testkit::InMemoryImageRepository;

    use super::*;

    fn files_in(directory: &Path) -> usize {
        fs::read_dir(directory).map_or(0, Iterator::count)
    }

    #[test]
    fn a_stored_panorama_keeps_only_its_preview_until_the_last_copy_drops() {
        let folder = tempfile::tempdir().unwrap();
        let directory = folder.path().join("panoramas");
        let service = RollService::new(Arc::new(InMemoryImageRepository::new()))
            .with_panorama_store(Arc::new(PanoramaFiles::in_folder(&directory)));
        let panorama = Arc::new(RgbaImage::from_fn(5000, 40, |x, y| {
            [(x % 256) as u8, y as u8, 9, 255]
        }));

        let scan = service.store_panorama(&panorama).unwrap();
        assert_eq!(Arc::strong_count(&panorama), 1);
        assert_eq!(files_in(&directory), 1);
        assert_eq!(scan.preview(3072).unwrap().width(), 3072);
        assert_eq!(scan.decode().unwrap().pixels(), panorama.pixels());

        let copy = scan.clone();
        drop(scan);
        assert_eq!(files_in(&directory), 1);
        drop(copy);
        assert_eq!(files_in(&directory), 0);
    }
}
