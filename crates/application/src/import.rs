//! Which files a roll takes in, and in which order.
//!
//! Scans come one by one or as a folder. The scans of a folder import in
//! natural name order, which decides their frame numbers. RAW files are
//! counted only to say why they are left out: this build has no RAW
//! decoder.

use std::path::Path;

use stitch_domain::{compare_names, ImageLocator};

use crate::RollService;

/// Extensions of the scans the roll can load.
pub const SCAN_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff"];

/// Camera RAW extensions.
pub const RAW_EXTENSIONS: &[&str] = &[
    "3fr", "ari", "arw", "bay", "cr2", "cr3", "crw", "dcr", "dng", "erf", "fff", "iiq", "k25",
    "kdc", "mef", "mos", "mrw", "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2",
    "srf", "srw", "x3f",
];

/// True when the file at `path` is a scan the roll can load.
pub fn is_supported_scan(path: &Path) -> bool {
    extension_in(path, SCAN_EXTENSIONS)
}

/// True when the file at `path` is a camera RAW file.
pub fn is_raw_scan(path: &Path) -> bool {
    extension_in(path, RAW_EXTENSIONS)
}

fn extension_in(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            let extension = extension.to_ascii_lowercase();
            extensions.contains(&extension.as_str())
        })
}

/// The scans an import loads, in frame order, and the RAW files it leaves
/// out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub scans: Vec<ImageLocator>,
    pub raw_files: usize,
}

impl ImportPlan {
    /// The name of the folder of the first scan. The scans of one roll
    /// usually sit in a folder named after it.
    pub fn roll_name(&self) -> Option<String> {
        let first = self.scans.first()?;
        Path::new(first.as_str())
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
    }
}

impl RollService {
    /// The scans of `locators`, where a folder gives its scans in name
    /// order. RAW files count only when they are chosen one by one.
    pub fn plan_import(&self, locators: &[ImageLocator]) -> ImportPlan {
        let mut plan = ImportPlan::default();
        for locator in locators {
            let path = Path::new(locator.as_str());
            if self.repository().is_folder(locator) {
                plan.scans.extend(self.scans_in(locator));
            } else if is_supported_scan(path) {
                plan.scans.push(locator.clone());
            } else if is_raw_scan(path) {
                plan.raw_files += 1;
            }
        }
        plan
    }

    /// The scans of `folder` in name order, and the RAW files in it.
    pub fn plan_folder(&self, folder: &ImageLocator) -> ImportPlan {
        let raw_files = self
            .repository()
            .files_in(folder)
            .iter()
            .filter(|file| is_raw_scan(Path::new(file.as_str())))
            .count();
        ImportPlan {
            scans: self.scans_in(folder),
            raw_files,
        }
    }

    fn scans_in(&self, folder: &ImageLocator) -> Vec<ImageLocator> {
        let mut scans: Vec<ImageLocator> = self
            .repository()
            .files_in(folder)
            .into_iter()
            .filter(|file| is_supported_scan(Path::new(file.as_str())))
            .collect();
        scans.sort_by(|left, right| compare_names(&file_name(left), &file_name(right)));
        scans
    }
}

