//! The side of [`crate::Agent`] that an adapter calls on its own threads. It
//! waits for the window, and draws the pictures so the window does not.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use stitch_application::{
    AgentConfig, ContactSheet, PhotoEdits, PhotoRef, PhotoView, Picture, Refusal, RollApi,
    RollReply, RollRequest,
};
use stitch_domain::{
    fit_preview, CoreResult, CropSelection, EditSettings, Histogram, PhotoEncoder, RgbaImage, Scan,
};

use crate::jobs::Wake;

/// How often a call looks if its work ended.
const WORK_CHECK: Duration = Duration::from_millis(100);
/// Side of one frame in a contact sheet.
const CELL_SIZE: u32 = 240;
/// Space between two frames in a contact sheet.
const CELL_GAP: u32 = 8;
const MAX_COLUMNS: usize = 6;
const SHEET_BACKGROUND: [u8; 4] = [30, 30, 30, 255];

pub(crate) enum Answer {
    Reply(RollReply),
    View(Box<ViewJob>),
    Sheet(SheetJob),
}

pub(crate) struct Call {
    pub(crate) request: RollRequest,
    pub(crate) reply: Sender<Result<Answer, Refusal>>,
    /// Set by the first of the two: the window that answers, or the caller
    /// that gives up.
    decided: Arc<AtomicBool>,
}

impl Call {
    /// False when the caller gave up.
    pub(crate) fn take(&self) -> bool {
        !self.decided.swap(true, Ordering::AcqRel)
    }
}

/// The settings, which the window can change while calls run.
#[derive(Clone)]
pub(crate) struct SharedConfig(Arc<Mutex<AgentConfig>>);

impl SharedConfig {
    pub(crate) fn new(config: AgentConfig) -> Self {
        Self(Arc::new(Mutex::new(config)))
    }

    pub(crate) fn get(&self) -> AgentConfig {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set(&self, config: AgentConfig) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = config;
    }
}

pub struct AgentDoor {
    calls: Sender<Call>,
    wake: Wake,
    encoder: Arc<dyn PhotoEncoder>,
    /// One picture at a time, because each can need a full scan in memory.
    drawing: Mutex<()>,
    config: SharedConfig,
}

impl AgentDoor {
    pub(crate) fn new(
        config: SharedConfig,
        calls: Sender<Call>,
        wake: Wake,
        encoder: Arc<dyn PhotoEncoder>,
    ) -> Self {
        Self {
            calls,
            wake,
            encoder,
            drawing: Mutex::new(()),
            config,
        }
    }

    fn ask(&self, request: RollRequest) -> Result<Answer, Refusal> {
        let (reply, answer) = mpsc::channel();
        let decided = Arc::new(AtomicBool::new(false));
        let call = Call {
            request,
            reply,
            decided: decided.clone(),
        };
        self.calls.send(call).map_err(|_| Refusal::Closed)?;
        (self.wake)();
        match answer.recv_timeout(self.config.get().answer_time) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Disconnected) => Err(Refusal::Closed),
            Err(RecvTimeoutError::Timeout) if decided.swap(true, Ordering::AcqRel) => {
                // The window took the call just now, so its answer comes.
                answer.recv().map_err(|_| Refusal::Closed)?
            }
            Err(RecvTimeoutError::Timeout) => Err(Refusal::NoAnswer),
        }
    }

    /// Asks again until no work runs, or returns the state it has then.
    fn wait(&self, mut answer: Answer) -> Result<Answer, Refusal> {
        let end = Instant::now() + self.config.get().work_time;
        while let Answer::Reply(RollReply::State(state)) = &answer {
            if state.work.is_none() || Instant::now() >= end {
                break;
            }
            std::thread::sleep(WORK_CHECK);
            answer = self.ask(RollRequest::State { wait: false })?;
        }
        Ok(answer)
    }
}

