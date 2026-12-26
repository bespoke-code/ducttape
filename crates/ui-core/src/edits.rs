//! Edits of frames and panoramas.

use stitch_domain::{
    nearest_quarter_turn, normalized_rotation, Crop, CropDrag, CropHandle, CropSelection,
    EditSettings, Homography, ImageId, Orientation, RollItem,
};

use crate::document::references;
use crate::workbench::{plural, Workbench};

/// A frame, its reference frame and its rough placement relative to it.
type RoughMatch = (ImageId, ImageId, Homography);

/// Crop mode on one photo: the selection, and what Cancel puts back.
#[derive(Clone, Debug)]
pub(crate) struct CropSession {
    photo: RollItem,
    photo_size: Option<(u32, u32)>,
    /// The edits when crop mode opened.
    opened: EditSettings,
    selection: Option<Crop>,
    /// The drag that goes on, and the selection before it.
    drag: Option<(CropDrag, Option<Crop>)>,
    /// Rough placements that fit only the opening rotation.
    placements: Vec<RoughMatch>,
}

impl Workbench {
    pub fn set_monochrome(&mut self, frames: &[ImageId], monochrome: bool) {
        for id in frames {
            let mut settings = self.photo_edits(*id);
            settings.monochrome = monochrome;
            self.update_photo_edits(*id, settings);
        }
    }

    /// The edits of a photo, on the canvas or not.
    pub fn photo_edits(&self, photo: impl Into<RollItem>) -> EditSettings {
        self.document.photo(photo.into()).edits
    }

    pub fn current_edits(&self) -> EditSettings {
        self.shown_photo()
            .map(|photo| self.photo_edits(photo))
            .unwrap_or_default()
    }

    pub fn show_edits(&self) -> bool {
        self.show_edits
    }

    pub fn set_show_edits(&mut self, show: bool) {
        if self.show_edits != show {
            self.show_edits = show;
            self.bump_revision();
        }
    }

    /// Changes the edits of a photo, on the canvas or not. A turn in crop
    /// mode without a selection selects the whole photo, so the crop has no
    /// empty corners.
    pub fn update_photo_edits(&mut self, photo: impl Into<RollItem>, settings: EditSettings) {
        let photo = photo.into();
        let settings = settings.sanitized();
        let before = self.photo_edits(photo).orientation();
        let session = self.crop_session.as_mut();
        if let Some(session) = session.filter(|session| session.photo == photo) {
            if before != settings.orientation() {
                session.drag = None;
            }
            if before.rotation != settings.rotation {
                // Level, because a straightened photo has the empty corners.
                let level = Orientation {
                    rotation: normalized_rotation(nearest_quarter_turn(before.rotation)),
                    ..before
                };
                let whole = Crop::new(CropSelection::FULL, level);
                session.selection.get_or_insert(whole);
            }
        }
        self.store_edits(photo, settings);
    }

    fn store_edits(&mut self, photo: RollItem, settings: EditSettings) {
        let now = self.document.photo(photo);
        if !self.document.roll.has(photo) || now.edits == settings {
            return;
        }
        let edits = &mut self.document.photos.entry(photo).or_insert(now).edits;
        let rotation = settings.rotation;
        let before = std::mem::replace(edits, settings).rotation;
        if let RollItem::Single(id) = photo {
            if before != rotation {
                self.turn_placements(id, before, rotation);
            }
        }
        self.bump_revision();
    }

    /// Drops the rough placements that the rotation of frame `id` made stale.
    /// Crop mode keeps those of the opening rotation and puts them back when
    /// the frame returns to it.
    fn turn_placements(&mut self, id: ImageId, before: f32, after: f32) {
        let references = references(&self.document.roll);
        let stale: Vec<RoughMatch> = self
            .document
            .manual
            .extract_if(|frame, _| *frame == id || references.get(frame) == Some(&id))
            .filter_map(|(frame, placement)| Some((frame, *references.get(&frame)?, placement)))
            .collect();
        let Some(session) = &mut self.crop_session else {
            return;
        };
        if session.photo != RollItem::Single(id) {
            session
                .placements
                .retain(|(frame, reference, _)| *frame != id && *reference != id);
        } else if before == session.opened.rotation {
            session.placements = stale;
        } else if after == session.opened.rotation {
            for (frame, reference, placement) in std::mem::take(&mut session.placements) {
                if references.get(&frame) == Some(&reference) {
                    self.document.manual.insert(frame, placement);
                }
            }
        }
    }

    /// Full pixel size of a photo before the rotation.
    pub(crate) fn photo_size(&self, photo: RollItem) -> Option<(u32, u32)> {
        self.scan_of(photo)
            .map(|scan| (scan.width(), scan.height()))
    }

    pub fn is_cropping(&self) -> bool {
        self.crop_session.is_some()
    }

    /// True while the crop tool holds a selection that Done would apply.
    pub(crate) fn has_open_crop(&self, photo: RollItem) -> bool {
        self.crop_session.as_ref().is_some_and(|session| {
            session.photo == photo && session.selection != self.photo_edits(photo).crop
        })
    }