fn file_name(locator: &ImageLocator) -> String {
    Path::new(locator.as_str())
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use stitch_domain::{
        CoreError, CoreResult, ImageRepository, LoadedImage, PhotoMetadata, RgbaImage, SaveOptions,
    };

    use super::*;

    /// Folders and their files, without pixels.
    #[derive(Default)]
    struct Folders(HashMap<&'static str, Vec<&'static str>>);

    impl ImageRepository for Folders {
        fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
            Err(CoreError::NotFound(locator.as_str().to_owned()))
        }

        fn save(
            &self,
            _: &ImageLocator,
            _: &RgbaImage,
            _: Option<&PhotoMetadata>,
            _: &SaveOptions,
        ) -> CoreResult<()> {
            Ok(())
        }

        fn is_folder(&self, locator: &ImageLocator) -> bool {
            self.0.contains_key(locator.as_str())
        }

        fn files_in(&self, folder: &ImageLocator) -> Vec<ImageLocator> {
            self.0
                .get(folder.as_str())
                .map(|files| files.iter().map(|file| ImageLocator::new(*file)).collect())
                .unwrap_or_default()
        }
    }

    fn service() -> RollService {
        let folders = Folders(HashMap::from([
            (
                "/scans/Roll 12",
                vec![
                    "/scans/Roll 12/FSC_10.tif",
                    "/scans/Roll 12/notes.txt",
                    "/scans/Roll 12/fsc_9.JPG",
                    "/scans/Roll 12/FSC_2.CR3",
                    "/scans/Roll 12/FSC_1.png",
                ],
            ),
            ("/scans/raw", vec!["/scans/raw/a.nef", "/scans/raw/b.dng"]),
            ("/scans/empty", vec![]),
        ]));
        RollService::new(Arc::new(folders))
    }

    fn locators(paths: &[&str]) -> Vec<ImageLocator> {
        paths.iter().map(|path| ImageLocator::new(*path)).collect()
    }

    #[test]
    fn extensions_decide_between_scans_and_raw_files() {
        assert!(is_supported_scan(Path::new("scan.JPG")));
        assert!(is_supported_scan(Path::new("scan.tiff")));
        assert!(is_supported_scan(Path::new("/roll/scan.webp")));
        assert!(!is_supported_scan(Path::new("scan.CR3")));
        assert!(!is_supported_scan(Path::new("scan")));
        assert!(!is_supported_scan(Path::new("tif")));
        assert!(is_raw_scan(Path::new("scan.CR3")));
        assert!(is_raw_scan(Path::new("scan.nef")));
        assert!(!is_raw_scan(Path::new("scan.png")));
        assert!(!is_raw_scan(Path::new("nef")));
    }

    #[test]
    fn a_folder_gives_its_scans_in_name_order() {
        let plan = service().plan_folder(&ImageLocator::new("/scans/Roll 12"));
        assert_eq!(
            plan,
            ImportPlan {
                scans: locators(&[
                    "/scans/Roll 12/FSC_1.png",
                    "/scans/Roll 12/fsc_9.JPG",
                    "/scans/Roll 12/FSC_10.tif",
                ]),
                raw_files: 1,
            }
        );
        assert_eq!(plan.roll_name().as_deref(), Some("Roll 12"));
    }

    #[test]
    fn a_folder_of_raw_files_gives_no_scans() {
        let service = service();
        assert_eq!(
            service.plan_folder(&ImageLocator::new("/scans/raw")),
            ImportPlan {
                scans: Vec::new(),
                raw_files: 2,
            }
        );
        assert_eq!(
            service.plan_folder(&ImageLocator::new("/scans/empty")),
            ImportPlan::default()
        );
    }

    #[test]
    fn chosen_files_keep_their_order_and_folders_expand_in_place() {
        let plan = service().plan_import(&locators(&[
            "/elsewhere/z.png",
            "/scans/Roll 12",
            "/elsewhere/a.tif",
            "/elsewhere/b.CR2",
            "/elsewhere/c.txt",
            "/scans/raw",
        ]));
        assert_eq!(
            plan,
            ImportPlan {
                scans: locators(&[
                    "/elsewhere/z.png",
                    "/scans/Roll 12/FSC_1.png",
                    "/scans/Roll 12/fsc_9.JPG",
                    "/scans/Roll 12/FSC_10.tif",
                    "/elsewhere/a.tif",
                ]),
                // RAW files inside folders do not count.
                raw_files: 1,
            }
        );
        assert_eq!(plan.roll_name().as_deref(), Some("elsewhere"));
    }

    #[test]
    fn a_roll_name_needs_a_scan_in_a_folder() {
        assert_eq!(ImportPlan::default().roll_name(), None);
        let loose = ImportPlan {
            scans: locators(&["scan.png"]),
            raw_files: 0,
        };
        assert_eq!(loose.roll_name(), None);
        let rooted = ImportPlan {
            scans: locators(&["/scan.png"]),
            raw_files: 0,
        };
        assert_eq!(rooted.roll_name(), None);
    }
}
