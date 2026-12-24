//! Decode/encode images from the filesystem using the pure-Rust `image` crate.

use std::io::{Cursor, Write};
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::metadata::Orientation;
use image::{
    ColorType, DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat,
    ImageReader, RgbaImage as ImageRgbaImage,
};
use stitch_domain::{
    CoreError, CoreResult, ImageLocator, ImageRepository, LoadEstimate, LoadedImage, PhotoMetadata,
    RgbaImage, SaveOptions, JPEG_QUALITIES,
};

use crate::jpeg::jpeg_quality;
use crate::metadata::{exif_block, extract_metadata};

/// Filesystem-backed [`ImageRepository`].
#[derive(Clone, Debug)]
pub struct FileImageRepository {
    /// Optional maximum side length applied at load time. Larger images are
    /// downscaled with bilinear filtering. `None` keeps original resolution.
    pub max_dimension: Option<u32>,
    /// Size of the generated list thumbnail (longest side).
    pub thumbnail_size: u32,
}

impl Default for FileImageRepository {
    fn default() -> Self {
        Self {
            max_dimension: Some(12_000),
            thumbnail_size: 320,
        }
    }
}

impl FileImageRepository {
    pub fn new() -> Self {
        Self::default()
    }

    fn path(locator: &ImageLocator) -> &Path {
        locator.as_path()
    }
}

impl ImageRepository for FileImageRepository {
    fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
        let path = Self::path(locator);
        if !path.exists() {
            return Err(CoreError::NotFound(locator.to_string()));
        }
        if !path.is_file() {
            return Err(CoreError::Io {
                path: locator.to_string(),
                message: "not a regular file".to_owned(),
            });
        }

