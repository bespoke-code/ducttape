//! The canvas image, its caches, the crop viewport and the histogram.

use std::borrow::Cow;
use std::sync::Arc;

use stitch_domain::{
    fit_preview, sample_color, CoreError, CoreResult, CropRect, EditSettings, Histogram, RgbaImage,
    RollItem, Scan, TonePoint,
};

use crate::view::{CropPreview, PreviewInfo, PreviewTarget};
use crate::workbench::Workbench;

#[derive(Clone, Debug)]
pub(crate) struct PreviewCache {
    pub(crate) revision: u64,
    pub(crate) image: Arc<RgbaImage>,
}

/// The rotated, flipped, cropped and fitted preview, reused while only tone
/// controls change.
#[derive(Clone, Debug)]
pub(crate) struct PreparedPreviewCache {
    pub(crate) source: Arc<RgbaImage>,
    /// The edits that made `image`. Only rotation and flips count.
    pub(crate) orientation: EditSettings,
    pub(crate) crop: Option<CropRect>,
    pub(crate) image: Arc<RgbaImage>,
}

/// The crop viewport image in its three steps, so a crop drag reuses all of
/// them and a tone change develops only the last one.
#[derive(Clone, Debug)]
pub(crate) struct CropPreviewCache {
    pub(crate) source: Arc<RgbaImage>,
    pub(crate) fitted: Arc<RgbaImage>,
    /// The edits that made `oriented`. Only rotation and flips count.
    pub(crate) orientation: EditSettings,
    pub(crate) oriented: Arc<RgbaImage>,
    /// The tone edits that made `image`, or `None` when it shows no tones.
    pub(crate) tones: Option<EditSettings>,
    pub(crate) image: Arc<RgbaImage>,
}

/// The unedited image the preview starts from.
pub(crate) struct UneditedImage {
    pub(crate) image: Arc<RgbaImage>,
    pub(crate) label: String,
    /// Size of the full-resolution image that `image` shows.
    pub(crate) photo_size: (u32, u32),
}

impl Workbench {
    /// The preview of a photo with rotation and flips but without the crop
    /// and tone adjustments.
    pub(crate) fn unedited_preview(&self, photo: RollItem) -> Option<PreviewInfo> {
        let UneditedImage {
            image,
            label,
            photo_size,
        } = self.unedited_photo(photo)?;
        let edits = self.photo_edits(photo);
        Some(PreviewInfo {
            image: shared_oriented(&edits, &image),
            label,
            revision: self.revision,
            size: RgbaImage::rotated_dimensions(photo_size.0, photo_size.1, edits.rotation),
        })
    }

    /// The film base that Auto sets, from the bright edge of the photo.
    pub fn suggest_film_base(&self, photo: RollItem) -> Option<[u8; 3]> {
        let preview = self.unedited_preview(photo)?;
        Some(stitch_domain::suggest_film_base(&preview.image))
    }

    /// Full pixel size of a photo after the rotation, the space its crop is
    /// in.
    pub fn photo_oriented_size(&self, photo: RollItem) -> Option<(u32, u32)> {
        let (width, height) = self.unedited_photo(photo)?.photo_size;
        Some(RgbaImage::rotated_dimensions(
            width,
            height,
            self.photo_edits(photo).rotation,
        ))
    }

