//! Writing photos and whole rolls.

use std::path::{Component, Path, PathBuf};

use stitch_application::RollService;
use stitch_domain::{
    file_stem, CoreError, CoreResult, ImageId, ImageLocator, RollItem, SaveOptions, Scan,
};

use crate::running::Running;
use crate::view::{ExportEntry, PreviewTarget};
use crate::workbench::{PhotoVersion, Workbench};

/// Photos to write, with their edits and metadata as they were when the
/// export started. A worker writes them while the user works on the roll.
#[derive(Clone, Debug)]
pub struct ExportJob {
    files: Vec<ExportFile>,
    options: SaveOptions,
}

#[derive(Clone, Debug)]
struct ExportFile {
    locator: ImageLocator,
    scan: Scan,
    photo: RollItem,
    version: PhotoVersion,
}

impl ExportJob {
    /// The number of photos to write.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The photos in the files, as they are written.
    pub(crate) fn versions(&self) -> Vec<(RollItem, PhotoVersion)> {
        self.files
            .iter()
            .map(|file| (file.photo, file.version.clone()))
            .collect()
    }

    /// Names of the files that already exist and would be replaced.
    pub fn files_to_replace(&self, service: &RollService) -> Vec<String> {
        self.files
            .iter()
            .filter(|file| service.repository().exists(&file.locator))
            .map(|file| file.locator.display_name())
            .collect()
    }

    /// Writes the photos one after the other, so only one is in memory at
    /// full size. Tells `written` how many are done and returns the total.
    pub fn run(&self, service: &RollService, written: &dyn Fn(usize)) -> CoreResult<usize> {
        for (index, file) in self.files.iter().enumerate() {
            let developed = file.version.edits.develop(file.scan.decode()?.as_ref());
            service.export_with_metadata_and_options(
                &file.locator,
                &developed,
                Some(&file.version.metadata),
                &self.options,
            )?;
            written(index + 1);
        }
        Ok(self.files.len())
    }
}

impl Workbench {
    /// The files of the roll export, in list order.
    pub fn export_plan(&self, extension: &str) -> Vec<ExportEntry> {
        self.roll
            .file_names(extension)
            .into_iter()
            .map(|(item, file_name)| {
                let (ready, source) = match item {
                    RollItem::Panorama(id) => {
                        (self.panorama_result(id).is_some(), "Panorama".to_owned())
                    }
                    RollItem::Single(id) => (
                        true,
                        format!("Frame {}", self.roll.frame_number(id).unwrap_or_default()),
                    ),
                };
                ExportEntry {
                    item,
                    file_name,
                    ready,
                    source,
                }
            })
            .collect()
    }

    /// The export of every stitched panorama and every single photo into
    /// `folder`. The caller creates the folder.
    pub fn roll_export(
        &self,
        folder: &Path,
        extension: &str,
        options: SaveOptions,
    ) -> CoreResult<ExportJob> {
        if self.roll.is_empty() {
            return Err(CoreError::EmptyRoll);
        }
        let mut files = Vec::new();
        for (item, name) in self.roll.file_names(extension) {
            let (Some(scan), Some(version)) = (self.scan_of(item), self.version(item)) else {
                continue;
            };
            let locator = ImageLocator::from(folder.join(name).as_path());
            // A refused file must not leave a partial roll behind.
            self.ensure_not_source(&locator)?;
            files.push(ExportFile {
                locator,
                scan: scan.clone(),
                photo: item,
                version,
            });
        }
        Ok(ExportJob { files, options })
    }

    /// Writes the roll export into `folder` and waits for it.
    pub fn export_roll(
        &self,
        service: &RollService,
        folder: &Path,
        extension: &str,
        options: &SaveOptions,
    ) -> CoreResult<usize> {
        self.roll_export(folder, extension, *options)?
            .run(service, &|_| {})
    }

    /// The photo as an export would write it now. `None` for a panorama that
    /// is not stitched.
    fn version(&self, photo: RollItem) -> Option<PhotoVersion> {
        let stitch = match photo {
            RollItem::Panorama(id) => Some(self.panorama_result(id)?.thumbnail.clone()),
            RollItem::Single(_) => None,
        };
        Some(PhotoVersion {
            edits: self.photo_edits(photo),
            metadata: self.photo_metadata(photo),
            stitch,
        })
    }