        let bytes = std::fs::read(path).map_err(|error| CoreError::Io {
            path: locator.to_string(),
            message: error.to_string(),
        })?;
        let metadata = extract_metadata(&bytes);
        let jpeg_quality = jpeg_quality(&bytes);
        let decode_error = |error: image::ImageError| CoreError::Decode {
            name: locator.display_name(),
            message: error.to_string(),
        };
        let mut decoder = ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|error| CoreError::Io {
                path: locator.to_string(),
                message: error.to_string(),
            })?
            .into_decoder()
            .map_err(decode_error)?;
        // Cameras store portrait shots sideways and record the turn in EXIF.
        // Applying it here means every later step sees the upright photo, and
        // exports, which carry no orientation tag, stay upright too.
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let rgba = decode_rgba(decoder).map_err(decode_error)?;
        drop(bytes);
        let mut oriented = DynamicImage::ImageRgba8(rgba);
        oriented.apply_orientation(orientation);
        let mut rgba = oriented.into_rgba8();
        if let Some(max_dimension) = self.max_dimension {
            let (width, height) = rgba.dimensions();
            if width.max(height) > max_dimension {
                let scale = max_dimension as f64 / width.max(height) as f64;
                let new_width = ((width as f64 * scale).round() as u32).max(1);
                let new_height = ((height as f64 * scale).round() as u32).max(1);
                rgba = image::imageops::resize(
                    &rgba,
                    new_width,
                    new_height,
                    image::imageops::FilterType::Lanczos3,
                );
            }
        }

        let image = to_domain(rgba);
        let thumbnail = image.thumbnail(self.thumbnail_size.max(32));

        Ok(LoadedImage {
            locator: locator.clone(),
            name: locator.display_name(),
            image,
            thumbnail,
            metadata,
            jpeg_quality,
        })
    }

    /// Reads only the header. The peak covers the file bytes, the RGBA image,
    /// and either the decoder's native buffer for formats that are converted
    /// or the second buffer of a quarter turn.
    fn estimate_load(&self, locator: &ImageLocator) -> Option<LoadEstimate> {
        let path = Self::path(locator);
        let file_bytes = std::fs::metadata(path).ok()?.len();
        let mut decoder = ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?
            .into_decoder()
            .ok()?;
        let (width, height) = decoder.dimensions();
        let retained = u64::from(width) * u64::from(height) * 4;
        let native = if matches!(
            decoder.color_type(),
            ColorType::L8 | ColorType::Rgb8 | ColorType::Rgba8
        ) {
            0
        } else {
            decoder.total_bytes()
        };
        // A quarter turn writes the upright pixels into a second buffer.
        let turned = match decoder.orientation().unwrap_or(Orientation::NoTransforms) {
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH => retained,
            _ => 0,
        };
        Some(LoadEstimate {
            retained,
            peak: file_bytes + native.max(turned) + retained,
        })
    }

    fn save(&self, locator: &ImageLocator, image: &RgbaImage) -> CoreResult<()> {
        self.save_with_options(locator, image, &SaveOptions::default())
    }

    fn save_with_options(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        let bytes = self.encode(locator, image, options, None)?;
        self.write(locator, &bytes)
    }

    fn save_with_metadata(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
    ) -> CoreResult<()> {
        self.save_with_metadata_and_options(locator, image, metadata, &SaveOptions::default())
    }

    fn save_with_metadata_and_options(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        metadata: Option<&PhotoMetadata>,
        options: &SaveOptions,
    ) -> CoreResult<()> {
        let exif = metadata
            .filter(|metadata| !metadata.is_empty())
            .and_then(exif_block);
        let bytes = self.encode(locator, image, options, exif)?;
        self.write(locator, &bytes)
    }

    fn is_folder(&self, locator: &ImageLocator) -> bool {
        Self::path(locator).is_dir()
    }

    fn files_in(&self, folder: &ImageLocator) -> Vec<ImageLocator> {
        std::fs::read_dir(Self::path(folder))
            .map(|reader| {
                reader
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file())
                    .map(|path| ImageLocator::from(path.as_path()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn exists(&self, locator: &ImageLocator) -> bool {
        Self::path(locator).exists()
    }

    fn create_folder(&self, folder: &ImageLocator) -> CoreResult<()> {
        std::fs::create_dir_all(Self::path(folder)).map_err(|error| CoreError::Io {
            path: folder.to_string(),
            message: error.to_string(),
        })
    }
}

impl FileImageRepository {
    fn encode(
        &self,
        locator: &ImageLocator,
        image: &RgbaImage,
        options: &SaveOptions,
        exif: Option<Vec<u8>>,
    ) -> CoreResult<Vec<u8>> {
        let format = ImageFormat::from_path(Self::path(locator))
            .map_err(|_| CoreError::UnsupportedFormat(locator.to_string()))?;
        if !matches!(
            format,
            ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::WebP
                | ImageFormat::Bmp
                | ImageFormat::Tiff
        ) {
            return Err(CoreError::UnsupportedFormat(locator.to_string()));
        }
        // Encode from the borrowed canvas: a full-resolution panorama is
        // hundreds of megabytes, and a copy would double the export peak.
        let encode_error = |error: image::ImageError| CoreError::Encode {
            name: locator.display_name(),
            message: error.to_string(),
        };
        let mut bytes = Vec::new();
        let (width, height) = (image.width(), image.height());
        let rgba = (image.pixels(), ExtendedColorType::Rgba8);
        let result = match format {
            ImageFormat::Jpeg => {
                let rgb: Vec<u8> = image
                    .pixels()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
                    .collect();
                let quality = options
                    .jpeg_quality
                    .clamp(*JPEG_QUALITIES.start(), *JPEG_QUALITIES.end());
                let encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
                encode_with_exif(
                    encoder,
                    (&rgb, ExtendedColorType::Rgb8),
                    width,
                    height,
                    exif,
                )
            }
            ImageFormat::Png => {
                encode_with_exif(PngEncoder::new(&mut bytes), rgba, width, height, exif)
            }
            ImageFormat::WebP => {
                let encoder = WebPEncoder::new_lossless(&mut bytes);
                encode_with_exif(encoder, rgba, width, height, exif)
            }
            // BMP has no metadata block, and TIFF keeps its tags in the image IFD.
            _ => image::write_buffer_with_format(
                &mut Cursor::new(&mut bytes),
                rgba.0,
                width,
                height,
                rgba.1,
                format,
            ),
        };
        result.map_err(encode_error)?;
        Ok(bytes)
    }

    fn write(&self, locator: &ImageLocator, bytes: &[u8]) -> CoreResult<()> {
        let path = Self::path(locator);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent).map_err(|error| CoreError::Io {
                    path: parent.to_string_lossy().into_owned(),
                    message: error.to_string(),
                })?;
            }
        }
        write_atomically(path, bytes).map_err(|error| CoreError::Io {
            path: path.to_string_lossy().into_owned(),
            message: error.to_string(),
        })
    }
}

