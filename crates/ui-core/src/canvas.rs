//! What the canvas shows of the workbench, and what a click on it picks.

use std::sync::Arc;

use stitch_domain::{sample_color, Histogram, RgbaImage, RollItem, Scan, TonePoint};

use crate::previews::Shown;
use crate::view::{CropPreview, PreviewInfo};
use crate::workbench::Workbench;

impl Workbench {
    /// Whether the viewport has a photo to show.
    pub fn has_preview(&self) -> bool {
        self.shown
            .is_some_and(|photo| self.document.picture(photo).is_some())
    }

    pub fn preview(&self) -> Option<PreviewInfo> {
        self.previews.preview(&self.showing(self.shown?))
    }

    /// The photo for the crop tool: rotated, and without its crop.
    pub fn crop_preview(&self) -> Option<CropPreview> {
        self.previews.crop_preview(&self.showing(self.shown?))
    }

    /// Tone counts of the preview.
    pub fn histogram(&self) -> Option<Histogram> {
        self.previews.histogram(&self.showing(self.shown?))
    }

    /// The photo on the canvas when its preview is not in memory: the photo,
    /// its scan and the preview size to decode. The canvas shows the
    /// thumbnail until [`Self::preview_ready`].
    pub fn pending_preview(&self) -> Option<(RollItem, Scan, u32)> {
        let photo = self.shown?;
        let (scan, size) = self.previews.pending(&self.document, photo)?;
        Some((photo, scan, size))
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
        self.previews.unreadable.insert((item, size));
    }

    /// The film base that Auto sets, from the bright edge of the photo.
    pub fn suggest_film_base(&self, photo: RollItem) -> Option<[u8; 3]> {
        let preview = self.previews.unedited(&self.showing(photo))?;
        Some(stitch_domain::suggest_film_base(&preview.image))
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

    fn source_point(&self, x: f32, y: f32) -> Option<(Arc<RgbaImage>, u32, u32)> {
        let shown = self.showing(self.shown?);
        self.previews.source_point(&shown, x, y)
    }

    pub(crate) fn showing(&self, photo: RollItem) -> Shown<'_> {
        Shown {
            document: &self.document,
            photo,
            show_edits: self.show_edits,
            revision: self.revision,
        }
    }
}
