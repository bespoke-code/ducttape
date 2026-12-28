//! The address of an image.

use std::path::Path;

/// A UI- and platform-neutral reference to an image.
///
/// The app uses filesystem paths and tests use arbitrary keys. The domain only
/// treats it as an opaque string.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageLocator(String);

impl ImageLocator {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A short name suitable for display in a list.
    pub fn display_name(&self) -> String {
        Path::new(&self.0)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.0.clone())
    }
}

impl From<&str> for ImageLocator {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for ImageLocator {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&Path> for ImageLocator {
    fn from(value: &Path) -> Self {
        Self::new(value.to_string_lossy())
    }
}
