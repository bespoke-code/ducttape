//! Work that agents do on the open roll.
//!
//! An agent calls through [`AgentDoor`] on its own thread. The UI thread
//! answers in [`Agent::serve`], on the same workbench and jobs as the user, so
//! the window shows every change and one set of rules applies to both.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use stitch_application::orientation::{straightened, MAX_STRAIGHTENING};
use stitch_application::{
    Adjusted, AgentConfig, FrameState, PanoramaState, PhotoEdits, PhotoRef, Refusal, Rendition,
    RollReply, RollRequest, RollState, ViewRequest, Work,
};
use stitch_domain::{
    CoreError, Crop, CropChange, EditChange, EditSettings, ImageId, MetadataChange, PanoramaId,
    PhotoEncoder, RollItem, SaveFormat, SaveOptions, DEFAULT_JPEG_QUALITY, JPEG_QUALITIES,
    MIN_CROP_SIZE,
};

use crate::agent_door::{AgentDoor, Answer, Call, SharedConfig, SheetJob, ViewJob};
use crate::background::Wake;
use crate::jobs::{Jobs, Polled};
use crate::running::Running;
use crate::view::WorkbenchStatus;
use crate::workbench::{plural, Workbench};

/// What agents do now, as the user sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    /// Ends after this time without another call.
    Working(Duration),
    /// The user paused the agents.
    Paused,
}

/// What the user decides before an agent goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    NewRoll,
    /// An export would replace these files.
    Replace(Vec<String>),
}

struct Export {
    folder: PathBuf,
    format: SaveFormat,
    options: SaveOptions,
}

/// What an agent changed that the UI keeps apart from the workbench.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentNews {
    /// Frames moved between panoramas or left the roll.
    pub frames_moved: bool,
    pub new_roll: bool,
}

/// The agents of one window.
pub struct Agent {
    calls: Receiver<Call>,
    config: SharedConfig,
    paused: bool,
    actions: VecDeque<String>,
    last_call: Option<Instant>,
    question: Option<Question>,
    /// The name of the roll that starts when the user agrees.
    new_roll_name: Option<String>,
    export: Option<Export>,
    /// An import or a stitch of an agent runs.
    works: bool,
}

/// The two ends: the window keeps the [`Agent`], an adapter calls the door.
/// `wake` asks the window for a new frame.
pub fn agent_channel(
    config: AgentConfig,
    wake: Wake,
    encoder: Arc<dyn PhotoEncoder>,
) -> (Agent, AgentDoor) {
    let (sender, calls) = mpsc::channel();
    let config = SharedConfig::new(config);
    let agent = Agent {
        calls,
        config: config.clone(),
        paused: false,
        actions: VecDeque::new(),
        last_call: None,
        question: None,
        new_roll_name: None,
        export: None,
        works: false,
    };
    (agent, AgentDoor::new(config, sender, wake, encoder))
}

impl Agent {
    /// Applies from the next call of an agent.
    pub fn configure(&self, config: AgentConfig) {
        self.config.set(config);
    }

    /// While paused, agents can look but change nothing.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn activity(&self) -> Activity {
        if self.paused {
            return Activity::Paused;
        }
        self.last_call
            .and_then(|call| self.config.get().active_time.checked_sub(call.elapsed()))
            .map_or(Activity::Idle, Activity::Working)
    }

    /// What agents did, newest first.
    pub fn actions(&self) -> impl Iterator<Item = &str> {
        self.actions.iter().map(String::as_str)
    }

    pub fn question(&self) -> Option<&Question> {
        self.question.as_ref()
    }

    /// Takes the news of the jobs that belong to an export of an agent.
    pub fn take_news(&mut self, workbench: &Workbench, jobs: &Jobs, polled: &mut Polled) {
        if self.export.is_none() || self.question.is_some() {
            return;
        }
        if !polled.files_to_replace.is_empty() {
            let files = std::mem::take(&mut polled.files_to_replace);
            self.question = Some(Question::Replace(files));
        } else if jobs.is_idle(workbench) {
            self.export = None;
        }
    }

    /// Goes on with what the user agreed to, or drops it.
    pub fn answer(
        &mut self,
        agreed: bool,
        workbench: &mut Workbench,
        jobs: &mut Jobs,
    ) -> AgentNews {
        let export = self.export.take();
        let name = self.new_roll_name.take();
        match self.question.take() {
            Some(Question::NewRoll) if agreed && jobs.is_idle(workbench) => {
                start_new_roll(workbench, name.as_deref());
                return AgentNews {
                    new_roll: true,
                    ..AgentNews::default()
                };
            }
            Some(Question::Replace(_)) if agreed => {
                if let Some(export) = export {
                    self.start_export(export, true, workbench, jobs);
                }
            }
            Some(Question::NewRoll) => workbench.notify("Kept the open roll."),
            Some(Question::Replace(_)) => workbench.notify("Nothing was exported."),
            None => {}
        }
        AgentNews::default()
    }

    /// Answers the calls that wait. The canvas shows the photo an agent works
    /// on if the user wants to follow. While `user_works`, it always stays.
    pub fn serve(
        &mut self,
        workbench: &mut Workbench,
        jobs: &mut Jobs,
        user_works: bool,
    ) -> AgentNews {
        let hold = user_works || !self.config.get().follow;
        workbench.hold_canvas(hold);
        self.works &= !jobs.is_idle(workbench);
        let mut news = AgentNews::default();
        while let Ok(call) = self.calls.try_recv() {
            // The caller gave up, and was told that nothing happened.
            if !call.take() {
                continue;
            }
            self.last_call = Some(Instant::now());
            let mut desk = Desk {
                agent: self,
                workbench,
                jobs,
                news: &mut news,
            };
            let answer = desk.handle(call.request);
            let _ = call.reply.send(answer);
        }
        // The work of an agent goes on after its call, that of the user shows.
        workbench.hold_canvas(hold && self.works);
        news
    }

    fn log(&mut self, action: String) {
        log::info!("agent: {action}");
        self.actions.push_front(action);
        self.actions.truncate(self.config.get().recent_actions);
    }

    fn start_export(
        &mut self,
        export: Export,
        replace: bool,
        workbench: &mut Workbench,
        jobs: &mut Jobs,
    ) {
        jobs.export_roll(
            workbench,
            &export.folder,
            export.format.extension(),
            export.options,
            replace,
        );
        self.export = Some(export);
    }
}

fn start_new_roll(workbench: &mut Workbench, name: Option<&str>) {
    workbench.clear();
    if let Some(name) = name {
        workbench.rename_roll(name);
    }
}