/// Writes next to the destination and renames into place so an interrupted
/// export never leaves a partial image behind. The temporary file is removed
/// when any step fails.
fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map(drop).map_err(|error| error.error)
}

fn encode_with_exif(
    mut encoder: impl ImageEncoder,
    (pixels, color): (&[u8], ExtendedColorType),
    width: u32,
    height: u32,
    exif: Option<Vec<u8>>,
) -> image::ImageResult<()> {
    if let Some(exif) = exif {
        // PNG, JPEG and WebP accept EXIF, which are the only formats sent here.
        let _ = encoder.set_exif_metadata(exif);
    }
    encoder.write_image(pixels, width, height, color)
}

fn decode_rgba(decoder: impl ImageDecoder) -> image::ImageResult<ImageRgbaImage> {
    let (width, height) = decoder.dimensions();
    let color = decoder.color_type();
    if !matches!(color, ColorType::L8 | ColorType::Rgb8 | ColorType::Rgba8) {
        return Ok(DynamicImage::from_decoder(decoder)?.into_rgba8());
    }
    let native = decoder.total_bytes() as usize;
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    decoder.read_image(&mut pixels[..native])?;
    widen_to_rgba(&mut pixels, color.channel_count() as usize);
    Ok(ImageRgbaImage::from_raw(width, height, pixels)
        .expect("the buffer is sized from the decoder dimensions"))
}