    /// Opens crop mode on the shown photo, if there is one.
    pub fn begin_crop(&mut self) {
        let photo = self.shown_photo().filter(|_| self.can_edit());
        self.crop_session = photo.map(|photo| {
            let opened = self.photo_edits(photo);
            CropSession {
                photo,
                photo_size: self.photo_size(photo),
                selection: opened.crop,
                drag: None,
                opened,
                placements: Vec::new(),
            }
        });
    }

    /// Closes crop mode and puts back the crop, rotation, flips and rough
    /// placements the photo had when it opened. Tones and colors stay.
    pub fn cancel_crop(&mut self) {
        let Some(session) = &self.crop_session else {
            return;
        };
        let photo = session.photo;
        let mut edits = self.photo_edits(photo).with_geometry_of(&session.opened);
        // A panorama stitched again has other pixels than the crop.
        let size = self.photo_size(photo);
        if size.is_some() && size != session.photo_size {
            edits.crop = None;
        }
        self.store_edits(photo, edits);
        self.crop_session = None;
    }

    /// Closes crop mode and crops the photo to the selection. One that is too
    /// small keeps the crop the photo had.
    pub fn finish_crop(&mut self) {
        let Some(session) = self.crop_session.take() else {
            return;
        };
        let mut edits = self.photo_edits(session.photo);
        let crop = session.selection.zip(self.photo_size(session.photo));
        if let Some((crop, size)) = crop {
            if crop.is_usable(size, edits.orientation()) {
                edits.crop = Some(crop);
                self.update_photo_edits(session.photo, edits);
            }
        }
    }

    /// Closes crop mode without its selection. The photo keeps its turns.
    pub fn leave_crop(&mut self) {
        self.crop_session = None;
    }

    /// Keeps crop mode on the shown photo. When another photo came to the
    /// canvas, the first one keeps its turns and loses only the selection;
    /// without a photo, crop mode closes. Returns true when that happened.
    pub fn follow_crop(&mut self) -> bool {
        let Some(session) = &self.crop_session else {
            return false;
        };
        if self.can_edit() && self.shown_photo() == Some(session.photo) {
            return false;
        }
        self.leave_crop();
        self.begin_crop();
        true
    }

    pub fn update_current_edits(&mut self, settings: EditSettings) {
        if let Some(photo) = self.shown_photo() {
            self.update_photo_edits(photo, settings);
        }
    }

    /// Copies the given adjustments to every frame for batch work.
    ///
    /// Each target keeps its own crop and rotation, because both belong to
    /// what the photo shows. Stitched panoramas receive the same tone and
    /// color settings.
    pub fn apply_edits_to_all(&mut self, settings: EditSettings) {
        let settings = settings.sanitized();
        if self
            .document
            .change_all(|photo| photo.edits = settings.clone().with_geometry_of(&photo.edits))
        {
            self.bump_revision();
            let stitches = self.document.stitches.values();
            let panoramas = match stitches.filter(|stitch| stitch.result.is_some()).count() {
                0 => String::new(),
                1 => " and 1 panorama".to_owned(),
                count => format!(" and {count} panoramas"),
            };
            self.notify(format!(
                "Applied adjustments to {} photo{}{}.",
                self.document.roll.len(),
                plural(self.document.roll.len()),
                panoramas
            ));
        }
    }

    pub fn reset_current_edits(&mut self) {
        self.update_current_edits(EditSettings::default());
    }

    /// The selection in crop mode; otherwise the crop of the shown photo.
    pub fn crop_selection(&self) -> Option<CropSelection> {
        let edits = self.current_edits();
        let crop = match &self.crop_session {
            Some(session) => session.selection,
            None => edits.crop,
        };
        let size = self.photo_size(self.shown_photo()?)?;
        Some(crop?.selection(size, edits.orientation()))
    }

    /// Selects the whole photo in crop mode.
    pub fn select_whole_photo(&mut self) {
        let now = self.current_edits().orientation();
        if let Some(session) = &mut self.crop_session {
            session.selection = Some(Crop::new(CropSelection::FULL, now));
        }
    }

    /// Starts a drag of the selection in crop mode. `anchor` is a fraction
    /// of the rotated photo.
    pub fn begin_crop_drag(&mut self, handle: CropHandle, anchor: (f32, f32)) {
        let origin = self.crop_selection();
        if let Some(session) = &mut self.crop_session {
            let drag = CropDrag {
                handle,
                origin,
                anchor,
            };
            session.drag = Some((drag, session.selection));
        }
    }

    /// Moves the drag to `pointer`. See [`CropDrag::selection_at`].
    pub fn drag_crop(&mut self, pointer: (f32, f32), smallest: (f32, f32)) {
        let now = self.current_edits().orientation();
        if let Some(session) = &mut self.crop_session {
            if let Some((drag, before)) = session.drag {
                let selection = drag.selection_at(pointer, smallest);
                // A click does not count as a new drawing.
                session.selection = if pointer == drag.anchor || selection == drag.origin {
                    before
                } else {
                    selection.map(|selection| Crop::new(selection, now))
                };
            }
        }
    }

    pub fn end_crop_drag(&mut self) {
        if let Some(session) = &mut self.crop_session {
            session.drag = None;
        }
    }

