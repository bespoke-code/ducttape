//! Descriptive metadata of frames and panoramas.

use stitch_domain::{PhotoMetadata, RollItem};

use crate::workbench::{plural, Workbench};

/// Camera and lens the user entered, carried over to new images because
/// they rarely change between frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Gear {
    pub(crate) camera: String,
    pub(crate) lens: String,
}

impl Gear {
    pub(crate) fn of(metadata: &PhotoMetadata) -> Self {
        Self {
            camera: metadata.camera.clone(),
            lens: metadata.lens.clone(),
        }
    }

    pub(crate) fn fill(&self, metadata: &mut PhotoMetadata) {
        if !self.camera.trim().is_empty() {
            metadata.camera.clone_from(&self.camera);
        }
        if !self.lens.trim().is_empty() {
            metadata.lens.clone_from(&self.lens);
        }
    }
}

impl Workbench {
    /// The metadata of a photo, on the canvas or not.
    pub fn photo_metadata(&self, photo: impl Into<RollItem>) -> PhotoMetadata {
        self.photo(photo.into()).metadata
    }

    /// Metadata for the current preview: the panorama or the selected frame.
    pub fn current_metadata(&self) -> PhotoMetadata {
        self.shown_photo()
            .map(|photo| self.photo_metadata(photo))
            .unwrap_or_default()
    }

    /// Changes the metadata of a photo, on the canvas or not.
    pub fn update_photo_metadata(&mut self, photo: impl Into<RollItem>, metadata: PhotoMetadata) {
        let photo = photo.into();
        if !self.roll.has(photo) {
            return;
        }
        let metadata = metadata.bounded();
        let now = self.photo(photo);
        let stored = &mut self.photos.entry(photo).or_insert(now).metadata;
        let previous = std::mem::replace(stored, metadata.clone());
        self.remember_gear(&previous, &metadata);
    }

    pub fn update_current_metadata(&mut self, metadata: PhotoMetadata) {
        if let Some(photo) = self.shown_photo() {
            self.update_photo_metadata(photo, metadata);
        }
    }

    pub fn reset_current_metadata(&mut self) {
        self.update_current_metadata(PhotoMetadata::default());
    }

    /// Copies metadata to every frame and every stitched panorama.
    pub fn apply_metadata_to_all(&mut self, metadata: PhotoMetadata) {
        let metadata = metadata.bounded();
        self.gear = Gear::of(&metadata);
        if self.change_all(|photo| photo.metadata = metadata.clone()) {
            self.notify(format!(
                "Applied metadata to {} photo{}.",
                self.roll.len(),
                plural(self.roll.len())
            ));
        }
    }

    /// Remembers the camera and lens only when the user changes them.
    pub(crate) fn remember_gear(&mut self, previous: &PhotoMetadata, current: &PhotoMetadata) {
        let gear = Gear::of(current);
        if Gear::of(previous) != gear {
            self.gear = gear;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_application::RollService;
    use stitch_domain::{EditSettings, ImageLocator, PhotoMetadata, RgbaImage, StitchResult};

    use crate::fixtures::*;
    use crate::*;

    #[test]
    fn a_new_image_set_keeps_only_the_camera_and_lens() {
        let repo = repo_with(4);
        let service = RollService::new(repo);
        let mut workbench = Workbench::new();
        let load = |workbench: &mut Workbench, names: &[&str]| workbench.import(&service, names);
        let old = load(&mut workbench, &["image-0.png", "image-1.png"]);
        stitch(&mut workbench, small_panorama());
        workbench.update_current_edits(EditSettings {
            invert: true,
            film_base: Some([190, 140, 100]),
            crop: Some(stitch_domain::CropRect {
                x: 1,
                y: 1,
                width: 4,
                height: 4,
            }),
            ..EditSettings::default()
        });
        workbench.update_current_metadata(PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            lens: "Nikkor 50mm f/1.8".to_owned(),
            film: "Kodak Portra 400".to_owned(),
            ..PhotoMetadata::default()
        });

        let new = load(&mut workbench, &["image-2.png", "image-3.png"]);
        for id in old {
            workbench.remove_image(id).unwrap();
        }
        assert_eq!(workbench.photo_edits(new[0]), EditSettings::default());
        assert_eq!(workbench.photo_metadata(new[0]).camera, "Nikon FM2");

        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_edits(), EditSettings::default());
        let metadata = workbench.current_metadata();
        assert_eq!(metadata.camera, "Nikon FM2");
        assert_eq!(metadata.lens, "Nikkor 50mm f/1.8");
        assert!(metadata.film.is_empty());
    }

