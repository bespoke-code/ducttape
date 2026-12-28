//! Plays random actions on the workbench and checks after each one that the
//! roll, the canvas, crop mode and undo still fit together. The actions come
//! from fixed seeds, so a failure happens again. It prints what led to it.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use stitch_application::RollService;
use stitch_domain::edit::Flip;
use stitch_domain::{
    CoreError, CoreResult, CropHandle, Homography, ImageId, LoadedFrame, PanoramaId, PhotoMetadata,
    RgbaImage, Roll, RollItem, StitchOptions, StitchResult, TonePoint, MAX_PANORAMA_FRAMES,
};

use crate::document::{references, Document};
use crate::fixtures::*;
use crate::*;

const ROLLS: u64 = 60;
const ACTIONS: usize = 250;
/// Actions that are printed when a check fails.
const PRINTED_ACTIONS: usize = 25;

/// The SplitMix64 generator.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    fn flag(&mut self) -> bool {
        self.below(2) == 0
    }

    fn pick<T: Clone>(&mut self, values: &[T]) -> T {
        values[self.below(values.len())].clone()
    }

    fn fraction(&mut self) -> f32 {
        self.pick(&[0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0])
    }

    fn point(&mut self) -> (f32, f32) {
        (self.fraction(), self.fraction())
    }

    /// Mostly a frame of the roll, sometimes one that is gone or never was.
    fn frame(&mut self, roll: &Roll) -> ImageId {
        match roll.images() {
            [] => ImageId(1),
            _ if self.below(20) == 0 => self.pick(&[ImageId(1), ImageId(9999)]),
            frames => frames[self.below(frames.len())].id,
        }
    }

    /// None to four frames, or most of the roll. Some can be there twice.
    fn frames(&mut self, roll: &Roll) -> Vec<ImageId> {
        let count = if self.below(10) == 0 {
            roll.len()
        } else {
            self.below(5)
        };
        (0..count).map(|_| self.frame(roll)).collect()
    }

    fn panorama(&mut self, roll: &Roll) -> PanoramaId {
        match roll.panoramas() {
            [] => PanoramaId(1),
            _ if self.below(20) == 0 => self.pick(&[PanoramaId(1), PanoramaId(9999)]),
            panoramas => panoramas[self.below(panoramas.len())].id(),
        }
    }

    fn photo(&mut self, roll: &Roll) -> RollItem {
        if self.flag() {
            self.frame(roll).into()
        } else {
            self.panorama(roll).into()
        }
    }

    fn action(&mut self, workbench: &Workbench) -> Action {
        let roll = workbench.roll();
        // One more than the last arm, so that each one gets its turn.
        match self.below(37) {
            0 | 1 => Action::BeginImport,
            2..=5 => Action::NextOfImport {
                loads: self.below(5) > 0,
            },
            6 => Action::FinishImport {
                cancelled: self.flag(),
            },
            7 | 8 => Action::Group(self.frames(roll)),
            9 => Action::AddToPanorama(self.frames(roll), self.panorama(roll)),
            10 => Action::MakeSingle(self.frames(roll)),
            11 => Action::Ungroup(self.panorama(roll)),
            12 => Action::Remove(self.frames(roll)),
            13 => Action::MoveSingles(self.frames(roll), self.flag().then(|| self.photo(roll))),
            14 => Action::MovePanorama(self.panorama(roll), self.flag().then(|| self.photo(roll))),
            15 => Action::RenamePanorama(self.panorama(roll), self.pick(&["", "Lake"])),
            16 => Action::RenameRoll(self.pick(&["", "Roll 12", "Roll 13"])),
            17 | 18 => Action::Show(self.photo(roll)),
            19 => match self.below(6) {
                0 => Action::NewRoll,
                1 => Action::HoldCanvas(self.flag()),
                2 => Action::ShowEdits(self.flag()),
                3 => Action::UpdateOptions {
                    normalize_colors: self.flag(),
                },
                4 => Action::ReportError,
                _ => Action::AcknowledgeError,
            },
            20 => Action::Expose(
                self.photo(roll),
                self.pick(&[0.0, 0.5, -1.0, f32::INFINITY]),
            ),
            21 | 22 => Action::Rotate(
                self.photo(roll),
                self.pick(&[0.0, 3.5, 90.0, 180.0, -90.0, 725.0, f32::INFINITY]),
            ),
            23 => Action::Flip(self.pick(&[Flip::Horizontal, Flip::Vertical])),
            24 => Action::PickTone(self.point()),
            25 => Action::ApplyToAll,
            26 => Action::Describe(self.photo(roll), self.pick(&["", "Pentax 67", "Leica M6"])),
            27 | 28 => Action::BeginStitch(self.panorama(roll)),
            29 | 30 => Action::FinishStitch {
                size: self.pick(&[(8, 8), (30, 12)]),
            },
            31 => Action::FailStitch,
            32 => Action::Place(self.frame(roll), self.pick(&[0.0, 12.5, f32::NAN])),
            33 => match self.below(4) {
                0 | 1 => Action::BeginCrop,
                2 => Action::FinishCrop,
                _ => Action::CancelCrop,
            },
            34 => Action::DragCrop(
                self.pick(&[CropHandle::New, CropHandle::Move, CropHandle::SouthEast]),
                self.point(),
                self.point(),
            ),
            35 => Action::Undo,
            36 => Action::Redo,
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Debug)]
enum Action {
    BeginImport,
    NextOfImport { loads: bool },
    FinishImport { cancelled: bool },
    Group(Vec<ImageId>),
    AddToPanorama(Vec<ImageId>, PanoramaId),
    MakeSingle(Vec<ImageId>),
    Ungroup(PanoramaId),
    Remove(Vec<ImageId>),
    MoveSingles(Vec<ImageId>, Option<RollItem>),
    MovePanorama(PanoramaId, Option<RollItem>),
    RenamePanorama(PanoramaId, &'static str),
    RenameRoll(&'static str),
    Show(RollItem),
    NewRoll,
    HoldCanvas(bool),
    ShowEdits(bool),
    UpdateOptions { normalize_colors: bool },
    ReportError,
    AcknowledgeError,
    Expose(RollItem, f32),
    Rotate(RollItem, f32),
    Flip(Flip),
    PickTone((f32, f32)),
    ApplyToAll,
    Describe(RollItem, &'static str),
    BeginStitch(PanoramaId),
    FinishStitch { size: (u32, u32) },
    FailStitch,
    Place(ImageId, f32),
    BeginCrop,
    FinishCrop,
    CancelCrop,
    DragCrop(CropHandle, (f32, f32), (f32, f32)),
    Undo,
    Redo,
}

impl Action {
    fn run(self, workbench: &mut Workbench, scan: &LoadedFrame) -> CoreResult<()> {
        match self {
            Self::BeginImport => workbench.begin_import(3)?,
            Self::NextOfImport { loads } => {
                let more = matches!(workbench.running(), Some(Running::Import(import))
                    if import.done() < import.total);
                match (more, loads) {
                    (true, true) => {
                        workbench.add_loaded_frame(scan.clone());
                    }
                    (true, false) => workbench.skip_frame("missing.png", &CoreError::EmptyRoll),
                    (false, _) => {}
                }
            }
            Self::FinishImport { cancelled } => workbench.finish_import(cancelled),
            Self::Group(frames) => drop(workbench.group_frames(&frames)?),
            Self::AddToPanorama(frames, id) => workbench.add_to_panorama(&frames, id)?,
            Self::MakeSingle(frames) => workbench.make_single(&frames)?,
            Self::Ungroup(id) => workbench.ungroup(id)?,
            Self::Remove(frames) => workbench.remove_frames(&frames)?,
            Self::MoveSingles(frames, before) => workbench.move_singles(&frames, before)?,
            Self::MovePanorama(id, before) => workbench.move_panorama(id, before)?,
            Self::RenamePanorama(id, name) => workbench.rename_panorama(id, name),
            Self::RenameRoll(name) => workbench.rename_roll(name),
            Self::Show(RollItem::Panorama(id)) => workbench.select_panorama(id)?,
            Self::Show(RollItem::Single(id)) => workbench.select_image(id)?,
            Self::NewRoll => workbench.clear(),
            Self::HoldCanvas(held) => workbench.hold_canvas(held),
            Self::ShowEdits(show) => workbench.set_show_edits(show),
            Self::UpdateOptions { normalize_colors } => workbench.update_options(StitchOptions {
                normalize_colors,
                ..StitchOptions::default()
            }),
            Self::ReportError => workbench.report_error("The disk is full."),
            Self::AcknowledgeError => workbench.acknowledge_error(),
            Self::Expose(photo, exposure) => {
                let mut edits = workbench.photo_edits(photo);
                edits.exposure = exposure;
                workbench.update_photo_edits(photo, edits);
            }
            Self::Rotate(photo, rotation) => {
                let mut edits = workbench.photo_edits(photo);
                edits.rotation = rotation;
                workbench.update_photo_edits(photo, edits);
            }
            Self::Flip(way) => flip(workbench, way),
            Self::PickTone((x, y)) => {
                workbench.pick_film_base(x, y);
                workbench.pick_tone_point(TonePoint::Black, x, y);
            }
            Self::ApplyToAll => {
                workbench.apply_edits_to_all(workbench.current_edits());
                workbench.apply_metadata_to_all(workbench.current_metadata());
            }
            Self::Describe(photo, camera) => workbench.update_photo_metadata(
                photo,
                PhotoMetadata {
                    camera: camera.to_owned(),
                    ..PhotoMetadata::default()
                },
            ),
            Self::BeginStitch(id) => drop(workbench.begin_stitch_panorama(id)?),
            Self::FinishStitch { size: (w, h) } => workbench.finish_stitch(StitchResult {
                image: Arc::new(RgbaImage::from_fn(w, h, |_, _| [10, 20, 30, 255])),
                ..small_panorama()
            }),
            Self::FailStitch => workbench.fail_stitch("no overlap"),
            Self::Place(id, x) => {
                workbench.set_manual_placement(id, Homography::translation(x.into(), 4.0));
            }
            Self::BeginCrop => workbench.begin_crop(),
            Self::FinishCrop => workbench.finish_crop(),
            Self::CancelCrop => workbench.cancel_crop(),
            Self::DragCrop(handle, from, to) => {
                workbench.begin_crop_drag(handle, from);
                workbench.drag_crop(to, (0.1, 0.1));
                workbench.end_crop_drag();
            }
            Self::Undo => workbench.undo(),
            Self::Redo => workbench.redo(),
        }
        Ok(())
    }
}

/// Prints the last actions when a check fails.
struct Trail {
    seed: u64,
    actions: Vec<Action>,
}

impl Drop for Trail {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let first = self.actions.len().saturating_sub(PRINTED_ACTIONS);
            eprintln!("Seed {}, action {}:", self.seed, self.actions.len());
            for action in &self.actions[first..] {
                eprintln!("  {action:?}");
            }
        }
    }
}

/// Every frame is in the list once, and nothing belongs to a photo that is
/// gone.
fn check_document(document: &Document) {
    let roll = &document.roll;
    let mut listed = roll.list().singles();
    for panorama in roll.panoramas() {
        assert!((2..=MAX_PANORAMA_FRAMES).contains(&panorama.frames().len()));
        listed.extend(panorama.frames());
    }
    listed.sort_unstable();
    let frames: Vec<ImageId> = roll.images().iter().map(|image| image.id).collect();
    assert_eq!(listed, frames, "the list has every frame once");

    assert!(document.photos.keys().all(|photo| roll.has(*photo)));
    assert!(frames
        .iter()
        .all(|id| document.photos.contains_key(&(*id).into())));
    for photo in document.photos.values() {
        assert_eq!(photo.edits, photo.edits.clone().sanitized());
    }
    for (id, stitch) in &document.stitches {
        assert!(roll.panorama(*id).is_some());
        if stitch.state == StitchState::Stitched {
            assert!(stitch.result.is_some());
        }
    }
    let references = references(roll);
    for (frame, placement) in &document.manual {
        let reference = references.get(frame);
        assert!(reference.is_some_and(|reference| reference != frame));
        assert!(placement.is_finite());
    }
}

fn check(workbench: &Workbench) {
    let document = &workbench.document;
    check_document(document);
    let roll = workbench.roll();
    match workbench.shown_photo() {
        Some(photo) => assert!(roll.has(photo), "the canvas shows a photo of the roll"),
        None => assert!(roll.is_empty(), "the canvas shows a photo of a roll"),
    }

    let stitching: Vec<PanoramaId> = document
        .stitches
        .iter()
        .filter(|(_, stitch)| stitch.state == StitchState::Stitching)
        .map(|(id, _)| *id)
        .collect();
    match workbench.running() {
        Some(Running::Stitch { panorama, .. }) => assert_eq!(stitching, [*panorama]),
        _ => assert!(stitching.is_empty(), "only running work stitches"),
    }

    assert_eq!(workbench.preview().is_some(), workbench.has_preview());
    assert_eq!(workbench.histogram().is_some(), workbench.has_preview());
    if let Some(preview) = workbench.preview() {
        assert!(preview.size.0 > 0 && preview.size.1 > 0);
    }
    if workbench.is_cropping() {
        assert!(workbench.crop_preview().is_some());
    }
    if let Some(crop) = workbench.crop_selection() {
        // One from an empty corner has no size after a turn.
        let inside = |from: f32, to: f32| from >= 0.0 && from <= to && to <= 1.0;
        assert!(inside(crop.left, crop.right), "{crop:?}");
        assert!(inside(crop.top, crop.bottom), "{crop:?}");
    }
    assert!(workbench.unexported_photos() <= roll.list().items().len());
    let view = workbench.roll_view();
    assert_eq!(view.panoramas.len(), roll.panoramas().len());
}

/// Undo goes back to `before`, and redo returns to the roll as it is.
fn check_step(workbench: &Workbench, before: &Document) {
    let mut other = workbench.clone();
    other.acknowledge_error();
    other.undo();
    assert!(other.document.same_content(before), "undo goes one back");
    check(&other);
    other.redo();
    assert!(other.document.same_content(&workbench.document));
    check(&other);
}

/// Goes back as far as undo goes, and forth again.
fn check_history(mut workbench: Workbench) {
    workbench.finish_import(false);
    workbench.fail_stitch("stopped");
    workbench.finish_crop();
    workbench.acknowledge_error();
    workbench.settle();
    while workbench.can_redo() {
        workbench.redo();
    }
    let last = workbench.document.clone();
    while workbench.can_undo() {
        workbench.undo();
        check(&workbench);
    }
    while workbench.can_redo() {
        workbench.redo();
        check(&workbench);
    }
    assert!(workbench.document.same_content(&last));
}

fn loaded_scan() -> LoadedFrame {
    let loaded = Mutex::new(None);
    RollService::new(repo_with(1)).load_frames(
        &["image-0.png".into()],
        &AtomicBool::new(false),
        &|_, frame| *loaded.lock().unwrap() = Some(frame.unwrap()),
    );
    loaded.into_inner().unwrap().unwrap()
}

#[test]
fn random_actions_never_break_the_roll() {
    let scan = loaded_scan();
    for seed in 0..ROLLS {
        let mut random = Random(seed);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo_with(6), 6);
        workbench.settle();
        let mut trail = Trail {
            seed,
            actions: Vec::new(),
        };
        for _ in 0..ACTIONS {
            let action = random.action(&workbench);
            trail.actions.push(action.clone());
            let goes_through_history = matches!(action, Action::Undo | Action::Redo);
            let was_free = !workbench.is_busy() && !workbench.is_cropping();
            let before = workbench.document.clone();
            if action.run(&mut workbench, &scan).is_err() {
                assert!(
                    workbench.document.same_content(&before),
                    "a refused action changes nothing"
                );
            }
            if let Some(Running::Stitch { panorama, .. }) = workbench.running() {
                let frames = |roll: &Roll| roll.panorama(*panorama).map(|it| it.frames().to_vec());
                let now = frames(workbench.roll());
                assert!(now.is_some() && now == frames(&before.roll));
            }
            // As the window does in every frame.
            workbench.follow_crop();
            check(&workbench);
            let stepped = workbench.settle();
            if stepped && was_free && !goes_through_history {
                check_step(&workbench, &before);
            }
        }
        check_history(workbench);
    }
}
