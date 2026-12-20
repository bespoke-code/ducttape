//! Edits of frames and panoramas.

use stitch_domain::{EditSettings, ImageId};

use crate::view::{PreviewTarget, WorkbenchStatus};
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

    pub fn current_edits(&self) -> EditSettings {
        match self.preview_target {
            PreviewTarget::Stitched => self
                .active_work()
                .map(|work| work.edits.clone())
                .unwrap_or_default(),
            PreviewTarget::Image(id) => self.edits(id),
        }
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

    pub fn update_current_edits(&mut self, settings: EditSettings) {
        match self.preview_target {
            PreviewTarget::Stitched => {
                let mut settings = settings.sanitized();
                let Some(work) = self.active_work_mut() else {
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
            PreviewTarget::Image(id) => self.update_edits(id, settings),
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
            self.set_status(WorkbenchStatus::Ready(format!(
                "Applied adjustments to {} photo{}{}.",
                self.roll.len(),
                plural(self.roll.len()),
                panoramas
            )));
        }
    }

    pub fn reset_current_edits(&mut self) {
        self.update_current_edits(EditSettings::default());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_domain::{CropRect, EditSettings, PhotoMetadata, RgbaImage, StitchResult};

    use crate::fixtures::*;
    use crate::*;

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
}
