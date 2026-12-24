//! Frames that join the roll, one by one from a worker or all at once.

use stitch_application::RollService;
use stitch_domain::{CoreError, CoreResult, EditSettings, ImageId, ImageLocator, LoadedFrame};

use crate::view::WorkbenchStatus;
use crate::workbench::{plural, Workbench};

/// Frames that load in the background and join the roll one by one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Import {
    pub(crate) total: usize,
    pub(crate) added: usize,
    pub(crate) failed: Vec<String>,
}

impl Import {
    /// Frames that were added or could not be opened.
    pub(crate) fn done(&self) -> usize {
        self.added + self.failed.len()
    }

    /// What the import added and what it did not, one sentence each.
    pub(crate) fn summary(&self, cancelled: bool) -> String {
        let mut sentences = vec![format!("Added {} photo{}.", self.added, plural(self.added))];
        let failed = self.failed.len();
        if failed > 0 {
            sentences.push(format!(
                "{failed} file{} could not be opened.",
                plural(failed)
            ));
        }
        let skipped = self.total - self.done();
        if cancelled && skipped > 0 {
            sentences.push(format!("Stopped before {skipped} more."));
        }
        sentences.join(" ")
    }
}

impl Workbench {
    /// Loads frames and appends them to the roll as single photos. The roll
    /// is unchanged if loading fails.
    pub fn add_images(
        &mut self,
        service: &RollService,
        locators: &[ImageLocator],
    ) -> CoreResult<Vec<ImageId>> {
        if locators.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_idle()?;
        let references = self.references();
        let added = service.add_images_with_metadata(&mut self.roll, locators)?;
        let mut ids = Vec::with_capacity(added.len());
        for (id, mut metadata) in added {
            self.gear.fill(&mut metadata);
            self.edits.insert(id, EditSettings::default());
            self.metadata.insert(id, metadata);
            ids.push(id);
        }
        self.after_roll_change(&references, &[]);
        if let Some(&id) = ids.first() {
            self.selected = Some(id);
        }
        self.preview_selection();
        self.set_status(WorkbenchStatus::Ready(format!(
            "Added {} photo{}.",
            ids.len(),
            plural(ids.len())
        )));
        Ok(ids)
    }

    /// Starts adding `total` frames that a worker loads one by one. The roll
    /// takes no other change until [`Self::finish_import`].
    pub fn begin_import(&mut self, total: usize) -> CoreResult<()> {
        self.ensure_idle()?;
        self.import = Some(Import {
            total,
            ..Import::default()
        });
        self.set_status(WorkbenchStatus::Loading { done: 0, total });
        Ok(())
    }

    /// Appends a loaded frame as a single photo. The first frame of an
    /// import is selected, so it can be viewed while the rest load.
    pub fn add_loaded_frame(&mut self, mut frame: LoadedFrame) -> ImageId {
        let mut metadata = std::mem::take(&mut frame.metadata);
        let references = self.references();
        let id = self.roll.add_loaded(frame);
        self.gear.fill(&mut metadata);
        self.edits.insert(id, EditSettings::default());
        self.metadata.insert(id, metadata);
        self.after_roll_change(&references, &[]);
        if let Some(import) = self.import.as_mut() {
            import.added += 1;
        }
        let first_of_import = self.import.as_ref().is_some_and(|import| import.added == 1);
        if (first_of_import && !self.canvas_held) || self.selected.is_none() {
            self.selected = Some(id);
            self.preview_selection();
        }
        self.report_import();
        id
    }

    /// Counts a file of the import that could not be loaded.
    pub fn skip_frame(&mut self, name: &str, error: &CoreError) {
        log::warn!("could not open {name}: {error}");
        if let Some(import) = self.import.as_mut() {
            import.failed.push(name.to_owned());
        }
        self.report_import();
    }

    /// Ends the import and reports what was added and what was not.
    pub fn finish_import(&mut self, cancelled: bool) {
        let Some(import) = self.import.take() else {
            return;
        };
        let message = import.summary(cancelled);
        let status = match (import.added, import.failed.is_empty()) {
            (0, true) if self.roll.is_empty() => WorkbenchStatus::Empty,
            (0, false) => WorkbenchStatus::Failed(message),
            _ => WorkbenchStatus::Ready(message),
        };
        self.set_status(status);
    }

    pub(crate) fn report_import(&mut self) {
        if let Some(import) = &self.import {
            self.set_status(WorkbenchStatus::Loading {
                done: import.done(),
                total: import.total,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_application::RollService;
    use stitch_domain::{CoreError, ImageLocator, PhotoMetadata, RgbaImage};

    use crate::fixtures::*;
    use crate::*;
    use stitch_domain::LoadedImage;

    #[test]
    fn a_background_import_adds_frames_one_by_one() {
        let repo = repo_with(3);
        let service = RollService::new(repo);
        let locators: Vec<ImageLocator> = ["image-0.png", "missing.png", "image-2.png"]
            .into_iter()
            .map(ImageLocator::new)
            .collect();
        let results = std::sync::Mutex::new(Vec::new());
        let cancel = std::sync::atomic::AtomicBool::new(false);
        service.load_frames(&locators, &cancel, &|index, result| {
            results.lock().unwrap().push((index, result));
        });
        let mut results = results.into_inner().unwrap();
        results.sort_by_key(|(index, _)| *index);

        let mut workbench = Workbench::new();
        workbench.begin_import(locators.len()).unwrap();
        assert!(workbench.is_busy());
        let mut added = Vec::new();
        for (index, result) in results {
            match result {
                Ok(frame) => added.push(workbench.add_loaded_frame(frame)),
                Err(error) => workbench.skip_frame(&locators[index].to_string(), &error),
            }
            if index == 0 {
                assert_eq!(workbench.selected(), Some(added[0]));
                assert!(workbench.preview().is_some());
                assert_eq!(
                    workbench.status(),
                    &WorkbenchStatus::Loading { done: 1, total: 3 }
                );
            }
        }
        assert_eq!(workbench.group_frames(&added), Err(CoreError::Busy));
        workbench.finish_import(false);

        assert!(!workbench.is_busy());
        assert_eq!(workbench.roll().len(), 2);
        assert_eq!(workbench.selected(), Some(added[0]));
        assert_eq!(
            workbench.status(),
            &WorkbenchStatus::Ready("Added 2 photos. 1 file could not be opened.".to_owned())
        );
    }

    #[test]
    fn loaded_metadata_reaches_the_editor() {
        let repo = Arc::new(MemoryRepo::default());
        let name = "image-0.png".to_owned();
        let metadata = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            iso: "400".to_owned(),
            ..PhotoMetadata::default()
        };
        repo.images.lock().unwrap().insert(
            name.clone(),
            LoadedImage {
                locator: ImageLocator::new(name.clone()),
                name,
                image: RgbaImage::filled(40, 30, [1, 2, 3, 255]),
                thumbnail: RgbaImage::filled(20, 15, [0, 0, 0, 255]),
                metadata: metadata.clone(),
                jpeg_quality: None,
            },
        );

        let mut workbench = Workbench::new();
        let service = RollService::new(repo.clone());
        workbench
            .add_images(&service, &[ImageLocator::new("image-0.png")])
            .unwrap();

        let id = workbench.selected().unwrap();
        assert_eq!(workbench.image_metadata(id), metadata);
        assert_eq!(workbench.current_metadata(), metadata);
    }
}