    /// Remembers what is on disk: a scan after its import, and the photos of
    /// an export after its last file.
    pub(crate) fn mark_on_disk(&mut self, photos: Vec<(RollItem, PhotoVersion)>) {
        self.on_disk.extend(photos);
    }

    pub(crate) fn mark_imported(&mut self, id: ImageId) {
        let scan = RollItem::Single(id);
        self.on_disk
            .extend(self.version(scan).map(|version| (scan, version)));
    }

    /// How many photos no file shows as they are now: with new edits or
    /// metadata, or panoramas that were grouped or stitched since the export.
    pub fn unexported_photos(&self) -> usize {
        self.roll
            .list()
            .items()
            .into_iter()
            .filter(|photo| {
                let now = self.version(*photo);
                now.is_none()
                    || self.on_disk.get(photo) != now.as_ref()
                    || self.has_open_crop(*photo)
            })
            .count()
    }

    /// Counts the files of the export that are written.
    pub(crate) fn report_export(&mut self, written: usize) {
        if let Some(Running::Export { done, .. }) = &mut self.running {
            *done = written;
        }
    }

    pub fn can_export(&self) -> bool {
        !self.is_busy() && (self.result().is_some() || self.selected.is_some())
    }

    /// The export of one photo with its edits to one file.
    pub fn photo_export(
        &self,
        photo: RollItem,
        locator: &ImageLocator,
        options: SaveOptions,
    ) -> CoreResult<ExportJob> {
        self.ensure_not_source(locator)?;
        let (Some(scan), Some(version)) = (self.scan_of(photo), self.version(photo)) else {
            return Err(CoreError::InvalidValue(
                "The photo is not in the roll any more.".to_owned(),
            ));
        };
        Ok(ExportJob {
            files: vec![ExportFile {
                locator: locator.clone(),
                scan: scan.clone(),
                photo,
                version,
            }],
            options,
        })
    }

    /// Writes the shown photo to `locator` and waits for it.
    pub fn export(&self, service: &RollService, locator: &ImageLocator) -> CoreResult<()> {
        self.photo_export(
            self.shown_photo().ok_or(CoreError::NoStitchResult)?,
            locator,
            SaveOptions::default(),
        )?
        .run(service, &|_| {})
        .map(drop)
    }

    /// Refuses a destination that is one of the loaded source files.
    pub(crate) fn ensure_not_source(&self, locator: &ImageLocator) -> CoreResult<()> {
        let target = comparable_path(locator.as_str());
        if self
            .roll
            .images()
            .iter()
            .any(|image| comparable_path(image.locator.as_str()) == target)
        {
            return Err(CoreError::WouldOverwriteSource(locator.display_name()));
        }
        Ok(())
    }

    /// The file name Export Photo offers: the name the photo gets in the
    /// roll export, or the name of the first roll item.
    pub fn default_photo_name(&self, extension: &str) -> String {
        let fallback = || format!("{}.{extension}", file_stem(1, None));
        let item = match self.preview_target {
            PreviewTarget::Image(id) => RollItem::Single(id),
            PreviewTarget::Stitched => match self.active {
                Some(id) => RollItem::Panorama(id),
                None => return fallback(),
            },
        };
        self.export_plan(extension)
            .into_iter()
            .find(|entry| entry.item == item)
            .map_or_else(fallback, |entry| entry.file_name)
    }

    /// The folder an export starts in: the folder of the first scan.
    pub fn default_export_folder(&self) -> Option<PathBuf> {
        self.roll
            .images()
            .first()
            .and_then(|image| Path::new(image.locator.as_str()).parent())
            .map(Path::to_path_buf)
    }

    /// The folder a roll export writes to: one named after the roll in
    /// `parent`.
    pub fn export_folder(&self, parent: &Path) -> PathBuf {
        parent.join(self.roll.folder_name())
    }
}