/// One call on the UI thread.
struct Desk<'a> {
    agent: &'a mut Agent,
    workbench: &'a mut Workbench,
    jobs: &'a mut Jobs,
    news: &'a mut AgentNews,
}

impl Desk<'_> {
    fn handle(&mut self, request: RollRequest) -> Result<Answer, Refusal> {
        if !self.agent.config.get().allowed {
            return Err(Refusal::NotAllowed);
        }
        match request {
            RollRequest::State { .. } => return Ok(self.state()),
            RollRequest::View(request) => return self.view(request),
            RollRequest::ContactSheet { frames } => return self.contact_sheet(&frames),
            _ if self.agent.paused => return Err(Refusal::Paused),
            RollRequest::Adjust {
                photos,
                change,
                straightening,
                crop,
            } => return self.adjust(&photos, &change, straightening, crop),
            RollRequest::Describe { photos, change } => self.describe(&photos, &change)?,
            // Everything below changes the roll itself.
            _ if self.agent.question.is_some() || !self.jobs.is_idle(self.workbench) => {
                return Err(CoreError::Busy.into())
            }
            RollRequest::Import { paths, roll_name } => self.import(paths, roll_name)?,
            RollRequest::NewRoll { name } => self.new_roll(name)?,
            RollRequest::Group { frames, panorama } => self.group(&frames, panorama)?,
            RollRequest::Ungroup { frames } => {
                let ids = self.frames(&frames)?;
                self.workbench.make_single(&ids)?;
                self.news.frames_moved = true;
                self.agent.log(format!("Separated {}", numbers(&frames)));
            }
            RollRequest::Remove { frames } => self.remove(&frames)?,
            RollRequest::Rename { panorama, name } => self.rename(panorama, &name)?,
            RollRequest::Stitch { panoramas } => self.stitch(&panoramas)?,
            RollRequest::Export {
                parent,
                format,
                jpeg_quality,
            } => self.export(parent, format, jpeg_quality)?,
        }
        Ok(self.state())
    }

    // ----- what an agent names -----

    fn frame(&self, number: usize) -> Result<ImageId, Refusal> {
        let images = self.workbench.roll().images();
        number
            .checked_sub(1)
            .and_then(|index| images.get(index))
            .map(|image| image.id)
            .ok_or_else(|| {
                Refusal::Invalid(format!(
                    "There is no frame {number}. The roll has {} frame{}.",
                    images.len(),
                    plural(images.len())
                ))
            })
    }

    fn frames(&self, numbers: &[usize]) -> Result<Vec<ImageId>, Refusal> {
        if numbers.is_empty() {
            return Err(Refusal::Invalid("Name at least one frame.".to_owned()));
        }
        numbers.iter().map(|number| self.frame(*number)).collect()
    }

    fn panorama(&self, id: u64) -> Result<PanoramaId, Refusal> {
        let id = PanoramaId(id);
        match self.workbench.roll().panorama(id) {
            Some(_) => Ok(id),
            None => Err(CoreError::UnknownPanorama(id.0).into()),
        }
    }

    /// A photo with pixels: a frame, or a panorama that is stitched.
    fn photo(&self, photo: PhotoRef) -> Result<RollItem, Refusal> {
        Ok(match photo {
            PhotoRef::Frame(number) => RollItem::Single(self.frame(number)?),
            PhotoRef::Panorama(id) => {
                let id = self.panorama(id)?;
                if self.workbench.document.result_of(id).is_none() {
                    return Err(Refusal::Invalid(format!(
                        "Panorama {} is not stitched yet.",
                        id.0
                    )));
                }
                RollItem::Panorama(id)
            }
        })
    }

    fn photos(&self, photos: &[PhotoRef]) -> Result<Vec<RollItem>, Refusal> {
        if photos.is_empty() {
            return Err(Refusal::Invalid("Name at least one photo.".to_owned()));
        }
        photos.iter().map(|photo| self.photo(*photo)).collect()
    }

    /// One photo by its name, more by their number.
    fn names(&self, items: &[RollItem]) -> String {
        let roll = self.workbench.roll();
        match items {
            [RollItem::Panorama(id)] => roll.panorama_name(*id).unwrap_or_default(),
            [RollItem::Single(id)] => {
                format!("frame {}", roll.frame_number(*id).unwrap_or_default())
            }
            items => format!("{} photos", items.len()),
        }
    }

    fn show(&mut self, photo: RollItem) {
        if !self.workbench.holds_canvas() && self.workbench.shown_photo() != Some(photo) {
            let _ = match photo {
                RollItem::Panorama(id) => self.workbench.select_panorama(id),
                RollItem::Single(id) => self.workbench.select_image(id),
            };
        }
    }

    // ----- the roll -----

    fn import(&mut self, paths: Vec<PathBuf>, roll_name: Option<String>) -> Result<(), Refusal> {
        if paths.is_empty() {
            return Err(Refusal::Invalid(
                "Name at least one file or folder.".to_owned(),
            ));
        }
        paths.iter().try_for_each(|path| absolute(path))?;
        if let Some(name) = roll_name {
            self.workbench.rename_roll(&name);
        }
        let first = stitch_domain::ImageLocator::from(paths[0].as_path()).display_name();
        self.agent.log(match paths.len() {
            1 => format!("Added “{first}”"),
            count => format!("Added {count} files and folders"),
        });
        self.jobs.add(paths);
        self.agent.works = true;
        Ok(())
    }

    fn new_roll(&mut self, name: Option<String>) -> Result<(), Refusal> {
        if self.workbench.roll().is_empty() {
            start_new_roll(self.workbench, name.as_deref());
            self.news.new_roll = true;
        } else {
            self.agent.new_roll_name = name;
            self.agent.question = Some(Question::NewRoll);
        }
        self.agent.log("New roll".to_owned());
        Ok(())
    }

    fn group(&mut self, frames: &[usize], panorama: Option<u64>) -> Result<(), Refusal> {
        let ids = self.frames(frames)?;
        let id = match panorama {
            Some(id) => {
                let id = self.panorama(id)?;
                self.workbench.add_to_panorama(&ids, id)?;
                id
            }
            None => self.workbench.group_frames(&ids)?,
        };
        self.news.frames_moved = true;
        self.show(RollItem::Panorama(id));
        self.agent.log(format!("Grouped {}", numbers(frames)));
        Ok(())
    }

    fn remove(&mut self, frames: &[usize]) -> Result<(), Refusal> {
        let mut ids = self.frames(frames)?;
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            self.workbench.remove_image(id)?;
        }
        self.news.frames_moved = true;
        self.agent.log(format!("Removed {}", numbers(frames)));
        Ok(())
    }

    fn rename(&mut self, panorama: Option<u64>, name: &str) -> Result<(), Refusal> {
        match panorama {
            Some(id) => {
                let id = self.panorama(id)?;
                self.workbench.rename_panorama(id, name);
            }
            None if name.trim().is_empty() => {
                return Err(Refusal::Invalid("The roll needs a name.".to_owned()))
            }
            None => self.workbench.rename_roll(name),
        }
        self.agent.log(format!("Renamed to “{}”", name.trim()));
        Ok(())
    }

    fn stitch(&mut self, panoramas: &[u64]) -> Result<(), Refusal> {
        let ids = if panoramas.is_empty() {
            self.workbench.unstitched_panoramas()
        } else {
            let mut ids = Vec::with_capacity(panoramas.len());
            for id in panoramas {
                let id = self.panorama(*id)?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        };
        let Some(first) = ids.first().copied() else {
            return Err(Refusal::Invalid(
                "No panorama waits to be stitched. Group frames first.".to_owned(),
            ));
        };
        self.agent.log(format!(
            "Stitched {} panorama{}",
            ids.len(),
            plural(ids.len())
        ));
        self.jobs.stitch_panoramas(self.workbench, ids);
        self.agent.works = true;
        self.show(RollItem::Panorama(first));
        Ok(())
    }

    fn export(
        &mut self,
        parent: Option<PathBuf>,
        format: SaveFormat,
        jpeg_quality: Option<u8>,
    ) -> Result<(), Refusal> {
        if self.workbench.is_cropping() {
            return Err(Refusal::Cropping);
        }
        let quality = jpeg_quality.unwrap_or(DEFAULT_JPEG_QUALITY);
        if !JPEG_QUALITIES.contains(&quality) {
            return Err(Refusal::Invalid(format!(
                "JPEG quality {quality} is not between {} and {}.",
                JPEG_QUALITIES.start(),
                JPEG_QUALITIES.end()
            )));
        }
        let parent = parent
            .or_else(|| self.workbench.default_export_folder())
            .ok_or(CoreError::EmptyRoll)?;
        absolute(&parent)?;
        let plan = self.workbench.export_plan(format.extension());
        if !plan.iter().any(|entry| entry.ready) {
            return Err(CoreError::NoStitchResult.into());
        }
        let folder = self.workbench.export_folder(&parent);
        self.agent
            .log(format!("Export to “{}”", self.workbench.roll_folder_name()));
        let export = Export {
            folder,
            format,
            options: SaveOptions {
                jpeg_quality: quality,
            },
        };
        self.agent
            .start_export(export, false, self.workbench, self.jobs);
        Ok(())
    }

    // ----- photos -----

    /// Changes all photos, or none when one of the changes is not possible.
    fn adjust(
        &mut self,
        photos: &[PhotoRef],
        change: &EditChange,
        straightening: Option<f32>,
        crop: CropChange,
    ) -> Result<Answer, Refusal> {
        let most = MAX_STRAIGHTENING as f32;
        if let Some(degrees) = straightening.filter(|degrees| !(-most..=most).contains(degrees)) {
            return Err(Refusal::Invalid(format!(
                "straighten {degrees} is not between -{most} and {most}."
            )));
        }
        let items = self.photos(photos)?;
        let mut changed = Vec::with_capacity(items.len());
        for item in &items {
            let old = self.workbench.photo_edits(*item);
            let mut settings = change.apply(&old)?;
            if let Some(degrees) = straightening {
                settings = straightened(settings, f64::from(degrees));
            }
            let size = self.workbench.photo_size(*item);
            match crop {
                CropChange::Keep => {}
                CropChange::Remove => settings.crop = None,
                CropChange::To(selection) => {
                    selection.checked()?;
                    let crop = Crop::new(selection, settings.orientation());
                    if !size.is_some_and(|size| crop.is_usable(size, settings.orientation())) {
                        return Err(Refusal::Invalid(format!(
                            "A side of the crop is shorter than {MIN_CROP_SIZE} pixels."
                        )));
                    }
                    settings.crop = Some(crop);
                }
            }
            changed.push(settings);
        }
        let mut adjusted = Vec::with_capacity(items.len());
        for ((photo, item), settings) in photos.iter().zip(&items).zip(changed) {
            let before = self.edits(*item);
            self.workbench.update_photo_edits(*item, settings);
            adjusted.push(Adjusted {
                photo: *photo,
                before,
                after: self.edits(*item),
            });
        }
        if let Some(last) = items.last() {
            self.show(*last);
        }
        let names = self.names(&items);
        self.agent.log(format!("Adjusted {names}"));
        Ok(Answer::Reply(RollReply::Adjusted(adjusted)))
    }

    fn describe(&mut self, photos: &[PhotoRef], change: &MetadataChange) -> Result<(), Refusal> {
        let items = self.photos(photos)?;
        for item in &items {
            let metadata = change.apply(self.workbench.photo_metadata(*item));
            self.workbench.update_photo_metadata(*item, metadata);
        }
        let names = self.names(&items);
        self.agent.log(format!("Changed the info of {names}"));
        Ok(())
    }

    fn view(&mut self, request: ViewRequest) -> Result<Answer, Refusal> {
        let item = self.photo(request.photo)?;
        if let Some(region) = request.region {
            region.checked()?;
        }
        let scan = self
            .workbench
            .scan_of(item)
            .ok_or(CoreError::NoStitchResult)?
            .clone();
        let edits = self.edits(item);
        let mut settings = edits.settings.clone();
        match request.rendition {
            Rendition::Edited => {}
            Rendition::Uncropped => settings.crop = None,
            Rendition::Original => settings = EditSettings::default(),
        }
        self.show(item);
        Ok(Answer::View(Box::new(ViewJob {
            photo: request.photo,
            scan,
            settings,
            region: request.region,
            preview_size: self.workbench.previews.size,
            edits,
        })))
    }

    fn contact_sheet(&self, frames: &[usize]) -> Result<Answer, Refusal> {
        let images = self.workbench.roll().images();
        let numbers: Vec<usize> = if frames.is_empty() {
            (1..=images.len()).collect()
        } else {
            frames.to_vec()
        };
        if numbers.is_empty() {
            return Err(CoreError::EmptyRoll.into());
        }
        let most = self.agent.config.get().sheet_frames;
        if numbers.len() > most {
            return Err(Refusal::Invalid(format!(
                "A contact sheet shows at most {most} frames. The roll has {}. \
                 Name the frames to show.",
                images.len()
            )));
        }
        let ids = self.frames(&numbers)?;
        let thumbnails = ids
            .iter()
            .filter_map(|id| self.workbench.roll().get(*id))
            .map(|image| image.thumbnail.clone())
            .collect();
        Ok(Answer::Sheet(SheetJob {
            numbers,
            thumbnails,
        }))
    }

    // ----- the state -----

    fn edits(&self, item: RollItem) -> PhotoEdits {
        let settings = self.workbench.photo_edits(item);
        let crop = settings
            .crop
            .zip(self.workbench.photo_size(item))
            .map(|(crop, size)| crop.selection(size, settings.orientation()));
        PhotoEdits { settings, crop }
    }

    fn work(&self) -> Option<Work> {
        if self.agent.question.is_some() {
            return Some(Work::WaitingForUser);
        }
        if let Some((done, total)) = self.jobs.batch_progress() {
            return Some(Work::Stitching { done, total });
        }
        match self.workbench.running() {
            Some(Running::Import(import)) => Some(Work::Importing {
                done: import.done(),
                total: import.total,
            }),
            Some(Running::Export { done, total }) => Some(Work::Exporting {
                done: *done,
                total: *total,
            }),
            Some(Running::Stitch { .. }) => Some(Work::Stitching { done: 0, total: 1 }),
            // An import that still looks for its scans.
            None => (!self.jobs.is_idle(self.workbench))
                .then_some(Work::Importing { done: 0, total: 0 }),
        }
    }

    fn state(&self) -> Answer {
        let workbench = &*self.workbench;
        let roll = workbench.roll();
        let number = |id: ImageId| roll.frame_number(id);
        let frames = roll
            .images()
            .iter()
            .filter_map(|image| {
                let item = RollItem::Single(image.id);
                Some(FrameState {
                    number: number(image.id)?,
                    file: image.name.clone(),
                    size: (image.width(), image.height()),
                    panorama: roll.panorama_of(image.id).map(|id| id.0),
                    edits: self.edits(item),
                    metadata: workbench.photo_metadata(item),
                })
            })
            .collect();
        let panoramas = roll
            .panoramas()
            .iter()
            .map(|panorama| {
                let id = panorama.id();
                let item = RollItem::Panorama(id);
                PanoramaState {
                    id: id.0,
                    name: roll.panorama_name(id).unwrap_or_default(),
                    frames: panorama
                        .frames()
                        .iter()
                        .filter_map(|id| number(*id))
                        .collect(),
                    stitch: workbench.panorama_state(id).unwrap_or_default(),
                    size: workbench
                        .document
                        .result_of(id)
                        .map(|result| (result.scan.width(), result.scan.height())),
                    edits: self.edits(item),
                    metadata: workbench.photo_metadata(item),
                }
            })
            .collect();
        let shown = workbench.shown_photo().and_then(|photo| match photo {
            RollItem::Panorama(id) => Some(PhotoRef::Panorama(id.0)),
            RollItem::Single(id) => number(id).map(PhotoRef::Frame),
        });
        let message = match workbench.status() {
            _ if workbench.is_busy() => None,
            WorkbenchStatus::Empty => None,
            WorkbenchStatus::Ready(message) | WorkbenchStatus::Failed(message) => {
                Some(message.clone())
            }
        };
        Answer::Reply(RollReply::State(RollState {
            name: roll.name().to_owned(),
            folder_name: roll.folder_name(),
            frames,
            panoramas,
            shown,
            work: self.work(),
            message,
            paused: self.agent.paused,
        }))
    }
}

