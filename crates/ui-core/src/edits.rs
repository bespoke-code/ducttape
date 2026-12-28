//! Edits of frames and panoramas.

use stitch_domain::{EditSettings, ImageId, RollItem, Scan};

use crate::crop::RoughMatch;
use crate::document::references;
use crate::workbench::{plural, Workbench};

impl Workbench {
    pub fn set_monochrome(&mut self, frames: &[ImageId], monochrome: bool) {
        for id in frames {
            let mut settings = self.photo_edits(*id);
            settings.monochrome = monochrome;
            self.update_photo_edits(*id, settings);
        }
    }

    /// The edits of a photo, on the canvas or not.
    pub fn photo_edits(&self, photo: impl Into<RollItem>) -> EditSettings {
        self.document.photo(photo.into()).edits
    }

    pub fn current_edits(&self) -> EditSettings {
        self.shown_photo()
            .map(|photo| self.photo_edits(photo))
            .unwrap_or_default()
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

    /// Changes the edits of a photo, on the canvas or not. A turn in crop
    /// mode without a selection selects the whole photo, so the crop has no
    /// empty corners.
    pub fn update_photo_edits(&mut self, photo: impl Into<RollItem>, settings: EditSettings) {
        let photo = photo.into();
        let settings = settings.sanitized();
        let before = self.photo_edits(photo).orientation();
        let session = self.crop_session.as_mut();
        if let Some(session) = session.filter(|session| session.photo == photo) {
            session.photo_turned(before, settings.orientation());
        }
        self.store_edits(photo, settings);
    }

    pub(crate) fn store_edits(&mut self, photo: RollItem, settings: EditSettings) {
        let now = self.document.photo(photo);
        if !self.document.roll.has(photo) || now.edits == settings {
            return;
        }
        let edits = &mut self.document.photos.entry(photo).or_insert(now).edits;
        let rotation = settings.rotation;
        let before = std::mem::replace(edits, settings).rotation;
        if let RollItem::Single(id) = photo {
            if before != rotation {
                self.turn_placements(id, before, rotation);
            }
        }
        self.bump_revision();
    }

    /// Drops the rough placements that the rotation of frame `id` made stale.
    /// Crop mode keeps those of the opening rotation and puts them back when
    /// the frame returns to it.
    fn turn_placements(&mut self, id: ImageId, before: f32, after: f32) {
        let references = references(&self.document.roll);
        let stale: Vec<RoughMatch> = self
            .document
            .manual
            .extract_if(|frame, _| *frame == id || references.get(frame) == Some(&id))
            .filter_map(|(frame, placement)| Some((frame, *references.get(&frame)?, placement)))
            .collect();
        if let Some(session) = &mut self.crop_session {
            for (frame, reference, placement) in session.swap_placements(id, before, after, stale) {
                if references.get(&frame) == Some(&reference) {
                    self.document.manual.insert(frame, placement);
                }
            }
        }
    }

    /// Full pixel size of a photo before the rotation.
    pub(crate) fn photo_size(&self, photo: RollItem) -> Option<(u32, u32)> {
        self.document.photo_size(photo)
    }

    pub(crate) fn scan_of(&self, photo: RollItem) -> Option<&Scan> {
        self.document.picture(photo).map(|(scan, _)| scan)
    }

    pub fn update_current_edits(&mut self, settings: EditSettings) {
        if let Some(photo) = self.shown_photo() {
            self.update_photo_edits(photo, settings);
        }
    }

    /// Copies the given adjustments to every frame for batch work.
    ///
    /// Each target keeps its own crop and rotation, because both belong to
    /// what the photo shows. Stitched panoramas receive the same tone and
    /// color settings.
    pub fn apply_edits_to_all(&mut self, settings: EditSettings) {
        let settings = settings.sanitized();
        if self
            .document
            .change_all(|photo| photo.edits = settings.clone().with_geometry_of(&photo.edits))
        {
            self.bump_revision();
            let stitches = self.document.stitches.values();
            let panoramas = match stitches.filter(|stitch| stitch.result.is_some()).count() {
                0 => String::new(),
                1 => " and 1 panorama".to_owned(),
                count => format!(" and {count} panoramas"),
            };
            self.notify(format!(
                "Applied adjustments to {} photo{}{}.",
                self.document.roll.len(),
                plural(self.document.roll.len()),
                panoramas
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_domain::{
        EditSettings, Orientation, PhotoMetadata, RgbaImage, RollItem, StitchResult,
    };

    use crate::fixtures::*;
    use crate::*;

    #[test]
    fn copy_to_all_keeps_the_flips_of_each_photo() {
        let (mut workbench, id) = workbench_with_frame("flipped.png", patterned_image(30, 20));
        workbench.update_photo_edits(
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
        let edits = workbench.photo_edits(id);
        assert!(edits.invert && edits.flip_horizontal && !edits.flip_vertical);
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
            assert_eq!(workbench.photo_edits(image.id), edits);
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
                image: Arc::new(RgbaImage::from_fn(8, 8, |_, _| [10, 20, 30, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
        let edits = EditSettings {
            invert: true,
            crop: Some(crop_of([1, 1, 4, 4], (8, 8), Orientation::default())),
            ..EditSettings::default()
        };
        workbench.apply_edits_to_all(edits);
        workbench.show_stitched().unwrap();
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert!(panorama.crop.is_none());
        for image in workbench.roll().images() {
            assert!(workbench.photo_edits(image.id).invert);
            assert!(workbench.photo_edits(image.id).crop.is_none());
        }
    }

    #[test]
    fn batch_edits_keep_each_existing_crop() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
        let own_crop = crop_of([3, 2, 10, 8], (40, 30), Orientation::default());
        workbench.update_photo_edits(
            second,
            EditSettings {
                crop: Some(own_crop),
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            crop: Some(crop_of([0, 0, 5, 5], (40, 30), Orientation::default())),
            ..EditSettings::default()
        });
        assert!(workbench.photo_edits(first).invert);
        assert_eq!(workbench.photo_edits(first).crop, None);
        assert!(workbench.photo_edits(second).invert);
        assert_eq!(workbench.photo_edits(second).crop, Some(own_crop));
    }

    #[test]
    fn batch_edits_preserve_each_image_rotation() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
        workbench.update_photo_edits(
            first,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        workbench.update_photo_edits(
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
        assert!(workbench.photo_edits(first).invert);
        assert!(workbench.photo_edits(second).invert);
        assert_eq!(workbench.photo_edits(first).rotation, 90.0);
        assert_eq!(workbench.photo_edits(second).rotation, 180.0);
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
        workbench.update_current_edits(EditSettings::default());
        workbench.update_current_metadata(PhotoMetadata::default());
        assert_eq!(workbench.current_edits(), EditSettings::default());
        assert_eq!(workbench.current_metadata(), PhotoMetadata::default());
    }

    #[test]
    fn a_photo_off_the_canvas_takes_edits_and_the_canvas_stays() {
        let repo = repo_with(4);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        let panorama = workbench.group_frames(&ids[..2]).unwrap();
        workbench.begin_stitch_panorama(panorama).unwrap();
        workbench.finish_stitch(StitchResult {
            image: Arc::new(RgbaImage::from_fn(64, 30, |_, _| [10, 20, 30, 255])),
            ..small_panorama()
        });
        workbench.select_image(ids[3]).unwrap();
        let shown = workbench.current_edits();
        for photo in [RollItem::Panorama(panorama), RollItem::Single(ids[2])] {
            let (width, height) = workbench.photo_size(photo).unwrap();
            let half = [0, 0, width / 2, height];
            workbench.update_photo_edits(
                photo,
                EditSettings {
                    invert: true,
                    crop: Some(crop_of(half, (width, height), Orientation::default())),
                    ..EditSettings::default()
                },
            );
            assert!(workbench.photo_edits(photo).invert);
            assert_eq!(cropped_pixels(&workbench, photo), Some(half));
            workbench.update_photo_metadata(
                photo,
                PhotoMetadata {
                    film: "Kodak Portra 400".to_owned(),
                    ..PhotoMetadata::default()
                },
            );
            assert_eq!(workbench.photo_metadata(photo).film, "Kodak Portra 400");
        }
        assert_eq!(workbench.shown_photo(), Some(RollItem::Single(ids[3])));
        assert_eq!(workbench.current_edits(), shown);
        assert!(workbench.current_metadata().film.is_empty());
        assert!(!workbench.photo_edits(ids[0]).invert);
    }

    #[test]
    fn the_film_base_comes_from_the_edge_of_the_asked_photo() {
        let (mut workbench, id) = workbench_with_frame(
            "negative.png",
            RgbaImage::from_fn(100, 60, |x, y| {
                if x < 5 || y < 5 || x >= 95 || y >= 55 {
                    [190, 140, 100, 255]
                } else {
                    [20, 20, 20, 255]
                }
            }),
        );
        let photo = RollItem::Single(id);
        assert_eq!(workbench.suggest_film_base(photo), Some([190, 140, 100]));
        workbench.remove_image(id).unwrap();
        assert_eq!(workbench.suggest_film_base(photo), None);
    }
}
