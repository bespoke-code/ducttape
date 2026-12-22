//! Edits of frames and panoramas.

use stitch_domain::edit::Flip;
use stitch_domain::{CropSelection, EditSettings, ImageId, RollItem};

use crate::workbench::{plural, Workbench};

impl Workbench {
    pub fn set_monochrome(&mut self, frames: &[ImageId], monochrome: bool) {
        for id in frames {
            let mut settings = self.edits(*id);
            settings.monochrome = monochrome;
            self.update_edits(*id, settings);
        }
    }

    pub fn edits(&self, id: ImageId) -> EditSettings {
        self.edits.get(&id).cloned().unwrap_or_default()
    }

    /// The edits of a photo, on the canvas or not.
    pub fn photo_edits(&self, photo: RollItem) -> EditSettings {
        match photo {
            RollItem::Panorama(id) => self
                .work
                .get(&id)
                .map(|work| work.edits.clone())
                .unwrap_or_default(),
            RollItem::Single(id) => self.edits(id),
        }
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

    pub(crate) fn update_edits(&mut self, id: ImageId, settings: EditSettings) {
        if self.roll.get(id).is_none() {
            return;
        }
        let mut settings = settings.sanitized();
        let rotation_changed = self.edits(id).rotation != settings.rotation;
        if rotation_changed {
            // The crop is in rotated pixel coordinates and would select an
            // unrelated region after the rotation changes.
            settings.crop = None;
        }
        if self.edits.get(&id) == Some(&settings) {
            return;
        }
        self.edits.insert(id, settings);
        if rotation_changed {
            if self.reference_of(id) == Some(id) {
                let references = self.references();
                self.manual
                    .retain(|frame, _| references.get(frame) != Some(&id));
            } else {
                self.manual.remove(&id);
            }
        }
        self.bump_revision();
    }

    /// Changes the edits of a photo, on the canvas or not.
    pub fn update_photo_edits(&mut self, photo: RollItem, settings: EditSettings) {
        match photo {
            RollItem::Panorama(id) => {
                let mut settings = settings.sanitized();
                let Some(work) = self.work.get_mut(&id) else {
                    return;
                };
                if work.edits.rotation != settings.rotation {
                    settings.crop = None;
                }
                if work.edits != settings {
                    work.edits = settings;
                    self.bump_revision();
                }
            }
            RollItem::Single(id) => self.update_edits(id, settings),
        }
    }

    pub fn update_current_edits(&mut self, settings: EditSettings) {
        if let Some(photo) = self.shown_photo() {
            self.update_photo_edits(photo, settings);
        }
    }

    /// Copies the given adjustments to every frame for batch work.
    ///
    /// Each target keeps its own crop and rotation because both are defined
    /// in its own pixel coordinates. Stitched panoramas receive the same tone
    /// and color settings.
    pub fn apply_edits_to_all(&mut self, settings: EditSettings) {
        let settings = settings.sanitized();
        let mut changed = false;
        for image in self.roll.images() {
            let mut target = settings.clone();
            let current = self.edits.get(&image.id);
            target.rotation = current.map(|current| current.rotation).unwrap_or(0.0);
            target.crop = current.and_then(|current| current.crop);
            target.flip_horizontal = current.is_some_and(|current| current.flip_horizontal);
            target.flip_vertical = current.is_some_and(|current| current.flip_vertical);
            if current != Some(&target) {
                self.edits.insert(image.id, target);
                changed = true;
            }
        }
        let mut panoramas = 0;
        for work in self.work.values_mut() {
            if work.result.is_none() {
                continue;
            }
            panoramas += 1;
            let mut target = settings.clone();
            target.rotation = work.edits.rotation;
            target.crop = work.edits.crop;
            target.flip_horizontal = work.edits.flip_horizontal;
            target.flip_vertical = work.edits.flip_vertical;
            if work.edits != target {
                work.edits = target;
                changed = true;
            }
        }
        if changed {
            self.bump_revision();
            let panoramas = match panoramas {
                0 => String::new(),
                1 => " and 1 panorama".to_owned(),
                count => format!(" and {count} panoramas"),
            };
            self.notify(format!(
                "Applied adjustments to {} photo{}{}.",
                self.roll.len(),
                plural(self.roll.len()),
                panoramas
            ));
        }
    }

    pub fn reset_current_edits(&mut self) {
        self.update_current_edits(EditSettings::default());
    }

    /// The crop of the current photo as a selection, for crop mode.
    pub fn crop_selection(&self) -> Option<CropSelection> {
        let crop = self.current_edits().crop?;
        Some(CropSelection::of_crop(crop, self.oriented_size()?))
    }

    /// Crops a photo to `selection`. A selection smaller than the minimum
    /// crop keeps the crop as it is and returns false.
    pub fn crop_photo(&mut self, photo: RollItem, selection: CropSelection) -> bool {
        let Some(crop) = self
            .photo_oriented_size(photo)
            .and_then(|size| selection.to_crop(size))
        else {
            return false;
        };
        let mut edits = self.photo_edits(photo);
        edits.crop = Some(crop);
        self.update_photo_edits(photo, edits);
        true
    }

    /// Crops the current photo to `selection`, like [`Self::crop_photo`].
    pub fn apply_crop(&mut self, selection: CropSelection) {
        if let Some(photo) = self.shown_photo() {
            self.crop_photo(photo, selection);
        }
    }

    /// Turns the current photo to `view_rotation` degrees as the viewer
    /// sees it. The selection turns with the photo and stays inside it; no
    /// selection becomes the whole photo. Returns false when nothing turned.
    pub fn turn_crop(&mut self, selection: &mut Option<CropSelection>, view_rotation: f32) -> bool {
        let mut edits = self.current_edits();
        let before = edits.view_rotation();
        let Some(photo_size) = self.unedited_image().map(|unedited| unedited.photo_size) else {
            return false;
        };
        edits.set_view_rotation(view_rotation);
        let after = edits.view_rotation();
        if before.to_bits() == after.to_bits() {
            return false;
        }
        self.update_current_edits(edits);
        *selection = Some(
            selection
                .unwrap_or(CropSelection::FULL)
                .turned(photo_size, before, after),
        );
        true
    }

    /// Mirrors the current photo. The selection mirrors with it. Returns
    /// false when there is no photo.
    pub fn flip_crop(&mut self, selection: &mut Option<CropSelection>, flip: Flip) -> bool {
        let Some(size) = self.oriented_size() else {
            return false;
        };
        let mut edits = self.current_edits();
        edits.toggle_flip(flip, size);
        self.update_current_edits(edits);
        *selection = selection.map(|selection| selection.flipped(flip));
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_domain::{CropRect, EditSettings, PhotoMetadata, RgbaImage, RollItem, StitchResult};

    use crate::fixtures::*;
    use crate::*;
    use stitch_domain::edit::Flip;
    use stitch_domain::CropSelection;

    #[test]
    fn copy_to_all_keeps_the_flips_of_each_photo() {
        let (mut workbench, id) = workbench_with_frame("flipped.png", patterned_image(30, 20));
        workbench.update_edits(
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
        let edits = workbench.edits(id);
        assert!(edits.invert && edits.flip_horizontal && !edits.flip_vertical);
        assert_eq!(workbench.oriented_size(), Some((30, 20)));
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
            assert_eq!(workbench.edits(image.id), edits);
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
                image: Arc::new(RgbaImage::filled(8, 8, [10, 20, 30, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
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
        for image in workbench.roll().images() {
            assert!(workbench.edits(image.id).invert);
            assert!(workbench.edits(image.id).crop.is_none());
        }
    }

    #[test]
    fn batch_edits_keep_each_existing_crop() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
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
    fn batch_edits_preserve_each_image_rotation() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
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
    fn a_crop_selection_becomes_the_crop_in_rotated_pixels() {
        let (mut workbench, _) =
            workbench_with_frame("scan.png", RgbaImage::filled(200, 100, [9; 4]));
        assert_eq!(workbench.crop_selection(), None);
        let selection = CropSelection {
            left: 0.1,
            top: 0.2,
            right: 0.6,
            bottom: 0.9,
        };
        workbench.apply_crop(selection);
        let crop = CropRect {
            x: 20,
            y: 20,
            width: 100,
            height: 70,
        };
        assert_eq!(workbench.current_edits().crop, Some(crop));
        assert_eq!(
            workbench.crop_selection(),
            Some(CropSelection::of_crop(crop, (200, 100)))
        );
        // A selection under the minimum size keeps the crop.
        workbench.apply_crop(CropSelection {
            right: 0.11,
            ..selection
        });
        assert_eq!(workbench.current_edits().crop, Some(crop));
    }

    #[test]
    fn turning_in_crop_mode_turns_the_selection() {
        let (mut workbench, _) =
            workbench_with_frame("scan.png", RgbaImage::filled(200, 100, [9; 4]));
        let mut selection = None;
        assert!(!workbench.turn_crop(&mut selection, 0.0));
        assert_eq!(selection, None);
        assert!(workbench.turn_crop(&mut selection, 90.0));
        assert_eq!(workbench.current_edits().rotation, 90.0);
        assert_eq!(selection, Some(CropSelection::FULL));
        assert_eq!(workbench.oriented_size(), Some((100, 200)));

        let mut selection = Some(CropSelection {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 0.5,
        });
        assert!(workbench.turn_crop(&mut selection, 0.0));
        let turned = selection.unwrap();
        assert!(turned.left.abs() < 1e-6 && turned.top.abs() < 1e-6);
        assert!((turned.right - 0.5).abs() < 1e-6 && (turned.bottom - 1.0).abs() < 1e-6);
    }

    #[test]
    fn flipping_in_crop_mode_mirrors_the_selection_and_the_crop() {
        let (mut workbench, _) =
            workbench_with_frame("scan.png", RgbaImage::filled(200, 100, [9; 4]));
        let left = CropSelection {
            left: 0.0,
            top: 0.0,
            right: 0.25,
            bottom: 1.0,
        };
        workbench.apply_crop(left);
        let mut selection = Some(left);
        assert!(workbench.flip_crop(&mut selection, Flip::Horizontal));
        assert!(workbench.current_edits().flip_horizontal);
        assert_eq!(
            selection,
            Some(CropSelection {
                left: 0.75,
                right: 1.0,
                ..left
            })
        );
        assert_eq!(
            workbench.current_edits().crop,
            Some(CropRect {
                x: 150,
                y: 0,
                width: 50,
                height: 100,
            })
        );
        let mut none = None;
        assert!(workbench.flip_crop(&mut none, Flip::Vertical));
        assert_eq!(none, None);
        assert!(workbench.current_edits().flip_vertical);

        let mut empty = Workbench::new();
        assert!(!empty.flip_crop(&mut selection, Flip::Vertical));
        assert!(!empty.turn_crop(&mut selection, 90.0));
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
            image: Arc::new(RgbaImage::filled(64, 30, [10, 20, 30, 255])),
            ..small_panorama()
        });
        workbench.select_image(ids[3]).unwrap();
        let shown = workbench.current_edits();
        let half = CropSelection {
            left: 0.0,
            top: 0.0,
            right: 0.5,
            bottom: 1.0,
        };
        for photo in [RollItem::Panorama(panorama), RollItem::Single(ids[2])] {
            let (width, height) = workbench.photo_oriented_size(photo).unwrap();
            workbench.update_photo_edits(
                photo,
                EditSettings {
                    invert: true,
                    ..EditSettings::default()
                },
            );
            assert!(workbench.crop_photo(photo, half));
            let edits = workbench.photo_edits(photo);
            assert!(edits.invert);
            let crop = edits.crop.unwrap();
            assert_eq!((crop.width, crop.height), (width / 2, height));
            assert!(!workbench.crop_photo(photo, CropSelection { right: 0.0, ..half }));
            assert_eq!(workbench.photo_edits(photo).crop, Some(crop));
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
        assert!(!workbench.edits(ids[0]).invert);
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