/// An agent has no current folder that the user would know.
fn absolute(path: &Path) -> Result<(), Refusal> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(Refusal::Invalid(format!(
            "{} is not a full path.",
            path.display()
        )))
    }
}

fn numbers(frames: &[usize]) -> String {
    let list: Vec<String> = frames.iter().map(ToString::to_string).collect();
    format!("frame{} {}", plural(frames.len()), list.join(", "))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use stitch_application::StitchState;
    use stitch_application::{ContactSheet, PhotoView, RollApi, RollService};
    use stitch_domain::{CoreResult, CropSelection, RgbaImage};

    use super::*;
    use crate::fixtures::*;

    /// Keeps the pictures it encodes.
    #[derive(Default)]
    struct Pictures(Mutex<Vec<RgbaImage>>);

    impl PhotoEncoder for Pictures {
        fn encode(&self, picture: &RgbaImage, _: u8) -> CoreResult<Vec<u8>> {
            self.0.lock().unwrap().push(picture.clone());
            Ok(vec![1, 2, 3])
        }
    }

    struct Window {
        repo: Arc<MemoryRepo>,
        workbench: Workbench,
        jobs: Jobs,
        agent: Agent,
        door: AgentDoor,
        pictures: Arc<Pictures>,
        user_works: bool,
        /// How the user answers a question.
        agrees: Option<bool>,
        asked: Vec<Question>,
    }

    /// A window with `count` frames.
    fn window(count: usize) -> Window {
        let repo = repo_with(count);
        let stitching = stitch_service();
        let wake: Wake = Arc::new(|| {});
        let pictures = Arc::new(Pictures::default());
        let (agent, door) = agent_channel(AgentConfig::default(), wake.clone(), pictures.clone());
        let mut workbench = Workbench::new();
        if count > 0 {
            add(&mut workbench, &repo, count);
        }
        Window {
            jobs: Jobs::new(
                RollService::new(repo.clone()),
                stitching,
                wake,
                Arc::new(|| {}),
            ),
            repo,
            workbench,
            agent,
            door,
            pictures,
            user_works: false,
            agrees: None,
            asked: Vec::new(),
        }
    }

    impl Window {
        /// Runs the frames of the window until the call returns.
        fn call(&mut self, request: RollRequest) -> Result<RollReply, Refusal> {
            let Self {
                workbench,
                jobs,
                agent,
                door,
                user_works,
                agrees,
                asked,
                ..
            } = self;
            std::thread::scope(|scope| {
                let call = scope.spawn(|| door.call(request));
                while !call.is_finished() {
                    let mut polled = jobs.poll(workbench);
                    agent.take_news(workbench, jobs, &mut polled);
                    assert!(polled.files_to_replace.is_empty());
                    agent.serve(workbench, jobs, *user_works);
                    if let (Some(question), Some(agreed)) = (agent.question(), *agrees) {
                        asked.push(question.clone());
                        agent.answer(agreed, workbench, jobs);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                call.join().unwrap()
            })
        }

        fn state(&mut self, request: RollRequest) -> RollState {
            match self.call(request).unwrap() {
                RollReply::State(state) => state,
                other => panic!("no state: {other:?}"),
            }
        }

        /// Stitches a panorama. Its flat frames need rough placements.
        fn stitch(&mut self, id: u64) -> RollState {
            let panorama = self.workbench.roll().panorama(PanoramaId(id)).unwrap();
            let frames = panorama.frames().to_vec();
            for frame in frames.into_iter().skip(1) {
                let right = stitch_domain::Homography::translation(30.0, 0.0);
                self.workbench.document.manual.insert(frame, right);
            }
            let state = self.state(RollRequest::Stitch {
                panoramas: vec![id],
            });
            let panorama = state.panoramas.iter().find(|p| p.id == id).unwrap();
            assert_eq!(panorama.stitch, StitchState::Stitched);
            state
        }

        fn view(&mut self, request: ViewRequest) -> PhotoView {
            match self.call(RollRequest::View(request)).unwrap() {
                RollReply::View(view) => *view,
                other => panic!("no view: {other:?}"),
            }
        }

        fn adjust(&mut self, change: EditChange, crop: CropChange) -> Result<RollReply, Refusal> {
            self.call(RollRequest::Adjust {
                photos: vec![PhotoRef::Frame(1), PhotoRef::Frame(2)],
                change,
                straightening: None,
                crop,
            })
        }

        fn straighten(
            &mut self,
            degrees: f32,
            change: EditChange,
            crop: CropChange,
        ) -> Result<RollReply, Refusal> {
            self.call(RollRequest::Adjust {
                photos: vec![PhotoRef::Frame(1), PhotoRef::Frame(2)],
                change,
                straightening: Some(degrees),
                crop,
            })
        }
    }

    const LOOK: RollRequest = RollRequest::State { wait: false };

    fn group(frames: &[usize]) -> RollRequest {
        RollRequest::Group {
            frames: frames.to_vec(),
            panorama: None,
        }
    }

    fn view(photo: PhotoRef) -> ViewRequest {
        ViewRequest {
            photo,
            rendition: Rendition::Edited,
            region: None,
        }
    }

    fn export_to(parent: &str) -> RollRequest {
        RollRequest::Export {
            parent: Some(PathBuf::from(parent)),
            format: SaveFormat::Tiff,
            jpeg_quality: None,
        }
    }

    const HALF: CropSelection = CropSelection {
        left: 0.0,
        top: 0.0,
        right: 0.5,
        bottom: 1.0,
    };

    #[test]
    fn an_import_waits_for_the_scans_and_names_the_roll() {
        let mut window = window(0);
        let folder = "/scans/box 4".to_owned();
        let files = vec!["image-0.png".to_owned(), "image-1.png".to_owned()];
        for name in &files {
            let image = repo_with(2).images.lock().unwrap()[name].clone();
            let mut images = window.repo.images.lock().unwrap();
            images.insert(name.clone(), image);
        }
        window
            .repo
            .folders
            .lock()
            .unwrap()
            .insert(folder.clone(), files);
        let state = window.state(RollRequest::Import {
            paths: vec![folder.into()],
            roll_name: Some("Lisbon".to_owned()),
        });
        assert_eq!(state.name, "Lisbon");
        assert_eq!(state.work, None);
        let frames: Vec<_> = state.frames.iter().map(|f| (f.number, &*f.file)).collect();
        assert_eq!(frames, [(1, "image-0.png"), (2, "image-1.png")]);

        let relative = window.call(RollRequest::Import {
            paths: vec!["scans".into()],
            roll_name: Some("Other".to_owned()),
        });
        assert!(matches!(relative, Err(Refusal::Invalid(_))));
        assert_eq!(window.workbench.roll_name(), "Lisbon");
    }

    #[test]
    fn frames_group_and_separate_by_their_numbers() {
        let mut window = window(4);
        follow(&window);
        let state = window.state(group(&[2, 3]));
        assert_eq!(state.panoramas[0].frames, [2, 3]);
        assert_eq!(state.shown, Some(PhotoRef::Panorama(state.panoramas[0].id)));
        let id = state.panoramas[0].id;
        assert_eq!(state.frames[1].panorama, Some(id));

        let state = window.state(RollRequest::Group {
            frames: vec![4],
            panorama: Some(id),
        });
        assert_eq!(state.panoramas[0].frames, [2, 3, 4]);
        let state = window.state(RollRequest::Ungroup {
            frames: vec![2, 3, 4],
        });
        assert!(state.panoramas.is_empty());

        for frames in [&[0, 1][..], &[1, 5], &[], &[1]] {
            assert!(window.call(group(frames)).is_err(), "{frames:?}");
        }
        assert!(window.workbench.roll().panoramas().is_empty());
    }

    #[test]
    fn frames_leave_the_roll_together_or_not_at_all() {
        let mut window = window(4);
        let remove = |frames: &[usize]| RollRequest::Remove {
            frames: frames.to_vec(),
        };
        assert!(window.call(remove(&[1, 9])).is_err());
        assert_eq!(window.workbench.roll().len(), 4);
        let state = window.state(remove(&[1, 3, 3]));
        let files: Vec<_> = state.frames.iter().map(|f| &*f.file).collect();
        assert_eq!(files, ["image-1.png", "image-3.png"]);
    }

    #[test]
    fn a_stitch_that_finds_no_match_says_so_in_the_state() {
        let mut window = window(4);
        let id = window.state(group(&[1, 2])).panoramas[0].id;
        let early = window.call(RollRequest::View(view(PhotoRef::Panorama(id))));
        assert!(matches!(early, Err(Refusal::Invalid(_))));

        let state = window.state(RollRequest::Stitch { panoramas: vec![] });
        assert_eq!(state.work, None);
        assert!(matches!(state.panoramas[0].stitch, StitchState::Failed(_)));
        assert!(matches!(
            window.call(RollRequest::Stitch { panoramas: vec![9] }),
            Err(Refusal::Core(CoreError::UnknownPanorama(9)))
        ));
    }

    #[test]
    fn an_adjustment_reports_the_values_before_and_after() {
        let mut window = window(2);
        let change = EditChange {
            invert: Some(true),
            exposure: Some(0.5),
            ..EditChange::default()
        };
        let reply = window.adjust(change, CropChange::To(HALF)).unwrap();
        let RollReply::Adjusted(adjusted) = reply else {
            panic!("no adjustments");
        };
        assert_eq!(adjusted.len(), 2);
        assert_eq!(adjusted[0].before, PhotoEdits::default());
        assert!(adjusted[0].after.settings.invert);
        assert_eq!(adjusted[0].after.crop, Some(HALF));

        window
            .adjust(EditChange::default(), CropChange::Remove)
            .unwrap();
        let state = window.state(LOOK);
        assert_eq!(state.frames[1].edits.crop, None);
        assert_eq!(state.frames[1].edits.settings.exposure, 0.5);
    }

    #[test]
    fn a_turned_or_flipped_photo_keeps_the_content_of_its_crop() {
        let mut window = window(2);
        window
            .adjust(EditChange::default(), CropChange::To(HALF))
            .unwrap();
        let crop = |window: &mut Window| window.state(LOOK).frames[0].edits.crop;

        let flip = EditChange {
            flip_horizontal: Some(true),
            ..EditChange::default()
        };
        let right = CropSelection {
            left: 0.5,
            right: 1.0,
            ..HALF
        };
        // The same flip twice is one flip.
        for _ in 0..2 {
            window.adjust(flip.clone(), CropChange::Keep).unwrap();
            assert_eq!(crop(&mut window), Some(right));
        }

        // Turned one by one, so the second turn starts from a turned photo.
        let turn = EditChange {
            quarter_turns: 1,
            ..EditChange::default()
        };
        let bottom = CropSelection {
            left: 0.0,
            top: 0.5,
            right: 1.0,
            bottom: 1.0,
        };
        for expected in [bottom, HALF] {
            window.adjust(turn.clone(), CropChange::Keep).unwrap();
            let crop = crop(&mut window).unwrap();
            let edges = |crop: CropSelection| [crop.left, crop.top, crop.right, crop.bottom];
            let mut pairs = edges(crop).into_iter().zip(edges(expected));
            assert!(pairs.all(|(a, b)| (a - b).abs() < 1e-6), "{crop:?}");
        }
        let settings = window.state(LOOK).frames[0].edits.settings.clone();
        assert_eq!(settings.rotation, 180.0);
        assert!(settings.flip_horizontal && !settings.flip_vertical);
    }

    #[test]
    fn a_crop_given_with_a_rotation_is_in_the_turned_photo() {
        let mut window = window(2);
        let turn = EditChange {
            quarter_turns: 1,
            ..EditChange::default()
        };
        window.adjust(turn, CropChange::To(HALF)).unwrap();
        // The scan is 40×30, so 30×40 after the turn.
        assert_eq!(window.view(view(PhotoRef::Frame(1))).size, (15, 40));
    }

    #[test]
    fn an_agent_gets_the_size_that_the_window_shows() {
        let mut window = window(0);
        let scan = RgbaImage::from_fn(6000, 4000, |_, _| [9, 9, 9, 255]);
        (window.workbench, _) = workbench_with_frame("scan.png", scan);
        // The pixels of the preview are too few for the exact size.
        window.workbench.set_preview_size(1024);
        for crop in [
            CropChange::Keep,
            CropChange::To(CropSelection {
                left: 0.1111,
                top: 0.0777,
                right: 0.6888,
                bottom: 0.8777,
            }),
        ] {
            let request = RollRequest::Adjust {
                photos: vec![PhotoRef::Frame(1)],
                change: EditChange::default(),
                straightening: None,
                crop,
            };
            window.call(request).unwrap();
            let shown = window.workbench.preview().unwrap().size;
            assert_eq!(window.view(view(PhotoRef::Frame(1))).size, shown);
        }
    }

    #[test]
    fn straightening_is_measured_from_the_turned_and_flipped_photo() {
        let mut window = window(2);
        let turn = EditChange {
            quarter_turns: 2,
            flip_horizontal: Some(true),
            ..EditChange::default()
        };
        let rotation = |window: &mut Window| {
            let state = window.state(LOOK);
            state.frames[0].edits.settings.view_rotation()
        };
        window.straighten(1.5, turn, CropChange::Keep).unwrap();
        assert_eq!(rotation(&mut window), 181.5);
        // The same angle again does not add up, and 0 undoes it.
        for (degrees, expected) in [(1.5, 181.5), (-2.0, 178.0), (0.0, 180.0)] {
            window
                .straighten(degrees, EditChange::default(), CropChange::Keep)
                .unwrap();
            assert_eq!(rotation(&mut window), expected);
        }
    }

    #[test]
    fn straightening_turns_the_crop_that_is_there_and_takes_a_new_one() {
        let mut window = window(2);
        let crop = |window: &mut Window| window.state(LOOK).frames[0].edits.crop;
        window
            .adjust(EditChange::default(), CropChange::To(HALF))
            .unwrap();
        window
            .straighten(5.0, EditChange::default(), CropChange::Keep)
            .unwrap();
        let turned = crop(&mut window).unwrap();
        assert!(turned.left > 0.0 && turned.top > 0.0, "{turned:?}");

        window
            .straighten(-5.0, EditChange::default(), CropChange::To(HALF))
            .unwrap();
        let (width, height) = RgbaImage::rotated_dimensions(40, 30, -5.0);
        let size = window.view(view(PhotoRef::Frame(1))).size;
        assert_eq!(size.1, height);
        assert!(size.0.abs_diff(width / 2) <= 1, "{size:?}");
    }

    #[test]
    fn straightening_past_its_range_changes_no_photo() {
        let mut window = window(2);
        for degrees in [45.0, -45.0, f32::NAN] {
            let reply = window.straighten(degrees, EditChange::default(), CropChange::Keep);
            assert!(matches!(reply, Err(Refusal::Invalid(_))), "{degrees}");
        }
        assert_eq!(window.state(LOOK).frames[0].edits, PhotoEdits::default());
        let most = MAX_STRAIGHTENING as f32;
        for degrees in [most, -most] {
            let reply = window.straighten(degrees, EditChange::default(), CropChange::Keep);
            assert!(reply.is_ok(), "{degrees}");
        }
    }

    #[test]
    fn an_impossible_adjustment_changes_no_photo() {
        let mut window = window(2);
        let sliver = CropSelection {
            right: 0.01,
            ..HALF
        };
        let backwards = CropSelection { left: 0.9, ..HALF };
        let bright = EditChange {
            exposure: Some(9.0),
            ..EditChange::default()
        };
        assert!(window.adjust(bright, CropChange::Keep).is_err());
        for crop in [sliver, backwards] {
            let change = EditChange {
                invert: Some(true),
                ..EditChange::default()
            };
            assert!(window.adjust(change, CropChange::To(crop)).is_err());
        }
        let state = window.state(LOOK);
        assert!(state
            .frames
            .iter()
            .all(|frame| frame.edits == PhotoEdits::default()));
    }

    #[test]
    fn a_view_shows_the_asked_rendition_and_its_tones() {
        let mut window = window(2);
        let change = EditChange {
            invert: Some(true),
            ..EditChange::default()
        };
        window.adjust(change, CropChange::To(HALF)).unwrap();
        let photo = PhotoRef::Frame(2);

        // The scan is 40×30 with a red of 1, so 254 after inversion.
        let edited = window.view(view(photo));
        assert_eq!(edited.size, (20, 30));
        assert!(edited.histogram[0].last() > Some(&0.0));
        let (dark, bright) = edited.tone_range[0];
        assert!(dark >= 253.0 / 255.0 && bright >= dark, "{dark} {bright}");
        let uncropped = window.view(ViewRequest {
            rendition: Rendition::Uncropped,
            ..view(photo)
        });
        assert_eq!(uncropped.size, (40, 30));
        let original = window.view(ViewRequest {
            rendition: Rendition::Original,
            region: Some(HALF),
            ..view(photo)
        });
        assert_eq!(original.size, (20, 30));
        assert!(original.histogram[0].first() > Some(&0.0));

        let pictures = window.pictures.0.lock().unwrap();
        let shown: Vec<_> = pictures.iter().map(|p| p.pixel(5, 5)[0]).collect();
        assert_eq!(shown, [254, 254, 1]);
    }

    #[test]
    fn a_changed_setting_applies_to_the_next_call() {
        let mut window = window(3);
        let request = || view(PhotoRef::Frame(1));
        assert_eq!(window.view(request()).picture.size, (40, 30));
        window.agent.configure(AgentConfig {
            picture_size: 20,
            histogram_steps: 4,
            sheet_frames: 2,
            ..AgentConfig::default()
        });
        let view = window.view(request());
        assert_eq!(view.picture.size, (20, 15));
        assert_eq!(view.histogram[0].len(), 4);
        let sheet = window.call(RollRequest::ContactSheet { frames: vec![] });
        assert!(matches!(sheet, Err(Refusal::Invalid(_))));
    }

    #[test]
    fn a_contact_sheet_lists_the_frames_row_by_row() {
        let mut window = window(8);
        let mut sheet = |frames: &[usize]| {
            window.call(RollRequest::ContactSheet {
                frames: frames.to_vec(),
            })
        };
        let rows = |reply| match reply {
            Ok(RollReply::ContactSheet(ContactSheet { rows, .. })) => rows,
            other => panic!("no sheet: {other:?}"),
        };
        assert_eq!(rows(sheet(&[])), [vec![1, 2, 3, 4, 5, 6], vec![7, 8]]);
        assert_eq!(rows(sheet(&[7, 2])), [[7, 2]]);
        assert!(sheet(&[9]).is_err());
    }

    #[test]
    fn a_paused_agent_can_look_but_not_change() {
        let mut window = window(2);
        window.agent.set_paused(true);
        assert_eq!(window.agent.activity(), Activity::Paused);
        assert!(window.state(LOOK).paused);
        window.view(view(PhotoRef::Frame(1)));
        assert_eq!(window.call(group(&[1, 2])), Err(Refusal::Paused));
        assert_eq!(
            window.adjust(EditChange::default(), CropChange::Keep),
            Err(Refusal::Paused)
        );
        window.agent.set_paused(false);
        assert!(window.call(group(&[1, 2])).is_ok());

        window.agent.configure(AgentConfig {
            allowed: false,
            ..AgentConfig::default()
        });
        assert_eq!(window.call(LOOK), Err(Refusal::NotAllowed));
    }

    fn follow(window: &Window) {
        window.agent.configure(AgentConfig {
            follow: true,
            ..AgentConfig::default()
        });
    }

    #[test]
    fn the_canvas_follows_only_if_the_user_wants_and_does_not_work() {
        let mut window = window(4);
        let start = window.state(LOOK).shown;
        window.view(view(PhotoRef::Frame(3)));
        assert_eq!(window.state(LOOK).shown, start);

        follow(&window);
        window.view(view(PhotoRef::Frame(3)));
        assert_eq!(window.state(LOOK).shown, Some(PhotoRef::Frame(3)));
        let id = window.state(group(&[1, 2])).panoramas[0].id;
        assert_eq!(window.stitch(id).shown, Some(PhotoRef::Panorama(id)));

        window.user_works = true;
        window.view(view(PhotoRef::Frame(1)));
        assert_eq!(window.state(LOOK).shown, Some(PhotoRef::Panorama(id)));
    }

    #[test]
    fn agents_work_on_other_photos_while_the_user_looks_at_a_frame() {
        let mut window = window(5);
        let shown = window.workbench.roll().images()[4].id;
        window.workbench.select_image(shown).unwrap();

        let id = window.state(group(&[1, 2])).panoramas[0].id;
        window.stitch(id);
        let invert = EditChange {
            invert: Some(true),
            ..EditChange::default()
        };
        window.adjust(invert, CropChange::Keep).unwrap();
        window.view(view(PhotoRef::Panorama(id)));
        window.state(RollRequest::Remove { frames: vec![3] });
        let new = "/scans/new.png";
        let mut images = window.repo.images.lock().unwrap();
        let scan = images["image-0.png"].clone();
        images.insert(new.to_owned(), scan);
        drop(images);
        let state = window.state(RollRequest::Import {
            paths: vec![new.into()],
            roll_name: None,
        });
        assert_eq!(state.frames.len(), 5);

        let photo = RollItem::Single(shown);
        assert_eq!(window.workbench.shown_photo(), Some(photo));
        assert_eq!(window.workbench.active_panorama(), None);
        assert!(!window.workbench.current_edits().invert);
    }

    #[test]
    fn agents_work_on_other_photos_while_the_user_looks_at_a_panorama() {
        let mut window = window(6);
        let ids: Vec<_> = window
            .workbench
            .roll()
            .images()
            .iter()
            .map(|i| i.id)
            .collect();
        let own = window.workbench.group_frames(&ids[..2]).unwrap();
        // Before and after it is stitched.
        for stitched in [false, true] {
            if stitched {
                window.stitch(own.0);
            }
            window.workbench.select_panorama(own).unwrap();
            let photo = Some(RollItem::Panorama(own));
            window.state(group(&[3, 4]));
            assert_eq!(window.workbench.shown_photo(), photo);
            window.state(RollRequest::Ungroup { frames: vec![3, 4] });
            window.state(RollRequest::Remove { frames: vec![5] });
            assert_eq!(window.workbench.shown_photo(), photo);
        }
        let other = window.state(group(&[3, 4])).panoramas[1].id;
        window.stitch(other);
        assert_eq!(
            window.workbench.shown_photo(),
            Some(RollItem::Panorama(own))
        );
    }

    #[test]
    fn an_old_message_is_not_the_result_of_the_work_that_runs() {
        let mut window = window(2);
        assert!(window.state(LOOK).message.is_some());
        window.workbench.begin_stitch().unwrap();
        let state = window.state(LOOK);
        assert!(state.work.is_some());
        assert_eq!(state.message, None);
        window.workbench.fail_stitch("stopped");
        assert!(window.state(LOOK).message.is_some());
    }

    #[test]
    fn a_stitch_of_an_agent_does_not_replace_a_frame_of_that_panorama() {
        let mut window = window(3);
        let shown = window.workbench.roll().images()[0].id;
        window.workbench.select_image(shown).unwrap();
        let id = window.state(group(&[1, 2])).panoramas[0].id;
        // The commands of the user work on the panorama of the frame.
        assert_eq!(window.workbench.active_panorama(), Some(PanoramaId(id)));
        window.stitch(id);
        let photo = RollItem::Single(shown);
        assert_eq!(window.workbench.shown_photo(), Some(photo));

        // The stitch of the user still shows its result.
        let Window {
            workbench,
            jobs,
            agent,
            ..
        } = &mut window;
        jobs.stitch(workbench);
        while !jobs.is_idle(workbench) {
            jobs.poll(workbench);
            agent.serve(workbench, jobs, false);
            std::thread::sleep(Duration::from_millis(1));
        }
        let active = workbench.active_panorama().map(RollItem::Panorama);
        assert!(active.is_some());
        assert_eq!(workbench.shown_photo(), active);
    }

    #[test]
    fn the_canvas_moves_on_when_an_agent_removes_its_photo() {
        let mut window = window(3);
        let ids: Vec<_> = window
            .workbench
            .roll()
            .images()
            .iter()
            .map(|i| i.id)
            .collect();
        window.workbench.select_image(ids[1]).unwrap();
        window.state(RollRequest::Remove { frames: vec![2] });
        let first = RollItem::Single(ids[0]);
        assert_eq!(window.workbench.shown_photo(), Some(first));
    }

    #[test]
    fn the_user_decides_if_a_new_roll_replaces_the_open_one() {
        let mut window = window(2);
        let request = || RollRequest::NewRoll {
            name: Some("Porto".to_owned()),
        };
        window.agrees = Some(false);
        assert_eq!(window.state(request()).frames.len(), 2);
        window.agrees = Some(true);
        let state = window.state(request());
        assert_eq!((state.frames.len(), &*state.name), (0, "Porto"));
        assert_eq!(window.asked, [Question::NewRoll, Question::NewRoll]);
        // An empty roll has nothing to lose.
        window.state(request());
        assert_eq!(window.asked.len(), 2);
    }

    #[test]
    fn the_user_decides_before_an_export_replaces_files() {
        let mut window = window(2);
        let saved = |window: &Window| window.repo.saved.lock().unwrap().len();
        window.state(export_to("/exports"));
        assert_eq!(saved(&window), 2);
        assert!(window.asked.is_empty());

        window.agrees = Some(false);
        window.state(export_to("/exports"));
        assert_eq!(saved(&window), 2);
        window.agrees = Some(true);
        window.state(export_to("/exports"));
        assert_eq!(saved(&window), 4);
        assert!(matches!(&window.asked[..], [Question::Replace(files), _] if files.len() == 2));
    }

    #[test]
    fn an_export_is_refused_until_the_user_leaves_crop_mode() {
        let mut window = window(2);
        window.workbench.begin_crop();
        turn_to(&mut window.workbench, 90.0);
        assert_eq!(window.call(export_to("/exports")), Err(Refusal::Cropping));
        assert!(window.repo.saved.lock().unwrap().is_empty());
        assert!(window.workbench.is_cropping());

        window.workbench.leave_crop();
        window.state(export_to("/exports"));
        assert_eq!(window.repo.saved.lock().unwrap().len(), 2);
    }

    #[test]
    fn crop_mode_that_opens_before_the_answer_stops_the_export() {
        let mut window = window(2);
        let saved = |window: &Window| window.repo.saved.lock().unwrap().len();
        window.agent.configure(AgentConfig {
            work_time: Duration::ZERO,
            ..AgentConfig::default()
        });
        window.agrees = Some(true);
        window.state(export_to("/exports"));
        while saved(&window) < 2 || !window.jobs.is_idle(&window.workbench) {
            window.state(LOOK);
        }
        window.agrees = None;
        window.state(export_to("/exports"));
        while window.agent.question().is_none() {
            window.state(LOOK);
        }

        window.workbench.begin_crop();
        turn_to(&mut window.workbench, 90.0);
        window.agrees = Some(true);
        window.state(LOOK);
        window.state(LOOK);
        assert!(matches!(window.asked[..], [Question::Replace(_)]));
        assert!(window.jobs.is_idle(&window.workbench));
        assert_eq!(saved(&window), 2);

        window.workbench.cancel_crop();
        window.state(export_to("/exports"));
        while window.asked.len() < 2 || !window.jobs.is_idle(&window.workbench) {
            window.state(LOOK);
        }
        assert_eq!(saved(&window), 4);
    }

    #[test]
    fn a_change_is_refused_while_a_question_is_open() {
        let mut window = window(2);
        window.agent.configure(AgentConfig {
            work_time: Duration::ZERO,
            ..AgentConfig::default()
        });
        let state = window.state(RollRequest::NewRoll { name: None });
        assert_eq!(state.work, Some(Work::WaitingForUser));
        assert_eq!(
            window.call(group(&[1, 2])),
            Err(Refusal::Core(CoreError::Busy))
        );
    }

    #[test]
    fn a_call_that_gave_up_changes_nothing_later() {
        let mut window = window(2);
        window.agent.configure(AgentConfig {
            answer_time: Duration::from_millis(5),
            ..AgentConfig::default()
        });
        assert_eq!(window.door.call(group(&[1, 2])), Err(Refusal::NoAnswer));
        window
            .agent
            .serve(&mut window.workbench, &mut window.jobs, true);
        assert!(window.workbench.roll().panoramas().is_empty());

        let Window { door, agent, .. } = window;
        drop(agent);
        assert_eq!(door.call(LOOK), Err(Refusal::Closed));
    }

    #[test]
    fn metadata_goes_to_the_named_photos_only() {
        let mut window = window(2);
        let state = window.state(RollRequest::Describe {
            photos: vec![PhotoRef::Frame(2)],
            change: MetadataChange {
                film: Some("Portra 400".to_owned()),
                ..MetadataChange::default()
            },
        });
        assert!(state.frames[0].metadata.film.is_empty());
        assert_eq!(state.frames[1].metadata.film, "Portra 400");
        assert!(matches!(window.agent.activity(), Activity::Working(_)));
        assert_eq!(window.agent.actions().count(), 1);
    }
}
