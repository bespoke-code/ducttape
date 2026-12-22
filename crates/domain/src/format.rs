//! The file formats photos are exported in.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFormat {
    Png,
    Jpeg,
    Tiff,
    WebP,
    Bmp,
}

impl SaveFormat {
    pub const ALL: [Self; 5] = [Self::Png, Self::Jpeg, Self::Tiff, Self::WebP, Self::Bmp];

    pub fn extension(self) -> &'static str {
        self.extensions()[0]
    }

    /// Extensions accepted for this format, preferred one first.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Png => &["png"],
            Self::Jpeg => &["jpg", "jpeg"],
            Self::Tiff => &["tiff", "tif"],
            Self::WebP => &["webp"],
            Self::Bmp => &["bmp"],
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|format| format.extensions().contains(&extension.as_str()))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Tiff => "TIFF",
            Self::WebP => "WebP",
            Self::Bmp => "BMP",
        }
    }

    /// `name` with the preferred extension of this format.
    pub fn name_file(self, name: &str) -> String {
        let stem = Path::new(name.trim())
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("{stem}.{}", self.extension())
    }

    /// `path` with an extension of this format. One that it accepts stays.
    pub fn path(self, mut path: PathBuf) -> PathBuf {
        if Self::from_path(&path) != Some(self) {
            path.set_extension(self.extension());
        }
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extension_tells_the_format() {
        for format in SaveFormat::ALL {
            for extension in format.extensions() {
                let path = PathBuf::from(format!("scan.{}", extension.to_uppercase()));
                assert_eq!(SaveFormat::from_path(&path), Some(format));
            }
        }
        assert_eq!(SaveFormat::from_path(Path::new("a.cr3")), None);
        assert_eq!(SaveFormat::from_path(Path::new("a")), None);
    }

    #[test]
    fn names_and_paths_take_the_extension_of_the_format() {
        assert_eq!(
            SaveFormat::Jpeg.name_file(" scan-stitched.png "),
            "scan-stitched.jpg"
        );
        assert_eq!(SaveFormat::WebP.name_file("scan"), "scan.webp");
        let path = |format: SaveFormat| format.path(PathBuf::from("/tmp/scan.jpeg"));
        assert_eq!(path(SaveFormat::Jpeg), Path::new("/tmp/scan.jpeg"));
        assert_eq!(path(SaveFormat::Png), Path::new("/tmp/scan.png"));
    }
}