    pub fn is_dragging_crop(&self) -> bool {
        self.crop_session
            .as_ref()
            .is_some_and(|session| session.drag.is_some())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_domain::{
        EditSettings, Homography, ImageId, Orientation, PhotoMetadata, RgbaImage, RollItem,
        StitchResult,
    };

    use crate::fixtures::*;
    use crate::*;
    use stitch_application::orientation::{straightened, turned, Turn};
    use stitch_domain::edit::Flip;
    use stitch_domain::{CropHandle, CropSelection};

    #[test]
    fn copy_to_all_keeps_the_flips_of_each_photo() {
        let (mut workbench, id) = workbench_with_frame("flipped.png", patterned_image(30, 20));
        workbench.update_photo_edits(
            id,
            EditSettings {
                flip_horizontal: true,
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            flip_vertical: true,
            ..EditSettings::default()
        });
        let edits = workbench.photo_edits(id);
        assert!(edits.invert && edits.flip_horizontal && !edits.flip_vertical);
    }

    #[test]
    fn batch_edits_reach_every_image() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let edits = EditSettings {
            invert: true,
            monochrome: true,
            ..EditSettings::default()
        };
        workbench.apply_edits_to_all(edits.clone());
        for image in workbench.roll().images() {
            assert_eq!(workbench.photo_edits(image.id), edits);
        }
    }