    #[test]
    fn a_panorama_keeps_what_it_got_before_its_first_stitch() {
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo_with(2), 2);
        let ids = frame_ids(&workbench);
        let with_camera = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.update_photo_metadata(ids[0], with_camera.clone());
        workbench.update_photo_edits(
            ids[0],
            EditSettings {
                invert: true,
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        let panorama = workbench.group_frames(&ids).unwrap();
        assert_eq!(workbench.photo_metadata(panorama), with_camera);

        let described = PhotoMetadata {
            film: "Portra 400".to_owned(),
            ..with_camera
        };
        let edited = EditSettings {
            invert: true,
            exposure: 0.5,
            ..EditSettings::default()
        };
        workbench.update_photo_metadata(panorama, described.clone());
        workbench.update_photo_edits(panorama, edited.clone());
        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.photo_metadata(panorama), described);
        assert_eq!(workbench.photo_edits(panorama), edited);
        assert_eq!(workbench.photo_metadata(ids[0]).film, "");
    }

    #[test]
    fn panorama_inherits_and_exports_the_source_metadata() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let id = workbench.shown_frame().unwrap();
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            film: "Kodak Portra 400".to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.update_photo_metadata(id, metadata.clone());
        stitch(
            &mut workbench,
            StitchResult {
                image: Arc::new(RgbaImage::from_fn(8, 8, |_, _| [10, 20, 30, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
        workbench.show_stitched().unwrap();
        assert_eq!(workbench.current_metadata(), metadata);

        let service = RollService::new(repo.clone());
        workbench
            .export(&service, &ImageLocator::new("panorama.png"))
            .unwrap();
        let saved = repo.saved_metadata.lock().unwrap();
        assert_eq!(saved.last().unwrap().1, Some(metadata));
    }

    #[test]
    fn metadata_can_be_applied_to_every_image() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.apply_metadata_to_all(metadata.clone());
        for image in workbench.roll().images() {
            assert_eq!(workbench.photo_metadata(image.id), metadata);
        }

        stitch(&mut workbench, small_panorama());
        let panorama = PhotoMetadata {
            film: "Ilford HP5".to_owned(),
            ..metadata
        };
        workbench.apply_metadata_to_all(panorama.clone());
        assert_eq!(workbench.current_metadata(), panorama);
    }

    #[test]
    fn the_panorama_takes_its_metadata_from_the_first_image_once() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        workbench.group_frames(&ids[..2]).unwrap();
        let film = |name: &str| PhotoMetadata {
            film: name.to_owned(),
            ..PhotoMetadata::default()
        };
        workbench.apply_metadata_to_all(film("Kodak Portra 400"));
        workbench.update_photo_metadata(ids[0], film("Kodak Ektar 100"));
        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_metadata(), film("Kodak Ektar 100"));

        workbench.update_current_metadata(film("Ilford HP5"));
        let panorama = workbench.active_panorama().unwrap();
        workbench.add_to_panorama(&[ids[2]], panorama).unwrap();
        assert!(workbench.result().is_none());
        stitch(&mut workbench, small_panorama());
        assert_eq!(workbench.current_metadata(), film("Ilford HP5"));
    }
}