/// Expands packed gray or RGB pixels at the start of `pixels` to RGBA. The
/// walk runs from the last pixel, so no source byte is overwritten before it
/// is read.
fn widen_to_rgba(pixels: &mut [u8], channels: usize) {
    if channels == 4 {
        return;
    }
    for index in (0..pixels.len() / 4).rev() {
        let source = index * channels;
        let rgb = if channels == 1 {
            [pixels[source]; 3]
        } else {
            [pixels[source], pixels[source + 1], pixels[source + 2]]
        };
        pixels[index * 4..index * 4 + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
}

fn to_domain(image: ImageRgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    RgbaImage::new(width, height, image.into_raw())
        .expect("image crate buffers always match their dimensions")
}

#[cfg(test)]
mod tests {
    use super::*;
    use stitch_domain::ImageRepository;

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.png");
        let locator = ImageLocator::new(&path);
        let image = RgbaImage::from_fn(24, 16, |x, y| [x as u8 * 8, y as u8 * 12, 40, 255]);
        let repository = FileImageRepository::default();
        repository.save(&locator, &image).unwrap();
        let loaded = repository.load(&locator).unwrap();
        assert_eq!(loaded.image.width(), 24);
        assert_eq!(loaded.image.height(), 16);
        assert_eq!(loaded.image.pixel(3, 2), image.pixel(3, 2));
        assert!(loaded.thumbnail.width() <= 320);
    }

    #[test]
    fn load_reports_source_jpeg_quality() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.jpg");
        let rgb = image::RgbImage::from_fn(32, 24, |x, y| {
            image::Rgb([(x * 5) as u8, (y * 7) as u8, 90])
        });
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, 87)
            .encode(rgb.as_raw(), 32, 24, ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(&path, bytes).unwrap();

        let loaded = FileImageRepository::default()
            .load(&ImageLocator::new(&path))
            .unwrap();
        assert_eq!(loaded.jpeg_quality, Some(87));
    }

    #[test]
    fn save_with_options_uses_the_requested_jpeg_quality() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.jpg");
        let locator = ImageLocator::new(&path);
        let image = RgbaImage::filled(32, 24, [10, 20, 30, 255]);
        FileImageRepository::default()
            .save_with_options(&locator, &image, &SaveOptions { jpeg_quality: 96 })
            .unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(jpeg_quality(&bytes), Some(96));
    }

    /// A JPEG whose EXIF holds only an orientation tag.
    fn jpeg_with_orientation(rgb: &image::RgbImage, orientation: u16) -> Vec<u8> {
        let tag = exif::Field {
            tag: exif::Tag::Orientation,
            ifd_num: exif::In::PRIMARY,
            value: exif::Value::Short(vec![orientation]),
        };
        let mut writer = exif::experimental::Writer::new();
        writer.push_field(&tag);
        let mut block = Cursor::new(Vec::new());
        writer.write(&mut block, true).unwrap();
        let mut jpeg = Vec::new();
        let (width, height) = rgb.dimensions();
        let encoder = JpegEncoder::new_with_quality(&mut jpeg, 95);
        encode_with_exif(
            encoder,
            (rgb.as_raw(), ExtendedColorType::Rgb8),
            width,
            height,
            Some(block.into_inner()),
        )
        .unwrap();
        jpeg
    }

    #[test]
    fn load_applies_the_exif_orientation() {
        // Left half dark, right half bright, stored sideways with
        // orientation 6: the viewer must turn it 90 degrees clockwise, which
        // moves the left half to the top.
        let rgb = image::RgbImage::from_fn(32, 16, |x, _| {
            if x < 16 {
                image::Rgb([10, 10, 10])
            } else {
                image::Rgb([240, 240, 240])
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portrait.jpg");
        std::fs::write(&path, jpeg_with_orientation(&rgb, 6)).unwrap();

        let loaded = FileImageRepository::default()
            .load(&ImageLocator::new(&path))
            .unwrap();
        assert_eq!((loaded.image.width(), loaded.image.height()), (16, 32));
        assert!(
            loaded.image.pixel(8, 4)[0] < 60,
            "top must be the dark half"
        );
        assert!(loaded.image.pixel(8, 28)[0] > 200, "bottom must be bright");
        assert!(
            loaded.thumbnail.width() < loaded.thumbnail.height(),
            "the thumbnail must be upright too"
        );
    }

    #[test]
    fn load_estimate_covers_the_decoded_image() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("estimate.png");
        let locator = ImageLocator::new(&path);
        let repository = FileImageRepository::default();
        repository
            .save(&locator, &RgbaImage::filled(40, 30, [1, 2, 3, 255]))
            .unwrap();
        let estimate = repository.estimate_load(&locator).unwrap();
        let file_bytes = std::fs::metadata(&path).unwrap().len();
        assert_eq!(estimate.retained, 40 * 30 * 4);
        assert_eq!(estimate.peak, file_bytes + estimate.retained);
        let missing = ImageLocator::new(dir.path().join("none.png"));
        assert_eq!(repository.estimate_load(&missing), None);
    }

    #[test]
    fn large_scans_shrink_to_the_size_limit_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let locator = ImageLocator::new(dir.path().join("scan.png"));
        let repository = FileImageRepository {
            max_dimension: Some(20),
            ..FileImageRepository::default()
        };
        repository
            .save(&locator, &RgbaImage::filled(40, 30, [1, 2, 3, 255]))
            .unwrap();
        let loaded = repository.load(&locator).unwrap();
        assert_eq!((loaded.image.width(), loaded.image.height()), (20, 15));
    }

    #[test]
    fn sixteen_bit_scans_load_as_eight_bit_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan.png");
        image::ImageBuffer::from_pixel(6, 4, image::Rgb([u16::MAX, 0, 257 * 100]))
            .save(&path)
            .unwrap();
        let loaded = FileImageRepository::default()
            .load(&ImageLocator::new(&path))
            .unwrap();
        assert_eq!(loaded.image.pixel(5, 3), [255, 0, 100, 255]);
    }

    #[test]
    fn a_quarter_turn_adds_a_second_image_buffer_to_the_peak() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portrait.jpg");
        let bytes = jpeg_with_orientation(&image::RgbImage::new(32, 16), 6);
        std::fs::write(&path, &bytes).unwrap();
        let estimate = FileImageRepository::default()
            .estimate_load(&ImageLocator::new(&path))
            .unwrap();
        let retained = 32 * 16 * 4;
        assert_eq!(estimate.retained, retained);
        assert_eq!(estimate.peak, bytes.len() as u64 + 2 * retained);
    }

    #[test]
    fn saving_creates_missing_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roll").join("export").join("frame.png");
        let locator = ImageLocator::new(&path);
        FileImageRepository::default()
            .save(&locator, &RgbaImage::filled(4, 4, [0, 0, 0, 255]))
            .unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn gray_and_rgb_pixels_widen_in_place() {
        let mut rgb = vec![1, 2, 3, 4, 5, 6, 0, 0];
        widen_to_rgba(&mut rgb, 3);
        assert_eq!(rgb, [1, 2, 3, 255, 4, 5, 6, 255]);

        let mut gray = vec![7, 9, 0, 0, 0, 0, 0, 0];
        widen_to_rgba(&mut gray, 1);
        assert_eq!(gray, [7, 7, 7, 255, 9, 9, 9, 255]);
    }

    #[test]
    fn missing_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let locator = ImageLocator::new(dir.path().join("missing.png"));
        let error = FileImageRepository::default().load(&locator).unwrap_err();
        assert!(matches!(error, CoreError::NotFound(_)));
    }

    #[test]
    fn exports_carry_metadata_in_every_format_with_exif() {
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            film: "Kodak Portra 400".to_owned(),
            iso: "400".to_owned(),
            ..PhotoMetadata::default()
        };
        let repository = FileImageRepository::default();
        let dir = tempfile::tempdir().unwrap();
        for extension in ["png", "jpg", "webp"] {
            let locator = ImageLocator::new(dir.path().join(format!("frame.{extension}")));
            repository
                .save_with_metadata(
                    &locator,
                    &RgbaImage::filled(24, 16, [1, 2, 3, 255]),
                    Some(&metadata),
                )
                .unwrap();
            let loaded = repository.load(&locator).unwrap();
            assert_eq!(loaded.image.width(), 24, "{extension}");
            assert_eq!(loaded.metadata, metadata, "{extension}");
        }
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn save_leaves_no_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.png");
        let locator = ImageLocator::new(&path);
        let image = RgbaImage::filled(8, 8, [10, 20, 30, 255]);
        FileImageRepository::default()
            .save(&locator, &image)
            .unwrap();
        assert_eq!(file_names(dir.path()), ["image.png"]);
    }

    #[test]
    fn failed_write_removes_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.png");
        std::fs::create_dir(&path).unwrap();
        let locator = ImageLocator::new(&path);
        let image = RgbaImage::filled(8, 8, [10, 20, 30, 255]);
        let error = FileImageRepository::default()
            .save(&locator, &image)
            .unwrap_err();
        assert!(matches!(error, CoreError::Io { .. }));
        assert_eq!(file_names(dir.path()), ["image.png"]);
    }

    #[test]
    fn unsupported_extension_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let locator = ImageLocator::new(dir.path().join("out.xyz"));
        let image = RgbaImage::filled(4, 4, [0, 0, 0, 255]);
        assert!(FileImageRepository::default()
            .save(&locator, &image)
            .is_err());
    }

    #[test]
    fn folders_list_their_files_and_can_be_created() {
        let dir = tempfile::tempdir().unwrap();
        let repository = FileImageRepository::default();
        let root = ImageLocator::from(dir.path());
        assert!(repository.is_folder(&root));
        assert!(repository.files_in(&root).is_empty());

        let roll = ImageLocator::from(dir.path().join("Roll 12").join("Prints").as_path());
        assert!(!repository.exists(&roll));
        repository.create_folder(&roll).unwrap();
        assert!(repository.is_folder(&roll));
        repository.create_folder(&roll).unwrap();

        let scan = dir.path().join("scan.tif");
        std::fs::write(&scan, b"scan").unwrap();
        let scan = ImageLocator::from(scan.as_path());
        assert!(repository.exists(&scan));
        assert!(!repository.is_folder(&scan));
        assert_eq!(repository.files_in(&root), vec![scan.clone()]);
        assert!(repository.files_in(&scan).is_empty());

        let blocked = ImageLocator::from(dir.path().join("scan.tif").join("inside").as_path());
        assert!(matches!(
            repository.create_folder(&blocked),
            Err(CoreError::Io { path, .. }) if path == blocked.to_string()
        ));
    }

    /// Old drives and archives have such names. macOS refuses to write them.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_name_that_is_not_utf8_loads_and_saves() {
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(std::ffi::OsStr::from_bytes(b"Caf\xe9"));
        std::fs::create_dir(&folder).unwrap();
        let name = std::ffi::OsStr::from_bytes(b"scan-\xe9.png");
        image::RgbaImage::new(4, 3).save(folder.join(name)).unwrap();

        let repository = FileImageRepository::new();
        let files = repository.files_in(&ImageLocator::from(folder.as_path()));
        assert_eq!(files.len(), 1);
        let loaded = repository.load(&files[0]).unwrap();
        repository.save(&files[0], &loaded.image).unwrap();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    }
}