/// Lexically normalized, case-folded path used to detect that two locators
/// name the same file. Case folding errs toward refusing a write on
/// case-insensitive file systems such as the macOS default.
pub(crate) fn comparable_path(raw: &str) -> String {
    let mut normalized = PathBuf::new();
    for component in Path::new(raw).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push("..");
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use stitch_application::RollService;
    use stitch_domain::{
        CoreError, EditSettings, ImageLocator, PhotoMetadata, RgbaImage, SaveOptions,
    };

    use crate::fixtures::*;
    use crate::*;
    use std::path::PathBuf;
    use stitch_domain::LoadedImage;

    #[test]
    fn export_plan_names_files_by_rank() {
        let repo = repo_with(5);
        let workbench = roll_with_named_panorama(&repo);
        let plan: Vec<(String, bool, String)> = workbench
            .export_plan("jpg")
            .into_iter()
            .map(|entry| (entry.file_name, entry.ready, entry.source))
            .collect();
        assert_eq!(
            plan,
            [
                (
                    "FSC_001_Lake_at_Dusk.jpg".to_owned(),
                    true,
                    "Panorama".to_owned()
                ),
                ("FSC_002.jpg".to_owned(), false, "Panorama".to_owned()),
                ("FSC_003.jpg".to_owned(), true, "Frame 5".to_owned()),
            ]
        );
    }

    #[test]
    fn roll_export_writes_only_ready_entries_at_default_quality() {
        let repo = repo_with(5);
        let workbench = roll_with_named_panorama(&repo);
        let service = RollService::new(repo.clone());
        let written = workbench
            .export_roll(
                &service,
                Path::new("Roll 12"),
                "jpg",
                &SaveOptions::default(),
            )
            .unwrap();
        assert_eq!(written, 2);
        let options = repo.saved_options.lock().unwrap();
        assert_eq!(
            *options,
            [
                ("Roll 12/FSC_001_Lake_at_Dusk.jpg".to_owned(), 95),
                ("Roll 12/FSC_003.jpg".to_owned(), 95),
            ]
        );
        assert!(matches!(
            Workbench::new().export_roll(&service, Path::new("x"), "jpg", &SaveOptions::default()),
            Err(CoreError::EmptyRoll)
        ));
    }

    #[test]
    fn changes_are_unexported_until_a_file_shows_them() {
        let repo = repo_with(3);
        let service = RollService::new(repo.clone());
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        assert_eq!(workbench.unexported_photos(), 0, "the scans are on disk");

        let ids = frame_ids(&workbench);
        let invert = EditSettings {
            invert: true,
            ..EditSettings::default()
        };
        workbench.update_edits(ids[2], invert.clone());
        assert_eq!(workbench.unexported_photos(), 1);
        workbench.update_edits(ids[2], EditSettings::default());
        assert_eq!(workbench.unexported_photos(), 0, "nothing is left to lose");

        workbench.update_edits(ids[2], invert);
        let panorama = workbench.group_frames(&ids[..2]).unwrap();
        assert_eq!(workbench.unexported_photos(), 2);
        workbench.select_panorama(panorama).unwrap();
        workbench.begin_stitch().unwrap();
        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.unexported_photos(), 2);

        let export = |workbench: &mut Workbench| {
            let job = workbench
                .roll_export(Path::new("Roll"), "jpg", SaveOptions::default())
                .unwrap();
            job.run(&service, &|_| {}).unwrap();
            workbench.mark_on_disk(job.versions());
        };
        export(&mut workbench);
        assert_eq!(workbench.unexported_photos(), 0);

        workbench.select_panorama(panorama).unwrap();
        workbench.begin_stitch().unwrap();
        workbench.finish_stitch(small_panorama());
        assert_eq!(workbench.unexported_photos(), 1, "a new stitch");
        export(&mut workbench);
        workbench.clear();
        assert_eq!(workbench.unexported_photos(), 0);
    }

    #[test]
    fn export_refuses_to_overwrite_a_source_image() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let service = RollService::new(repo.clone());
        for name in ["image-0.png", "./IMAGE-0.png", "other/../image-0.png"] {
            assert!(
                matches!(
                    workbench.export(&service, &ImageLocator::new(name)),
                    Err(CoreError::WouldOverwriteSource(_))
                ),
                "{name} was not refused"
            );
        }
        assert!(repo.saved.lock().unwrap().is_empty());
        workbench
            .export(&service, &ImageLocator::new("image-0-edited.png"))
            .unwrap();
    }

    #[test]
    fn roll_export_spares_sources_and_writes_nothing_when_refused() {
        let repo = Arc::new(MemoryRepo::default());
        for name in ["a/scan.png", "b/scan.png", "out/FSC_002.png"] {
            repo.images.lock().unwrap().insert(
                name.to_owned(),
                LoadedImage {
                    locator: ImageLocator::new(name),
                    name: name.to_owned(),
                    image: RgbaImage::from_fn(4, 4, |_, _| [9, 9, 9, 255]),
                    thumbnail: RgbaImage::from_fn(4, 4, |_, _| [9, 9, 9, 255]),
                    metadata: PhotoMetadata::default(),
                    jpeg_quality: None,
                },
            );
        }
        let service = RollService::new(repo.clone());
        let mut workbench = Workbench::new();
        workbench.import(&service, &["a/scan.png", "out/FSC_002.png", "b/scan.png"]);
        assert!(matches!(
            workbench.export_roll(&service, Path::new("out"), "png", &SaveOptions::default()),
            Err(CoreError::WouldOverwriteSource(_))
        ));
        assert!(
            repo.saved.lock().unwrap().is_empty(),
            "a refused export must not write a partial roll"
        );
        assert_eq!(
            workbench
                .export_roll(
                    &service,
                    Path::new("export"),
                    "png",
                    &SaveOptions::default()
                )
                .unwrap(),
            3
        );
    }

    #[test]
    fn roll_export_writes_edited_single_photos() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        workbench.update_edits(
            workbench.selected().unwrap(),
            EditSettings {
                invert: true,
                ..EditSettings::default()
            },
        );
        let service = RollService::new(repo.clone());
        let count = workbench
            .export_roll(&service, Path::new("roll"), "png", &SaveOptions::default())
            .unwrap();
        assert_eq!(count, 2);
        let saved = repo.saved.lock().unwrap();
        assert_eq!(saved[0].0, "roll/FSC_001.png");
        assert_eq!(saved[1].0, "roll/FSC_002.png");
        assert_eq!(saved[0].1.pixel(0, 0)[0], 255);
        assert_eq!(saved[1].1.pixel(0, 0)[0], 1);
    }

    #[test]
    fn export_photo_offers_the_roll_export_name() {
        let repo = repo_with(5);
        let mut workbench = roll_with_named_panorama(&repo);
        let lake = workbench.roll().panoramas()[0].id();
        workbench.select_panorama(lake).unwrap();
        assert_eq!(
            workbench.default_photo_name("jpg"),
            "FSC_001_Lake_at_Dusk.jpg"
        );
        let ids = frame_ids(&workbench);
        workbench.select_image(ids[4]).unwrap();
        assert_eq!(workbench.default_photo_name("tif"), "FSC_003.tif");
        // A frame of a panorama is not in the roll export.
        workbench.select_image(ids[0]).unwrap();
        assert_eq!(workbench.default_photo_name("png"), "FSC_001.png");
        assert_eq!(Workbench::new().default_photo_name("webp"), "FSC_001.webp");
    }

    #[test]
    fn a_roll_exports_next_to_its_scans_into_a_folder_named_after_it() {
        let (mut workbench, _) = workbench_with_frame(
            "/scans/2024/negative.png",
            RgbaImage::from_fn(8, 8, |_, _| [1; 4]),
        );
        assert_eq!(
            workbench.default_export_folder(),
            Some(PathBuf::from("/scans/2024"))
        );
        assert_eq!(Workbench::new().default_export_folder(), None);
        workbench.rename_roll("Roll 12: Lake");
        assert_eq!(
            workbench.export_folder(Path::new("/prints")),
            PathBuf::from("/prints/Roll 12 Lake")
        );
    }

    #[test]
    fn only_ready_files_that_exist_would_be_replaced() {
        let repo = repo_with(5);
        let workbench = roll_with_named_panorama(&repo);
        let service = RollService::new(repo.clone());
        let folder = Path::new("/prints/Roll");
        let files_to_replace = |extension| {
            workbench
                .roll_export(folder, extension, SaveOptions::default())
                .unwrap()
                .files_to_replace(&service)
        };
        assert!(files_to_replace("jpg").is_empty());
        for name in ["FSC_001_Lake_at_Dusk.jpg", "FSC_002.jpg", "FSC_003.png"] {
            repo.saved.lock().unwrap().push((
                format!("/prints/Roll/{name}"),
                RgbaImage::from_fn(1, 1, |_, _| [0; 4]),
            ));
        }
        // FSC_002 is not stitched, so the export does not write it.
        assert_eq!(files_to_replace("jpg"), ["FSC_001_Lake_at_Dusk.jpg"]);
        assert_eq!(files_to_replace("png"), ["FSC_003.png"]);
    }
}
