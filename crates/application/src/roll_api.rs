//! The driving port for everyone who works on the open roll from outside the
//! window. An adapter translates its protocol into [`RollRequest`] and
//! [`RollReply`] and decides nothing; the rules are behind [`RollApi`].

use std::path::PathBuf;

use stitch_domain::{
    CoreError, CropChange, CropSelection, EditChange, EditSettings, MetadataChange, PhotoMetadata,
    SaveFormat,
};

/// Work on the roll in the open window. A call that starts an import, a
/// stitch or an export returns when the work ends, or earlier with
/// [`RollState::work`] when it takes long.
pub trait RollApi: Send + Sync {
    fn call(&self, request: RollRequest) -> Result<RollReply, Refusal>;
}

/// A photo as the user counts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhotoRef {
    /// The frame with this number, from 1.
    Frame(usize),
    /// The panorama with this ID.
    Panorama(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum RollRequest {
    /// `wait` returns when no work runs.
    State {
        wait: bool,
    },
    /// Adds files and folders of scans. `roll_name` also names the roll.
    Import {
        paths: Vec<PathBuf>,
        roll_name: Option<String>,
    },
    /// Starts an empty roll. The user decides when the roll has photos.
    NewRoll {
        name: Option<String>,
    },
    /// Makes a panorama of frames, or adds them to `panorama`.
    Group {
        frames: Vec<usize>,
        panorama: Option<u64>,
    },
    /// Takes frames out of their panoramas.
    Ungroup {
        frames: Vec<usize>,
    },
    /// Takes frames out of the roll. The files stay.
    Remove {
        frames: Vec<usize>,
    },
    /// Names the panorama, or the roll without one.
    Rename {
        panorama: Option<u64>,
        name: String,
    },
    /// Stitches these panoramas, or every one that is not stitched.
    Stitch {
        panoramas: Vec<u64>,
    },
    View(ViewRequest),
    /// Small pictures of these frames, or of all frames.
    ContactSheet {
        frames: Vec<usize>,
    },
    /// Changes the tones, the rotation, the flips and the crop of photos, all
    /// of them or none.
    Adjust {
        photos: Vec<PhotoRef>,
        change: EditChange,
        /// Degrees clockwise from the nearest quarter turn, as the viewer
        /// sees the photo after the turns and flips of `change`.
        straightening: Option<f32>,
        crop: CropChange,
    },
    Describe {
        photos: Vec<PhotoRef>,
        change: MetadataChange,
    },
    /// Writes a folder named after the roll into `parent`, or next to the
    /// scans. The user decides before files are replaced.
    Export {
        parent: Option<PathBuf>,
        format: SaveFormat,
        jpeg_quality: Option<u8>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rendition {
    /// With all edits, as it exports.
    #[default]
    Edited,
    /// With all edits but the crop.
    Uncropped,
    /// The scan as it is on disk.
    Original,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewRequest {
    pub photo: PhotoRef,
    pub rendition: Rendition,
    /// Shows only this part, in shares of the picture, from the full scan.
    pub region: Option<CropSelection>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RollReply {
    State(RollState),
    View(Box<PhotoView>),
    ContactSheet(ContactSheet),
    Adjusted(Vec<Adjusted>),
}

/// Where a panorama is in the stitching process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StitchState {
    #[default]
    NotStitched,
    Queued,
    Stitching,
    Stitched,
    /// The message is for logs, agents and the debug view only.
    Failed(String),
}

/// The edits of a photo, with its crop in shares of the whole photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhotoEdits {
    pub settings: EditSettings,
    pub crop: Option<CropSelection>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrameState {
    pub number: usize,
    pub file: String,
    pub size: (u32, u32),
    pub panorama: Option<u64>,
    pub edits: PhotoEdits,
    pub metadata: PhotoMetadata,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PanoramaState {
    pub id: u64,
    pub name: String,
    pub frames: Vec<usize>,
    pub stitch: StitchState,
    /// Size, edits and metadata of the stitched photo.
    pub size: Option<(u32, u32)>,
    pub edits: PhotoEdits,
    pub metadata: PhotoMetadata,
}

/// Work that runs in the background.
#[derive(Clone, Debug, PartialEq)]
pub enum Work {
    Importing {
        done: usize,
        total: usize,
    },
    Stitching {
        done: usize,
        total: usize,
    },
    Exporting {
        done: usize,
        total: usize,
    },
    /// An alert in the window waits for the user.
    WaitingForUser,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RollState {
    pub name: String,
    /// Name of the folder an export writes.
    pub folder_name: String,
    pub frames: Vec<FrameState>,
    pub panoramas: Vec<PanoramaState>,
    /// The photo on the canvas.
    pub shown: Option<PhotoRef>,
    pub work: Option<Work>,
    /// How the last work ended, as the window tells the user.
    pub message: Option<String>,
    pub paused: bool,
}

/// An encoded picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub jpeg: Vec<u8>,
    pub size: (u32, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhotoView {
    pub photo: PhotoRef,
    pub picture: Picture,
    /// Full size of the part of the photo that the picture shows.
    pub size: (u32, u32),
    pub edits: PhotoEdits,
    /// Tones of the picture in equal steps from black to white, as shares of
    /// its pixels, for red, green and blue.
    pub histogram: [Vec<f32>; 3],
    /// Darkest and brightest tone of red, green and blue before the levels,
    /// where the black and white points of the levels apply.
    pub tone_range: [(f32, f32); 3],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactSheet {
    pub picture: Picture,
    /// The frame numbers in the picture, row by row.
    pub rows: Vec<Vec<usize>>,
}

/// What a change did to one photo.
#[derive(Clone, Debug, PartialEq)]
pub struct Adjusted {
    pub photo: PhotoRef,
    pub before: PhotoEdits,
    pub after: PhotoEdits,
}

/// Why a request changed nothing.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("The user paused agents in ducttape. Ask the user before you continue.")]
    Paused,
    #[error("The user turned agents off in the settings of ducttape.")]
    NotAllowed,
    #[error("ducttape is closing.")]
    Closed,
    #[error("ducttape does not answer. A panel may be open in its window. Nothing was changed.")]
    NoAnswer,
    #[error("The user is in crop mode. Nothing was exported. Ask the user to click Done or Cancel, then export again.")]
    Cropping,
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Core(#[from] CoreError),
}
