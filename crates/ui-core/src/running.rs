//! The work that runs in the background and how far it is.

use stitch_domain::PanoramaId;

/// The work that runs in the background. Until it ends, no other work starts
/// and the roll takes no other change.
#[derive(Clone, Debug, PartialEq)]
pub enum Running {
    Import(Import),
    Export { done: usize, total: usize },
    Stitch { panorama: PanoramaId, fraction: f32 },
}

/// Frames that load in the background and join the roll one by one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Import {
    pub total: usize,
    pub(crate) added: usize,
    pub(crate) failed: usize,
}

impl Import {
    /// Frames that were added or could not be opened.
    pub fn done(&self) -> usize {
        self.added + self.failed
    }
}