    pub fn oriented_size(&self) -> Option<(u32, u32)> {
        self.photo_oriented_size(self.shown_photo()?)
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
            || fit_preview(&unedited, self.crop_preview_size),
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

    pub(crate) fn unedited_image(&self) -> Option<UneditedImage> {
        self.unedited_photo(self.shown_photo()?)
    }

    /// The unedited image of a photo: its cached preview, which is smaller
    /// than the scan, or its thumbnail until the preview is ready.
    fn unedited_photo(&self, photo: RollItem) -> Option<UneditedImage> {
        match photo {
            RollItem::Panorama(id) => {
                let label = self.roll.panorama_name(id)?;
                let panorama = self.panorama_result(id)?;
                let image = self
                    .cached_preview(&panorama.scan)
                    .unwrap_or_else(|| panorama.thumbnail.clone());
                Some(UneditedImage {
                    photo_size: (panorama.scan.width(), panorama.scan.height()),
                    image,
                    label,
                })
            }
            RollItem::Single(id) => {
                let frame = self.roll.get(id)?;
                let image = self
                    .cached_preview(&frame.scan)
                    .unwrap_or_else(|| frame.thumbnail.clone());
                Some(UneditedImage {
                    image,
                    label: frame.name.clone(),
                    photo_size: (frame.width(), frame.height()),
                })
            }
        }
    }

    fn cached_preview(&self, scan: &Scan) -> Option<Arc<RgbaImage>> {
        scan.cached_preview(self.preview_size.of(scan.longest_side()))
    }

    /// The full-resolution scan of a photo.
    pub(crate) fn scan_of(&self, photo: RollItem) -> Option<&Scan> {
        match photo {
            RollItem::Panorama(id) => self.panorama_result(id).map(|panorama| &panorama.scan),
            RollItem::Single(id) => self.roll.get(id).map(|frame| &frame.scan),
        }
    }

    /// The full-resolution scan of the preview target, for export.
    pub(crate) fn shown_scan(&self) -> CoreResult<&Scan> {
        match self.preview_target {
            PreviewTarget::Stitched => self
                .result()
                .map(|panorama| &panorama.scan)
                .ok_or(CoreError::NoStitchResult),
            PreviewTarget::Image(id) => self
                .roll
                .get(id)
                .map(|frame| &frame.scan)
                .ok_or(CoreError::UnknownImage(id.0)),
        }
    }

    /// The photo on the canvas.
    pub fn shown_photo(&self) -> Option<RollItem> {
        match self.preview_target {
            PreviewTarget::Stitched => self.active.map(RollItem::Panorama),
            PreviewTarget::Image(id) => Some(RollItem::Single(id)),
        }
    }

    /// The unedited image of the preview target and the current edits in
    /// its pixels, which can be fewer than the photo has.
    pub(crate) fn unedited_with_edits(&self) -> Option<(UneditedImage, EditSettings)> {
        let unedited = self.unedited_image()?;
        let scale = f64::from(unedited.image.width()) / f64::from(unedited.photo_size.0.max(1));
        Some((unedited, self.current_edits().scaled(scale)))
    }

    /// The photo on the canvas when its preview is not in memory: the photo,
    /// its scan and the preview size to decode. The canvas shows the
    /// thumbnail until [`Self::preview_ready`].
    pub fn pending_preview(&self) -> Option<(RollItem, Scan, u32)> {
        let item = self.shown_photo()?;
        let scan = self.shown_scan().ok()?;
        let size = self.preview_size.of(scan.longest_side());
        (scan.cached_preview(size).is_none() && !self.unreadable_previews.contains(&(item, size)))
            .then(|| (item, scan.clone(), size))
    }

    /// Shows the preview of `item` that a worker decoded in place of its
    /// thumbnail.
    pub fn preview_ready(&mut self, item: RollItem) {
        if self.shown_photo() == Some(item) {
            self.bump_revision();
        }
    }

    /// Keeps the thumbnail of `item` on the canvas because its file could
    /// not be decoded at `size`.
    pub fn preview_failed(&mut self, item: RollItem, size: u32) {
        self.unreadable_previews.insert((item, size));
    }

    /// Whether the viewport has a photo to show.
    pub fn has_preview(&self) -> bool {
        match self.preview_target {
            PreviewTarget::Stitched => self.result().is_some(),
            PreviewTarget::Image(_) => !self.roll.is_empty(),
        }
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
    pub(crate) fn source_point(&self, x: f32, y: f32) -> Option<(Arc<RgbaImage>, u32, u32)> {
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
    pub(crate) fn edited_size(&self, (width, height): (u32, u32)) -> (u32, u32) {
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
    pub(crate) fn prepared_preview(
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
        // A rotation makes the image larger.
        let longest = unedited.width().max(unedited.height());
        let limit = longest.max(self.preview_size.min);
        let fitted = match prepared {
            Cow::Borrowed(_) => unedited.clone(),
            Cow::Owned(prepared) => fit_preview(&Arc::new(prepared), limit),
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
}

/// The image after the rotation and flips of `edits`, shared when they
/// leave it as it is.
pub(crate) fn shared_oriented(edits: &EditSettings, image: &Arc<RgbaImage>) -> Arc<RgbaImage> {
    match edits.oriented(image) {
        Cow::Borrowed(_) => image.clone(),
        Cow::Owned(oriented) => Arc::new(oriented),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_application::RollService;
    use stitch_domain::{
        CropRect, EditSettings, ImageId, ImageLocator, PhotoMetadata, RgbaImage, StitchResult,
        TonePoint,
    };

    use crate::*;
    use std::hint::black_box;

    use crate::fixtures::*;
    use std::time::Instant;
    use stitch_domain::LoadedImage;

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
    fn crop_preview_uses_rotated_dimensions_without_crop() {
        let repo = Arc::new(MemoryRepo::default());
        let name = "crop.png".to_owned();
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: patterned_image(400, 200),
                thumbnail: RgbaImage::from_fn(20, 10, |_, _| [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench.import(&service, &["crop.png"]);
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
        let mut workbench = workbench_with(RgbaImage::from_fn(5000, 50, |_, _| [9, 9, 9, 255]));
        assert_eq!(workbench.preview().unwrap().image.width(), 4000);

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
        let width = 5120;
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
        assert_eq!((preview.image.width(), preview.image.height()), (800, 32));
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
                image: patterned_image(6000, 4000),
                thumbnail: RgbaImage::from_fn(20, 15, |_, _| [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench.import(&service, &["large.png"]);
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
                thumbnail: RgbaImage::from_fn(20, 15, |_, _| [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench.import(&service, &["crop-large.png"]);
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

    #[test]
    #[ignore = "performance test; run with `just perf`"]
    fn straightening_a_large_photo_stays_smooth() {
        let mut workbench = workbench_with(patterned_image(12_000, 8000));
        let id = workbench.selected().unwrap();
        let mut straighten = |rotation: f32| {
            workbench.update_edits(
                id,
                EditSettings {
                    rotation,
                    ..EditSettings::default()
                },
            );
            let start = Instant::now();
            black_box(workbench.crop_preview());
            start.elapsed()
        };
        straighten(1.0);
        let best = (0..6)
            .map(|step| straighten(1.1 + step as f32 * 0.1))
            .min()
            .unwrap_or_default();
        // The photo turns again on each step, which takes longer than a frame.
        let budget = FRAME_BUDGET * 2;
        assert!(
            best < budget,
            "a step of the straighten slider took {best:?}, above {budget:?}"
        );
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
                thumbnail: RgbaImage::from_fn(20, 1, |_, _| [0, 0, 0, 255]),
                metadata: PhotoMetadata::default(),
                jpeg_quality: None,
            },
        );
        let mut workbench = Workbench::new();
        let service = RollService::new(repo);
        workbench.import(&service, &["ramp.png"]);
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
                image: Arc::new(RgbaImage::from_fn(12, 6, |_, _| [10, 20, 30, 255])),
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
    fn a_frame_without_a_cached_preview_shows_its_thumbnail_until_it_is_ready() {
        let mut workbench = workbench_with(RgbaImage::from_fn(5000, 50, |_, _| [9, 9, 9, 255]));
        assert!(workbench.pending_preview().is_none());

        workbench.set_preview_size(1024);
        let thumbnail = shown_unedited(&workbench).unwrap();
        assert_eq!(thumbnail.image.width(), 8, "the fixture thumbnail");
        assert_eq!(thumbnail.size, (5000, 50));
        let crop = workbench.crop_preview().unwrap();
        assert_eq!((crop.source_width, crop.source_height), (5000, 50));

        let (id, scan, size) = workbench.pending_preview().unwrap();
        assert_eq!(size, 1024);
        scan.preview(size).unwrap();
        workbench.preview_ready(id);

        assert!(workbench.pending_preview().is_none());
        let preview = shown_unedited(&workbench).unwrap();
        assert_eq!(preview.image.width(), 1024);
        assert_ne!(preview.revision, thumbnail.revision);
        assert_eq!(workbench.preview().unwrap().image.width(), 1024);
        assert_eq!(workbench.crop_preview().unwrap().image.width(), 1024);
    }

    #[test]
    fn a_stale_preview_does_not_refresh_the_canvas() {
        let mut workbench = workbench_with(RgbaImage::from_fn(50, 50, |_, _| [9, 9, 9, 255]));
        let revision = workbench.preview().unwrap().revision;
        workbench.preview_ready(RollItem::Single(ImageId(99)));
        assert_eq!(workbench.preview().unwrap().revision, revision);
    }

    #[test]
    fn an_unreadable_preview_is_not_decoded_again() {
        let mut workbench = workbench_with(RgbaImage::from_fn(5000, 50, |_, _| [9, 9, 9, 255]));
        workbench.set_preview_size(1024);
        let (id, _, size) = workbench.pending_preview().unwrap();
        workbench.preview_failed(id, size);
        assert!(workbench.pending_preview().is_none());

        workbench.set_preview_size(2048);
        assert!(workbench.pending_preview().is_some());
    }
}