impl RollApi for AgentDoor {
    fn call(&self, request: RollRequest) -> Result<RollReply, Refusal> {
        let waits = matches!(
            request,
            RollRequest::State { wait: true }
                | RollRequest::Import { .. }
                | RollRequest::NewRoll { .. }
                | RollRequest::Stitch { .. }
                | RollRequest::Export { .. }
        );
        let mut answer = self.ask(request)?;
        if waits {
            answer = self.wait(answer)?;
        }
        let config = self.config.get();
        let draw = || self.drawing.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(match answer {
            Answer::Reply(reply) => reply,
            Answer::View(job) => {
                let _one = draw();
                RollReply::View(Box::new(job.run(&config, self.encoder.as_ref())?))
            }
            Answer::Sheet(job) => {
                let _one = draw();
                RollReply::ContactSheet(job.run(&config, self.encoder.as_ref())?)
            }
        })
    }
}

pub(crate) struct ViewJob {
    pub(crate) photo: PhotoRef,
    pub(crate) scan: Scan,
    pub(crate) settings: EditSettings,
    pub(crate) region: Option<CropSelection>,
    pub(crate) preview_size: u32,
    pub(crate) edits: PhotoEdits,
}

impl ViewJob {
    fn run(self, config: &AgentConfig, encoder: &dyn PhotoEncoder) -> CoreResult<PhotoView> {
        // A region shows the detail of the full scan.
        let source = match self.region {
            Some(_) => self.scan.decode()?,
            None => self.scan.preview(self.preview_size)?,
        };
        let scale = f64::from(source.width()) / f64::from(self.scan.width().max(1));
        let settings = self.settings.scaled(scale);
        let mut prepared = settings.prepared(&source).into_owned();
        if let Some(region) = self.region {
            let part = region.to_part((prepared.width(), prepared.height()));
            prepared = prepared.cropped(part.x, part.y, part.width, part.height);
        }
        let full = |side: u32| (f64::from(side) / scale).round() as u32;
        let size = (full(prepared.width()), full(prepared.height()));
        let fitted = fit_preview(&Arc::new(prepared), config.picture_size);
        let picture = settings.develop_tone(&fitted);
        Ok(PhotoView {
            photo: self.photo,
            size,
            histogram: settings.histogram(&fitted).binned(config.histogram_steps),
            tone_range: self
                .edits
                .settings
                .before_levels()
                .histogram(&fitted)
                .tone_range(Histogram::DUST_SHARE),
            edits: self.edits,
            picture: encode(encoder, &picture, config.picture_quality)?,
        })
    }
}

pub(crate) struct SheetJob {
    pub(crate) numbers: Vec<usize>,
    pub(crate) thumbnails: Vec<Arc<RgbaImage>>,
}

impl SheetJob {
    fn run(self, config: &AgentConfig, encoder: &dyn PhotoEncoder) -> CoreResult<ContactSheet> {
        let columns = self.numbers.len().clamp(1, MAX_COLUMNS);
        let rows = self.numbers.len().div_ceil(columns);
        let cells: Vec<Arc<RgbaImage>> = self
            .thumbnails
            .iter()
            .map(|thumbnail| fit_preview(thumbnail, CELL_SIZE - CELL_GAP))
            .collect();
        let sheet = RgbaImage::from_fn(
            columns as u32 * CELL_SIZE,
            rows as u32 * CELL_SIZE,
            |x, y| {
                let index = (y / CELL_SIZE) as usize * columns + (x / CELL_SIZE) as usize;
                let Some(cell) = cells.get(index) else {
                    return SHEET_BACKGROUND;
                };
                let left = (CELL_SIZE - cell.width()) / 2;
                let top = (CELL_SIZE - cell.height()) / 2;
                match (
                    (x % CELL_SIZE).checked_sub(left),
                    (y % CELL_SIZE).checked_sub(top),
                ) {
                    (Some(x), Some(y)) if x < cell.width() && y < cell.height() => cell.pixel(x, y),
                    _ => SHEET_BACKGROUND,
                }
            },
        );
        Ok(ContactSheet {
            picture: encode(encoder, &sheet, config.picture_quality)?,
            rows: self
                .numbers
                .chunks(columns)
                .map(<[usize]>::to_vec)
                .collect(),
        })
    }
}

fn encode(encoder: &dyn PhotoEncoder, picture: &RgbaImage, quality: u8) -> CoreResult<Picture> {
    Ok(Picture {
        jpeg: encoder.encode(picture, quality)?,
        size: (picture.width(), picture.height()),
    })
}