    #[test]
    fn batch_edits_reach_the_panorama_without_copying_crops() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        stitch(
            &mut workbench,
            StitchResult {
                image: Arc::new(RgbaImage::from_fn(8, 8, |_, _| [10, 20, 30, 255])),
                placements: Vec::new(),
                diagnostics: stitch_domain::StitchDiagnostics::default(),
            },
        );
        let edits = EditSettings {
            invert: true,
            crop: Some(crop_of([1, 1, 4, 4], (8, 8), Orientation::default())),
            ..EditSettings::default()
        };
        workbench.apply_edits_to_all(edits);
        workbench.show_stitched().unwrap();
        let panorama = workbench.current_edits();
        assert!(panorama.invert);
        assert!(panorama.crop.is_none());
        for image in workbench.roll().images() {
            assert!(workbench.photo_edits(image.id).invert);
            assert!(workbench.photo_edits(image.id).crop.is_none());
        }
    }

    #[test]
    fn batch_edits_keep_each_existing_crop() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
        let own_crop = crop_of([3, 2, 10, 8], (40, 30), Orientation::default());
        workbench.update_photo_edits(
            second,
            EditSettings {
                crop: Some(own_crop),
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            crop: Some(crop_of([0, 0, 5, 5], (40, 30), Orientation::default())),
            ..EditSettings::default()
        });
        assert!(workbench.photo_edits(first).invert);
        assert_eq!(workbench.photo_edits(first).crop, None);
        assert!(workbench.photo_edits(second).invert);
        assert_eq!(workbench.photo_edits(second).crop, Some(own_crop));
    }

    #[test]
    fn batch_edits_preserve_each_image_rotation() {
        let repo = repo_with(2);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 2);
        let first = workbench.roll().images()[0].id;
        let second = workbench.roll().images()[1].id;
        workbench.update_photo_edits(
            first,
            EditSettings {
                rotation: 90.0,
                ..EditSettings::default()
            },
        );
        workbench.update_photo_edits(
            second,
            EditSettings {
                rotation: 180.0,
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            rotation: 45.0,
            ..EditSettings::default()
        });
        assert!(workbench.photo_edits(first).invert);
        assert!(workbench.photo_edits(second).invert);
        assert_eq!(workbench.photo_edits(first).rotation, 90.0);
        assert_eq!(workbench.photo_edits(second).rotation, 180.0);
    }

    #[test]
    fn resetting_clears_the_current_edits_and_metadata() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        workbench.update_current_edits(EditSettings {
            invert: true,
            ..EditSettings::default()
        });
        workbench.update_current_metadata(PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            ..PhotoMetadata::default()
        });
        workbench.reset_current_edits();
        workbench.reset_current_metadata();
        assert_eq!(workbench.current_edits(), EditSettings::default());
        assert_eq!(workbench.current_metadata(), PhotoMetadata::default());
    }

    #[test]
    fn a_crop_selection_becomes_the_crop_in_rotated_pixels() {
        let mut workbench = crop_mode();
        assert_eq!(workbench.crop_selection(), None);
        select(&mut workbench, (0.1, 0.2), (0.6, 0.9));
        workbench.finish_crop();
        assert_eq!(shown_crop(&workbench), Some([20, 20, 100, 70]));
        assert_selection(&workbench, [0.1, 0.2, 0.6, 0.9]);
        // A selection under the minimum size keeps the crop.
        workbench.begin_crop();
        select_tiny(&mut workbench);
        workbench.finish_crop();
        assert_eq!(shown_crop(&workbench), Some([20, 20, 100, 70]));
    }

    fn assert_selection(workbench: &Workbench, [left, top, right, bottom]: [f32; 4]) {
        let selection = workbench.crop_selection().unwrap();
        let edges = [
            (selection.left, left),
            (selection.top, top),
            (selection.right, right),
            (selection.bottom, bottom),
        ];
        assert!(
            edges
                .iter()
                .all(|(edge, wanted)| (edge - wanted).abs() < 1e-5),
            "{selection:?}"
        );
    }

    /// Crop mode on a 200x100 photo without a crop.
    fn crop_mode() -> Workbench {
        let (mut workbench, _) =
            workbench_with_frame("scan.png", RgbaImage::from_fn(200, 100, |_, _| [9; 4]));
        workbench.begin_crop();
        workbench
    }

    const SMALLEST: (f32, f32) = (0.1, 0.1);

    /// Drags a new selection from one corner to the other.
    fn select(workbench: &mut Workbench, from: (f32, f32), to: (f32, f32)) {
        workbench.begin_crop_drag(CropHandle::New, from);
        workbench.drag_crop(to, SMALLEST);
        workbench.end_crop_drag();
    }

    /// Drags a new selection too small for a crop.
    fn select_tiny(workbench: &mut Workbench) {
        workbench.begin_crop_drag(CropHandle::New, (0.0, 0.0));
        workbench.drag_crop((0.01, 1.0), (0.0, 0.0));
        workbench.end_crop_drag();
    }

    #[test]
    fn turning_in_crop_mode_turns_the_selection() {
        let mut workbench = crop_mode();
        turn_to(&mut workbench, 0.0);
        assert_eq!(workbench.crop_selection(), None);
        turn_to(&mut workbench, 90.0);
        assert_eq!(workbench.current_edits().rotation, 90.0);
        assert_selection(&workbench, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(workbench.preview().unwrap().size, (100, 200));

        select(&mut workbench, (0.0, 0.0), (1.0, 0.5));
        turn_to(&mut workbench, 0.0);
        assert_selection(&workbench, [0.0, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn flipping_in_crop_mode_mirrors_the_selection_and_the_crop() {
        let mut workbench = crop_mode();
        flip(&mut workbench, Flip::Vertical);
        assert_eq!(workbench.crop_selection(), None);
        flip(&mut workbench, Flip::Vertical);
        select(&mut workbench, (0.0, 0.0), (0.25, 1.0));
        workbench.finish_crop();
        workbench.begin_crop();
        flip(&mut workbench, Flip::Horizontal);
        assert!(workbench.current_edits().flip_horizontal);
        assert_selection(&workbench, [0.75, 0.0, 1.0, 1.0]);
        assert_eq!(shown_crop(&workbench), Some([150, 0, 50, 100]));

        let mut empty = Workbench::new();
        flip(&mut empty, Flip::Vertical);
        turn_to(&mut empty, 90.0);
        assert_eq!(empty.crop_selection(), None);
    }

    #[test]
    fn the_selection_follows_every_change_of_the_orientation() {
        let mut workbench = crop_mode();
        select(&mut workbench, (0.0, 0.0), (0.25, 0.5));

        // The inspector changes the edits, not the crop mode.
        let mut edits = workbench.current_edits();
        edits.set_view_rotation(90.0);
        workbench.update_current_edits(edits.clone());
        assert_selection(&workbench, [0.5, 0.0, 1.0, 0.25]);
        edits.toggle_flip(Flip::Horizontal);
        workbench.update_current_edits(edits.clone());
        assert_selection(&workbench, [0.0, 0.0, 0.5, 0.25]);

        // Tones leave the selection alone.
        edits.exposure = 0.5;
        workbench.update_current_edits(edits);
        assert_selection(&workbench, [0.0, 0.0, 0.5, 0.25]);

        workbench.reset_current_edits();
        assert_selection(&workbench, [0.0, 0.0, 0.25, 0.5]);
        workbench.finish_crop();
        assert_eq!(shown_crop(&workbench), Some([0, 0, 50, 50]));
    }

    #[test]
    fn edits_of_another_photo_leave_the_selection_alone() {
        let (mut workbench, photos) = roll_with_panorama();
        let selection = crop_mode_on(&mut workbench, photos[0]);
        workbench.update_photo_edits(photos[1], cropped());
        assert_eq!(workbench.crop_selection(), selection);
    }

    #[test]
    fn a_click_in_crop_mode_keeps_the_selection() {
        let mut workbench = crop_mode();
        select(&mut workbench, (0.5, 0.5), (0.52, 0.52));
        assert_eq!(workbench.crop_selection(), None);
        select(&mut workbench, (0.5, 0.5), (0.9, 0.9));
        let selection = workbench.crop_selection();
        select(&mut workbench, (0.1, 0.1), (0.1, 0.1));
        select(&mut workbench, (0.1, 0.1), (0.12, 0.12));
        assert_eq!(workbench.crop_selection(), selection);
        workbench.finish_crop();
        assert_eq!(shown_crop(&workbench), Some([100, 50, 80, 40]));
    }

    #[test]
    fn a_drag_ends_when_the_photo_turns_or_crop_mode_closes() {
        let mut workbench = crop_mode();
        workbench.select_whole_photo();
        assert_eq!(workbench.crop_selection(), Some(CropSelection::FULL));
        let full = workbench.crop_selection();
        workbench.begin_crop_drag(CropHandle::West, (0.0, 0.5));
        assert!(workbench.is_dragging_crop());
        turn_to(&mut workbench, 180.0);
        assert!(!workbench.is_dragging_crop());
        workbench.drag_crop((0.5, 0.5), SMALLEST);
        assert_eq!(workbench.crop_selection(), full);

        workbench.begin_crop_drag(CropHandle::West, (0.0, 0.5));
        workbench.cancel_crop();
        workbench.begin_crop_drag(CropHandle::West, (0.0, 0.5));
        workbench.drag_crop((0.5, 0.5), SMALLEST);
        workbench.select_whole_photo();
        assert!(!workbench.is_dragging_crop());
        assert_eq!(workbench.crop_selection(), None);
    }

    const CROP: [u32; 4] = [4, 3, 20, 12];

    /// The edits of a turned and mirrored 40x30 photo with the crop [`CROP`].
    fn cropped() -> EditSettings {
        let turned = EditSettings {
            rotation: 90.0,
            flip_horizontal: true,
            ..EditSettings::default()
        };
        EditSettings {
            crop: Some(crop_of(CROP, (40, 30), turned.orientation())),
            ..turned
        }
    }

    /// A roll of four 40x30 frames. The first two are a stitched 40x30
    /// panorama.
    fn roll_with_panorama() -> (Workbench, [RollItem; 2]) {
        let repo = repo_with(4);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        let panorama = workbench.group_frames(&ids[..2]).unwrap();
        workbench.begin_stitch_panorama(panorama).unwrap();
        workbench.finish_stitch(panorama_of(40, 30));
        (
            workbench,
            [RollItem::Single(ids[2]), RollItem::Panorama(panorama)],
        )
    }

    fn panorama_of(width: u32, height: u32) -> StitchResult {
        StitchResult {
            image: Arc::new(RgbaImage::from_fn(width, height, |_, _| [10, 20, 30, 255])),
            ..small_panorama()
        }
    }

    fn show(workbench: &mut Workbench, photo: RollItem) {
        match photo {
            RollItem::Single(id) => workbench.select_image(id).unwrap(),
            RollItem::Panorama(id) => workbench.select_panorama(id).unwrap(),
        }
    }

    /// Opens crop mode on `photo` with the crop [`cropped`].
    fn crop_mode_on(workbench: &mut Workbench, photo: RollItem) -> Option<CropSelection> {
        show(workbench, photo);
        workbench.update_current_edits(cropped());
        workbench.begin_crop();
        assert!(workbench.is_cropping());
        workbench.crop_selection()
    }

    #[test]
    fn cancel_puts_back_the_crop_and_orientation_and_keeps_the_tones() {
        let (mut workbench, photos) = roll_with_panorama();
        for photo in photos {
            crop_mode_on(&mut workbench, photo);
            turn_to(&mut workbench, 12.5);
            turn_to(&mut workbench, 200.0);
            flip(&mut workbench, Flip::Vertical);
            let mut toned = workbench.current_edits();
            toned.exposure = 0.5;
            workbench.update_current_edits(toned);
            let revision = workbench.revision;
            workbench.cancel_crop();
            assert!(!workbench.is_cropping());
            assert_ne!(workbench.revision, revision);
            assert_eq!(
                workbench.photo_edits(photo),
                EditSettings {
                    exposure: 0.5,
                    ..cropped()
                }
            );
        }
    }

    #[test]
    fn done_without_a_usable_selection_keeps_the_crop_content() {
        let (mut workbench, photos) = roll_with_panorama();
        let ends: [fn(&mut Workbench); 2] = [Workbench::leave_crop, |workbench| {
            select_tiny(workbench);
            workbench.finish_crop();
        }];
        for photo in photos {
            for end in ends {
                crop_mode_on(&mut workbench, photo);
                // Straightening back and forth does not wear the crop down.
                for step in 0..40 {
                    turn_to(&mut workbench, 270.0 + (step % 7) as f32);
                }
                // As the viewer sees it, one flip turns 90 into 270 degrees.
                turn_to(&mut workbench, 0.0);
                end(&mut workbench);
                assert!(!workbench.is_cropping());
                let edits = workbench.photo_edits(photo);
                assert_eq!(edits.rotation, 0.0);
                assert_eq!(edits.crop, cropped().crop);
                assert_eq!(cropped_pixels(&workbench, photo), Some([25, 4, 12, 20]));
            }
        }
    }

    /// Crop mode on a photo of the size of a scan, where a crop that wears
    /// down loses hundreds of pixels and not just a rounding error.
    fn crop_mode_on_a_large_photo(flip_horizontal: bool) -> Workbench {
        let (mut workbench, _) =
            workbench_with_frame("scan.png", RgbaImage::from_fn(3000, 2000, |_, _| [9; 4]));
        let drawn = Orientation {
            flip_horizontal,
            ..Orientation::default()
        };
        workbench.update_current_edits(EditSettings {
            crop: Some(crop_of(LARGE_CROP, (3000, 2000), drawn)),
            flip_horizontal,
            ..EditSettings::default()
        });
        workbench.begin_crop();
        workbench
    }

    /// Off center, so that a flip has to move it.
    const LARGE_CROP: [u32; 4] = [0, 0, 2400, 2000];

    #[test]
    fn a_turn_to_the_same_angle_does_not_wear_the_crop_down() {
        for flip_horizontal in [false, true] {
            let mut workbench = crop_mode_on_a_large_photo(flip_horizontal);
            for degrees in [5.3, -5.3, 12.7, 0.0] {
                // The slider repeats an angle while the pointer holds it.
                for _ in 0..3 {
                    let edits = straightened(workbench.current_edits(), degrees);
                    workbench.update_current_edits(edits);
                }
            }
            workbench.leave_crop();
            assert_eq!(shown_crop(&workbench), Some(LARGE_CROP));
        }
    }

    #[test]
    fn an_edit_of_a_straightened_photo_does_not_wear_the_crop_down() {
        let expose = |workbench: &mut Workbench| {
            let mut edits = workbench.current_edits();
            edits.exposure += 0.5;
            workbench.update_current_edits(edits);
        };
        let mirror = |workbench: &mut Workbench| flip(workbench, Flip::Horizontal);
        let edits: [fn(&mut Workbench); 2] = [expose, mirror];
        for (edit, x) in edits.into_iter().zip([0, 600]) {
            let mut workbench = crop_mode_on_a_large_photo(false);
            for degrees in [15.0, 345.0, 5.0] {
                turn_to(&mut workbench, degrees);
                edit(&mut workbench);
            }
            turn_to(&mut workbench, 0.0);
            workbench.leave_crop();
            assert_eq!(shown_crop(&workbench), Some([x, 0, 2400, 2000]));
        }
    }

    /// An agent can change the photo that the user crops.
    #[test]
    fn a_new_crop_with_a_flip_is_the_one_that_turns() {
        let new = [100, 100, 500, 500];
        let mirrored = Orientation {
            flip_horizontal: true,
            ..Orientation::default()
        };
        let mut workbench = crop_mode_on_a_large_photo(false);
        workbench.update_current_edits(EditSettings {
            crop: Some(crop_of(new, (3000, 2000), mirrored)),
            flip_horizontal: true,
            ..EditSettings::default()
        });
        turn_to(&mut workbench, 5.0);
        turn_to(&mut workbench, 0.0);
        workbench.leave_crop();
        assert_eq!(shown_crop(&workbench), Some(new));
    }

    #[test]
    fn quarter_turns_outside_crop_mode_keep_the_crop() {
        for turn in [Turn::Left, Turn::Right] {
            let mut workbench = crop_mode_on_a_large_photo(false);
            workbench.leave_crop();
            let mut crops = Vec::new();
            for _ in 0..4 {
                let edits = turned(workbench.current_edits(), turn);
                workbench.update_current_edits(edits);
                crops.push(shown_crop(&workbench).unwrap());
            }
            // The right fifth stays cut off, wherever it turns.
            let y = if turn == Turn::Left { 600 } else { 0 };
            assert_eq!(crops[0], [0, y, 2000, 2400]);
            assert_eq!(crops[1], [600, 0, 2400, 2000]);
            assert_eq!(crops[3], LARGE_CROP);
        }
    }

    #[test]
    fn a_turn_without_a_selection_leaves_no_empty_corners() {
        let turns: [fn(&mut Workbench); 2] = [
            |workbench| turn_to(workbench, 6.0),
            |workbench| turn_to(workbench, 95.0),
        ];
        for turn in turns {
            let frame = RgbaImage::from_fn(600, 400, |_, _| [90, 90, 90, 255]);
            let (mut workbench, _) = workbench_with_frame("scan.png", frame);
            turn_to(&mut workbench, 5.0);
            workbench.begin_crop();
            turn(&mut workbench);
            turn_to(&mut workbench, 5.0);
            workbench.finish_crop();
            let image = workbench.preview().unwrap().image;
            let pixels = image.pixels().as_chunks::<4>().0;
            let empty = pixels.iter().filter(|pixel| pixel[3] == 0).count();
            assert!(empty < 20, "{empty} empty pixels");
        }
    }

    #[test]
    fn a_click_on_a_straightened_photo_keeps_the_drawn_crop() {
        let clicks = [
            (CropHandle::Move, (0.41, 0.53), (0.41, 0.53)),
            (CropHandle::Move, (0.37, 0.41), (0.37, 0.41)),
            (CropHandle::East, (0.79, 0.5), (0.79, 0.5)),
            // Too small a move for a new selection.
            (CropHandle::New, (0.95, 0.5), (0.951, 0.5)),
        ];
        for (handle, start, end) in clicks {
            let mut workbench = crop_mode_on_a_large_photo(false);
            turn_to(&mut workbench, 5.0);
            workbench.begin_crop_drag(handle, start);
            // Away and back.
            for pointer in [start, (0.6, 0.6), end] {
                workbench.drag_crop(pointer, SMALLEST);
            }
            workbench.end_crop_drag();
            turn_to(&mut workbench, 0.0);
            workbench.finish_crop();
            assert_eq!(shown_crop(&workbench), Some(LARGE_CROP), "{handle:?}");
        }
    }

    #[test]
    fn done_keeps_the_crop_when_the_selection_left_the_photo() {
        let mut workbench = crop_mode_on_a_large_photo(false);
        turn_to(&mut workbench, 5.0);
        // The empty corner beside the straightened photo.
        workbench.begin_crop_drag(CropHandle::New, (0.0, 0.0));
        workbench.drag_crop((0.02, 0.02), (0.01, 0.01));
        workbench.end_crop_drag();
        turn_to(&mut workbench, 21.0);
        workbench.finish_crop();
        turn_to(&mut workbench, 0.0);
        assert_eq!(shown_crop(&workbench), Some(LARGE_CROP));
    }

    #[test]
    fn a_selection_is_unexported_before_done() {
        let mut workbench = crop_mode();
        let before = workbench.unexported_photos();
        workbench.cancel_crop();
        workbench.begin_crop();
        assert_eq!(workbench.unexported_photos(), before, "nothing is selected");

        select(&mut workbench, (0.2, 0.2), (0.7, 0.7));
        assert_eq!(workbench.unexported_photos(), before + 1);
        workbench.cancel_crop();
        assert_eq!(workbench.unexported_photos(), before);
    }

    #[test]
    fn done_crops_to_the_selection() {
        let (mut workbench, photos) = roll_with_panorama();
        for photo in photos {
            crop_mode_on(&mut workbench, photo);
            turn_to(&mut workbench, 0.0);
            select(&mut workbench, (0.0, 0.0), (0.5, 1.0));
            workbench.finish_crop();
            let left_half = Some([0, 0, 20, 30]);
            assert_eq!(cropped_pixels(&workbench, photo), left_half);
            workbench.cancel_crop();
            assert_eq!(cropped_pixels(&workbench, photo), left_half);
        }
    }

    #[test]
    fn a_crop_changed_in_crop_mode_is_the_one_that_turns() {
        let (mut workbench, photos) = roll_with_panorama();
        crop_mode_on(&mut workbench, photos[0]);
        let mut edits = workbench.current_edits();
        edits.crop = Some(crop_of([0, 3, 20, 12], (40, 30), edits.orientation()));
        workbench.update_current_edits(edits);
        turn_to(&mut workbench, 0.0);
        let turned = workbench.current_edits();
        assert_eq!(shown_crop(&workbench), Some([25, 0, 12, 20]));

        // A removed crop does not come back before Cancel.
        workbench.update_current_edits(EditSettings {
            crop: None,
            ..turned
        });
        turn_to(&mut workbench, 180.0);
        assert_eq!(workbench.current_edits().crop, None);
        workbench.cancel_crop();
        assert_eq!(workbench.current_edits(), cropped());
    }

    #[test]
    fn a_photo_outside_crop_mode_turns_its_own_crop() {
        let (mut workbench, photos) = roll_with_panorama();
        crop_mode_on(&mut workbench, photos[0]);
        let turned = EditSettings {
            rotation: 0.0,
            ..cropped()
        };
        workbench.update_photo_edits(photos[1], cropped());
        assert_eq!(cropped_pixels(&workbench, photos[1]), Some(CROP));
        workbench.update_photo_edits(photos[1], turned);
        assert_eq!(cropped_pixels(&workbench, photos[1]), Some([25, 4, 12, 20]));
    }

    #[test]
    fn photos_straightened_one_after_another_keep_their_turns_and_crops() {
        let (mut workbench, photos) = roll_with_panorama();
        assert!(!workbench.follow_crop());
        for photo in photos {
            show(&mut workbench, photo);
            workbench.update_current_edits(cropped());
        }
        workbench.begin_crop();
        for photo in photos {
            show(&mut workbench, photo);
            assert!(workbench.follow_crop());
            assert!(!workbench.follow_crop());
            turn_to(&mut workbench, 280.0);
            flip(&mut workbench, Flip::Vertical);
        }
        show(&mut workbench, photos[0]);
        assert!(workbench.follow_crop());
        assert!(workbench.is_cropping());
        for photo in photos {
            let edits = workbench.photo_edits(photo);
            // One flip shows the 80 degrees as 280.
            assert!((edits.rotation - 80.0).abs() < 1e-3);
            assert!(edits.flip_horizontal && edits.flip_vertical);
            assert_eq!(edits.crop, cropped().crop);
        }

        // Cancel affects only the photo that crop mode shows now.
        let before = photos.map(|photo| workbench.photo_edits(photo));
        turn_to(&mut workbench, 45.0);
        workbench.cancel_crop();
        assert_eq!(photos.map(|photo| workbench.photo_edits(photo)), before);
    }

    #[test]
    fn crop_mode_closes_without_a_photo() {
        let mut empty = Workbench::new();
        empty.begin_crop();
        assert!(!empty.is_cropping());

        let (mut workbench, _) = workbench_with_frame("scan.png", patterned_image(40, 30));
        workbench.begin_crop();
        workbench.clear();
        assert!(!workbench.is_cropping());

        let (mut workbench, id) = workbench_with_frame("scan.png", patterned_image(40, 30));
        workbench.begin_crop();
        turn_to(&mut workbench, 45.0);
        workbench.remove_image(id).unwrap();
        assert!(workbench.follow_crop());
        assert!(!workbench.is_cropping());
        assert!(!workbench.document.photos.contains_key(&id.into()));
        workbench.update_photo_edits(RollItem::Single(id), cropped());
        assert!(!workbench.document.photos.contains_key(&id.into()));

        // An ungrouped panorama leaves the canvas to a frame.
        let (mut workbench, photos) = roll_with_panorama();
        crop_mode_on(&mut workbench, photos[1]);
        turn_to(&mut workbench, 45.0);
        workbench
            .ungroup(workbench.active_panorama().unwrap())
            .unwrap();
        let shown = workbench.current_edits();
        assert!(workbench.follow_crop());
        assert!(workbench.is_cropping());
        assert!(workbench.document.stitches.is_empty());
        assert_eq!(workbench.current_edits(), shown);
    }

    #[test]
    fn cancel_drops_the_crop_of_a_panorama_that_changed_size() {
        let (mut workbench, photos) = roll_with_panorama();
        for (width, crop) in [(40, cropped().crop), (50, None)] {
            crop_mode_on(&mut workbench, photos[1]);
            stitch(&mut workbench, panorama_of(width, 30));
            workbench.cancel_crop();
            assert_eq!(
                workbench.current_edits(),
                EditSettings { crop, ..cropped() }
            );
        }
    }

    #[test]
    fn cancel_puts_back_the_rough_placements_of_the_turned_frame() {
        let repo = repo_with(3);
        let old = Homography::translation(12.0, 4.0);
        let new = Homography::translation(30.0, 0.0);
        // Turning the reference frame affects all placements, turning
        // another frame only its own.
        for index in 0..2 {
            let mut workbench = Workbench::new();
            add(&mut workbench, &repo, 3);
            let ids = frame_ids(&workbench);
            for id in &ids[1..] {
                workbench.set_manual_placement(*id, old);
            }
            let placed = workbench.manual_placements();
            workbench.select_image(ids[index]).unwrap();
            workbench.begin_crop();
            turn_to(&mut workbench, 5.0);
            assert_eq!(workbench.manual_placements().len(), index);
            workbench.set_manual_placement(ids[1], new);
            turn_to(&mut workbench, 6.0);
            assert_eq!(workbench.manual_placements().len(), index);
            workbench.set_manual_placement(ids[1], new);
            workbench.cancel_crop();
            assert_eq!(workbench.manual_placements(), placed);

            // Done keeps the new rotation, for which they are stale.
            workbench.begin_crop();
            turn_to(&mut workbench, 5.0);
            workbench.leave_crop();
            workbench.cancel_crop();
            assert_eq!(workbench.manual_placements().len(), index);
        }
    }

    #[test]
    fn cancel_leaves_out_placements_that_went_stale_meanwhile() {
        let repo = repo_with(4);
        let placement = Homography::translation(12.0, 4.0);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        for id in &ids[1..] {
            workbench.set_manual_placement(*id, placement);
        }
        let turned = EditSettings {
            rotation: 90.0,
            ..EditSettings::default()
        };
        let placed = |workbench: &Workbench| {
            let mut frames: Vec<ImageId> = workbench.document.manual.keys().copied().collect();
            frames.sort_unstable_by_key(|id| id.0);
            frames
        };
        workbench.select_image(ids[0]).unwrap();
        workbench.begin_crop();
        turn_to(&mut workbench, 5.0);
        workbench.update_photo_edits(ids[1], turned.clone());
        workbench.remove_image(ids[2]).unwrap();
        workbench.cancel_crop();
        assert_eq!(placed(&workbench), [ids[3]]);

        // The reference turned while its other frame was in crop mode.
        workbench.select_image(ids[3]).unwrap();
        workbench.begin_crop();
        turn_to(&mut workbench, 5.0);
        workbench.update_photo_edits(ids[0], turned);
        workbench.cancel_crop();
        assert!(placed(&workbench).is_empty());
    }

    #[test]
    fn a_photo_off_the_canvas_takes_edits_and_the_canvas_stays() {
        let repo = repo_with(4);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        let panorama = workbench.group_frames(&ids[..2]).unwrap();
        workbench.begin_stitch_panorama(panorama).unwrap();
        workbench.finish_stitch(StitchResult {
            image: Arc::new(RgbaImage::from_fn(64, 30, |_, _| [10, 20, 30, 255])),
            ..small_panorama()
        });
        workbench.select_image(ids[3]).unwrap();
        let shown = workbench.current_edits();
        for photo in [RollItem::Panorama(panorama), RollItem::Single(ids[2])] {
            let (width, height) = workbench.photo_size(photo).unwrap();
            let half = [0, 0, width / 2, height];
            workbench.update_photo_edits(
                photo,
                EditSettings {
                    invert: true,
                    crop: Some(crop_of(half, (width, height), Orientation::default())),
                    ..EditSettings::default()
                },
            );
            assert!(workbench.photo_edits(photo).invert);
            assert_eq!(cropped_pixels(&workbench, photo), Some(half));
            workbench.update_photo_metadata(
                photo,
                PhotoMetadata {
                    film: "Kodak Portra 400".to_owned(),
                    ..PhotoMetadata::default()
                },
            );
            assert_eq!(workbench.photo_metadata(photo).film, "Kodak Portra 400");
        }
        assert_eq!(workbench.shown_photo(), Some(RollItem::Single(ids[3])));
        assert_eq!(workbench.current_edits(), shown);
        assert!(workbench.current_metadata().film.is_empty());
        assert!(!workbench.photo_edits(ids[0]).invert);
    }

    #[test]
    fn the_film_base_comes_from_the_edge_of_the_asked_photo() {
        let (mut workbench, id) = workbench_with_frame(
            "negative.png",
            RgbaImage::from_fn(100, 60, |x, y| {
                if x < 5 || y < 5 || x >= 95 || y >= 55 {
                    [190, 140, 100, 255]
                } else {
                    [20, 20, 20, 255]
                }
            }),
        );
        let photo = RollItem::Single(id);
        assert_eq!(workbench.suggest_film_base(photo), Some([190, 140, 100]));
        workbench.remove_image(id).unwrap();
        assert_eq!(workbench.suggest_film_base(photo), None);
    }
}
