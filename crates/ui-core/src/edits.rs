//! Edits of frames and panoramas.

use stitch_domain::{
    CropDrag, CropHandle, CropSelection, EditSettings, Homography, ImageId, Panorama, PanoramaId,
    RollItem,
};

use crate::photo::Photo;
use crate::workbench::{plural, references, Workbench};

/// A frame, its reference frame and its rough placement relative to it.
type RoughMatch = (ImageId, ImageId, Homography);

/// Crop mode on one photo: the selection, and what Cancel puts back.
#[derive(Clone, Debug)]
pub(crate) struct CropSession {
    photo: RollItem,
    photo_size: Option<(u32, u32)>,
    /// The edits when crop mode opened.
    opened: EditSettings,
    /// The edits before the last turns. The crop turns from here, so many
    /// small turns do not wear it down.
    cropped: EditSettings,
    selection: Option<CropSelection>,
    drag: Option<CropDrag>,
    /// Rough placements that fit only the opening rotation.
    placements: Vec<RoughMatch>,
}

impl CropSession {
    /// Keeps the selection on its content when the photo turns or mirrors. A
    /// turn without a selection selects the whole photo, so the crop has no
    /// empty corners.
    fn orient_selection(
        &mut self,
        photo_size: (u32, u32),
        before: &EditSettings,
        after: &EditSettings,
    ) {
        if before.same_orientation(after) {
            return;
        }
        if before.rotation != after.rotation {
            self.selection.get_or_insert(CropSelection::FULL);
        }
        self.selection = self
            .selection
            .map(|selection| selection.oriented_like(photo_size, before, after));
        self.drag = None;
    }
}

impl Workbench {
    /// The edits and metadata of a photo. A panorama that nobody changed or
    /// stitched yet looks like its first frame.
    pub(crate) fn photo(&self, photo: RollItem) -> Photo {
        if let Some(photo) = self.photos.get(&photo) {
            return photo.clone();
        }
        match photo {
            RollItem::Panorama(id) => self.first_look(id),
            RollItem::Single(_) => Photo::default(),
        }
    }

    /// The first frame of a panorama without its geometry, which fits only
    /// the pixels of that frame.
    pub(crate) fn first_look(&self, id: PanoramaId) -> Photo {
        let frames = self.roll.panorama(id).map(Panorama::frames);
        let Some(first) = frames.and_then(|frames| frames.first()) else {
            return Photo::default();
        };
        let mut look = self.photo((*first).into());
        look.edits.crop = None;
        look.edits.rotation = 0.0;
        look
    }

    pub fn set_monochrome(&mut self, frames: &[ImageId], monochrome: bool) {
        for id in frames {
            let mut settings = self.photo_edits(*id);
            settings.monochrome = monochrome;
            self.update_photo_edits(*id, settings);
        }
    }

    /// The edits of a photo, on the canvas or not.
    pub fn photo_edits(&self, photo: impl Into<RollItem>) -> EditSettings {
        self.photo(photo.into()).edits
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

    /// Changes the edits of a photo, on the canvas or not.
    ///
    /// The crop is in rotated pixel coordinates and would select an unrelated
    /// region after the rotation changes, so the old crop turns with the
    /// photo. In crop mode the selection turns too.
    pub fn update_photo_edits(&mut self, photo: impl Into<RollItem>, settings: EditSettings) {
        let photo = photo.into();
        let mut settings = settings.sanitized();
        let before = self.photo_edits(photo);
        let turned = before.rotation != settings.rotation;
        let size = self.photo_size(photo);
        let mut session = self
            .crop_session
            .as_mut()
            .filter(|session| session.photo == photo);
        if let Some((session, size)) = session.as_mut().zip(size) {
            session.orient_selection(size, &before, &settings);
        }
        if turned {
            let cropped = session.map_or(&before, |session| &session.cropped);
            settings.crop = settings
                .crop
                .and(size)
                .and_then(|size| cropped.crop_oriented_like(&settings, size));
        } else if let Some(session) = session {
            // Tones and flips keep the crop from before the turns.
            let kept = size.and_then(|size| before.crop_oriented_like(&settings, size));
            if settings.crop != kept {
                session.cropped = settings.clone();
            }
        }
        self.store_edits(photo, settings);
    }

    fn store_edits(&mut self, photo: RollItem, settings: EditSettings) {
        let now = self.photo(photo);
        if !self.roll.has(photo) || now.edits == settings {
            return;
        }
        let edits = &mut self.photos.entry(photo).or_insert(now).edits;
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
        let references = references(&self.roll);
        let stale: Vec<RoughMatch> = self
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
                    self.manual.insert(frame, placement);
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
            session.photo == photo && session.selection != self.crop_of_shown_photo()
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
                selection: self.crop_of_shown_photo(),
                drag: None,
                cropped: opened.clone(),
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

    /// Closes crop mode and crops the photo to `selection`. Without a usable
    /// selection the photo keeps the crop it had, turned and mirrored with
    /// the photo.
    pub fn finish_crop(&mut self, selection: Option<CropSelection>) {
        if let Some(session) = self.crop_session.take() {
            if let Some(selection) = selection {
                self.crop_photo(session.photo, selection);
            }
        }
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
        self.finish_crop(None);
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
    /// Each target keeps its own crop and rotation because both are defined
    /// in its own pixel coordinates. Stitched panoramas receive the same tone
    /// and color settings.
    pub fn apply_edits_to_all(&mut self, settings: EditSettings) {
        let settings = settings.sanitized();
        if self.change_all(|photo| photo.edits = settings.clone().with_geometry_of(&photo.edits)) {
            self.bump_revision();
            let stitches = self.stitches.values();
            let panoramas = match stitches.filter(|stitch| stitch.result.is_some()).count() {
                0 => String::new(),
                1 => " and 1 panorama".to_owned(),
                count => format!(" and {count} panoramas"),
            };
            self.notify(format!(
                "Applied adjustments to {} photo{}{}.",
                self.roll.len(),
                plural(self.roll.len()),
                panoramas
            ));
        }
    }

    /// Changes every photo that has a picture: frames and stitched
    /// panoramas. Returns true when one is different then.
    pub(crate) fn change_all(&mut self, change: impl Fn(&mut Photo)) -> bool {
        let mut changed = false;
        for (id, photo) in &mut self.photos {
            let stitched = |id| self.stitches.get(&id).is_some_and(|it| it.result.is_some());
            if matches!(*id, RollItem::Panorama(id) if !stitched(id)) {
                continue;
            }
            let before = photo.clone();
            change(photo);
            changed |= *photo != before;
        }
        changed
    }

    pub fn reset_current_edits(&mut self) {
        self.update_current_edits(EditSettings::default());
    }

    /// The selection in crop mode; otherwise the crop of the shown photo.
    pub fn crop_selection(&self) -> Option<CropSelection> {
        match &self.crop_session {
            Some(session) => session.selection,
            None => self.crop_of_shown_photo(),
        }
    }

    fn crop_of_shown_photo(&self) -> Option<CropSelection> {
        let crop = self.current_edits().crop?;
        Some(CropSelection::of_crop(crop, self.oriented_size()?))
    }

    /// Selects the whole photo in crop mode.
    pub fn select_whole_photo(&mut self) {
        if let Some(session) = &mut self.crop_session {
            session.selection = Some(CropSelection::FULL);
        }
    }

    /// Starts a drag of the selection in crop mode. `anchor` is a fraction
    /// of the rotated photo.
    pub fn begin_crop_drag(&mut self, handle: CropHandle, anchor: (f32, f32)) {
        if let Some(session) = &mut self.crop_session {
            session.drag = Some(CropDrag {
                handle,
                origin: session.selection,
                anchor,
            });
        }
    }

    /// Moves the drag to `pointer`. See [`CropDrag::selection_at`].
    pub fn drag_crop(&mut self, pointer: (f32, f32), smallest: (f32, f32)) {
        if let Some(session) = &mut self.crop_session {
            if let Some(drag) = session.drag {
                session.selection = drag.selection_at(pointer, smallest);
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

    /// Crops a photo to `selection`. A selection smaller than the minimum
    /// crop keeps the crop as it is and returns false.
    pub fn crop_photo(&mut self, photo: RollItem, selection: CropSelection) -> bool {
        let Some(crop) = self
            .photo_oriented_size(photo)
            .and_then(|size| selection.to_crop(size))
        else {
            return false;
        };
        let mut edits = self.photo_edits(photo);
        edits.crop = Some(crop);
        self.update_photo_edits(photo, edits);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use stitch_domain::{
        CropRect, EditSettings, Homography, ImageId, PhotoMetadata, RgbaImage, RollItem,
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
        assert_eq!(workbench.oriented_size(), Some((30, 20)));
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
            crop: Some(stitch_domain::CropRect {
                x: 1,
                y: 1,
                width: 4,
                height: 4,
            }),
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
        let own_crop = CropRect {
            x: 3,
            y: 2,
            width: 10,
            height: 8,
        };
        workbench.update_photo_edits(
            second,
            EditSettings {
                crop: Some(own_crop),
                ..EditSettings::default()
            },
        );
        workbench.apply_edits_to_all(EditSettings {
            invert: true,
            crop: Some(CropRect {
                x: 0,
                y: 0,
                width: 5,
                height: 5,
            }),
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
        let (mut workbench, _) =
            workbench_with_frame("scan.png", RgbaImage::from_fn(200, 100, |_, _| [9; 4]));
        assert_eq!(workbench.crop_selection(), None);
        let selection = CropSelection {
            left: 0.1,
            top: 0.2,
            right: 0.6,
            bottom: 0.9,
        };
        workbench.begin_crop();
        workbench.finish_crop(Some(selection));
        let crop = CropRect {
            x: 20,
            y: 20,
            width: 100,
            height: 70,
        };
        assert_eq!(workbench.current_edits().crop, Some(crop));
        assert_eq!(
            workbench.crop_selection(),
            Some(CropSelection::of_crop(crop, (200, 100)))
        );
        // A selection under the minimum size keeps the crop.
        workbench.begin_crop();
        workbench.finish_crop(Some(CropSelection {
            right: 0.11,
            ..selection
        }));
        assert_eq!(workbench.current_edits().crop, Some(crop));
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

    #[test]
    fn turning_in_crop_mode_turns_the_selection() {
        let mut workbench = crop_mode();
        turn_to(&mut workbench, 0.0);
        assert_eq!(workbench.crop_selection(), None);
        turn_to(&mut workbench, 90.0);
        assert_eq!(workbench.current_edits().rotation, 90.0);
        assert_selection(&workbench, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(workbench.oriented_size(), Some((100, 200)));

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
        workbench.finish_crop(workbench.crop_selection());
        workbench.begin_crop();
        flip(&mut workbench, Flip::Horizontal);
        assert!(workbench.current_edits().flip_horizontal);
        assert_selection(&workbench, [0.75, 0.0, 1.0, 1.0]);
        assert_eq!(
            workbench.current_edits().crop,
            Some(CropRect {
                x: 150,
                y: 0,
                width: 50,
                height: 100,
            })
        );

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
        edits.toggle_flip(Flip::Horizontal, (100, 200));
        workbench.update_current_edits(edits.clone());
        assert_selection(&workbench, [0.0, 0.0, 0.5, 0.25]);

        // Tones leave the selection alone.
        edits.exposure = 0.5;
        workbench.update_current_edits(edits);
        assert_selection(&workbench, [0.0, 0.0, 0.5, 0.25]);

        workbench.reset_current_edits();
        assert_selection(&workbench, [0.0, 0.0, 0.25, 0.5]);
        workbench.finish_crop(workbench.crop_selection());
        assert_eq!(
            workbench.current_edits().crop,
            Some(CropRect {
                x: 0,
                y: 0,
                width: 50,
                height: 50,
            })
        );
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
        workbench.finish_crop(selection);
        assert_eq!(
            workbench.current_edits().crop,
            Some(CropRect {
                x: 100,
                y: 50,
                width: 80,
                height: 40,
            })
        );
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

    const CROP: CropRect = CropRect {
        x: 4,
        y: 3,
        width: 20,
        height: 12,
    };

    fn cropped() -> EditSettings {
        EditSettings {
            crop: Some(CROP),
            rotation: 90.0,
            flip_horizontal: true,
            ..EditSettings::default()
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
        workbench.update_current_edits(EditSettings {
            crop: None,
            ..cropped()
        });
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
        let tiny = CropSelection {
            right: 0.01,
            ..CropSelection::FULL
        };
        for photo in photos {
            for unusable in [None, Some(tiny)] {
                crop_mode_on(&mut workbench, photo);
                // Straightening back and forth does not wear the crop down.
                for step in 0..40 {
                    turn_to(&mut workbench, 270.0 + (step % 7) as f32);
                }
                // As the viewer sees it, one flip turns 90 into 270 degrees.
                turn_to(&mut workbench, 0.0);
                workbench.finish_crop(unusable);
                assert!(!workbench.is_cropping());
                let edits = workbench.photo_edits(photo);
                assert_eq!(edits.rotation, 0.0);
                assert_eq!(
                    edits.crop,
                    cropped().crop_oriented_like(&edits, (40, 30)),
                    "{photo:?}"
                );
                assert_eq!(
                    edits.crop.map(|crop| (crop.width, crop.height)),
                    Some((12, 20))
                );
            }
        }
    }

    /// Crop mode on a photo of the size of a scan, where a crop that wears
    /// down loses hundreds of pixels and not just a rounding error.
    fn crop_mode_on_a_large_photo(flip_horizontal: bool) -> Workbench {
        let (mut workbench, _) =
            workbench_with_frame("scan.png", RgbaImage::from_fn(3000, 2000, |_, _| [9; 4]));
        workbench.update_current_edits(EditSettings {
            crop: Some(LARGE_CROP),
            flip_horizontal,
            ..EditSettings::default()
        });
        workbench.begin_crop();
        workbench
    }

    /// Off center, so that a flip has to move it.
    const LARGE_CROP: CropRect = CropRect {
        x: 0,
        y: 0,
        width: 2400,
        height: 2000,
    };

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
            workbench.finish_crop(None);
            assert_eq!(workbench.current_edits().crop, Some(LARGE_CROP));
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
            workbench.finish_crop(None);
            let crop = workbench.current_edits().crop;
            assert_eq!(crop, Some(CropRect { x, ..LARGE_CROP }));
        }
    }

    /// An agent can change the photo that the user crops.
    #[test]
    fn a_new_crop_with_a_flip_is_the_one_that_turns() {
        let new = CropRect {
            x: 100,
            y: 100,
            width: 500,
            height: 500,
        };
        let mut workbench = crop_mode_on_a_large_photo(false);
        workbench.update_current_edits(EditSettings {
            crop: Some(new),
            flip_horizontal: true,
            ..EditSettings::default()
        });
        turn_to(&mut workbench, 5.0);
        turn_to(&mut workbench, 0.0);
        workbench.finish_crop(None);
        assert_eq!(workbench.current_edits().crop, Some(new));
    }

    #[test]
    fn quarter_turns_outside_crop_mode_keep_the_crop() {
        for turn in [Turn::Left, Turn::Right] {
            let mut workbench = crop_mode_on_a_large_photo(false);
            workbench.finish_crop(None);
            let mut crops = Vec::new();
            for _ in 0..4 {
                let edits = turned(workbench.current_edits(), turn);
                workbench.update_current_edits(edits);
                crops.push(workbench.current_edits().crop.unwrap());
            }
            // The right fifth stays cut off, wherever it turns.
            let y = if turn == Turn::Left { 600 } else { 0 };
            let upright = CropRect {
                x: 0,
                y,
                width: 2000,
                height: 2400,
            };
            assert_eq!(crops[0], upright);
            assert_eq!(
                crops[1],
                CropRect {
                    x: 600,
                    ..LARGE_CROP
                }
            );
            assert_eq!(crops[3], LARGE_CROP);
        }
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
            workbench.finish_crop(Some(CropSelection {
                right: 0.5,
                ..CropSelection::FULL
            }));
            let whole_left = CropRect {
                x: 0,
                y: 0,
                width: 20,
                height: 30,
            };
            assert_eq!(workbench.photo_edits(photo).crop, Some(whole_left));
            workbench.cancel_crop();
            assert_eq!(workbench.photo_edits(photo).crop, Some(whole_left));
        }
    }

    #[test]
    fn a_crop_changed_in_crop_mode_is_the_one_that_turns() {
        let (mut workbench, photos) = roll_with_panorama();
        crop_mode_on(&mut workbench, photos[0]);
        let mut edits = workbench.current_edits();
        edits.crop = Some(CropRect { x: 0, ..CROP });
        workbench.update_current_edits(edits.clone());
        turn_to(&mut workbench, 0.0);
        let turned = workbench.current_edits();
        assert_eq!(turned.crop, edits.crop_oriented_like(&turned, (40, 30)));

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
        workbench.update_photo_edits(photos[1], cropped());
        assert_eq!(workbench.photo_edits(photos[1]).crop, Some(CROP));
        let expected = cropped().crop_oriented_like(&turned, (40, 30));
        workbench.update_photo_edits(photos[1], turned);
        assert!(expected.is_some());
        assert_eq!(workbench.photo_edits(photos[1]).crop, expected);
    }

    #[test]
    fn photos_straightened_one_after_another_keep_their_turns_and_crops() {
        let (mut workbench, photos) = roll_with_panorama();
        assert!(!workbench.follow_crop());
        for photo in photos {
            show(&mut workbench, photo);
            workbench.update_current_edits(EditSettings {
                crop: None,
                ..cropped()
            });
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
            let mut turned = edits.clone();
            turned.flip_vertical = false;
            turned.crop = cropped().crop_oriented_like(&turned, (40, 30));
            assert!(turned.crop.is_some());
            let size = RgbaImage::rotated_dimensions(40, 30, edits.rotation);
            turned.toggle_flip(Flip::Vertical, size);
            assert_eq!(edits, turned);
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
        assert!(!workbench.photos.contains_key(&id.into()));
        workbench.update_photo_edits(RollItem::Single(id), cropped());
        assert!(!workbench.photos.contains_key(&id.into()));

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
        assert!(workbench.stitches.is_empty());
        assert_eq!(workbench.current_edits(), shown);
    }

    #[test]
    fn cancel_drops_the_crop_of_a_panorama_that_changed_size() {
        let (mut workbench, photos) = roll_with_panorama();
        for (width, crop) in [(40, Some(CROP)), (50, None)] {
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
            workbench.finish_crop(None);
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
            let mut frames: Vec<ImageId> = workbench.manual.keys().copied().collect();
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
        let half = CropSelection {
            left: 0.0,
            top: 0.0,
            right: 0.5,
            bottom: 1.0,
        };
        for photo in [RollItem::Panorama(panorama), RollItem::Single(ids[2])] {
            let (width, height) = workbench.photo_oriented_size(photo).unwrap();
            workbench.update_photo_edits(
                photo,
                EditSettings {
                    invert: true,
                    ..EditSettings::default()
                },
            );
            assert!(workbench.crop_photo(photo, half));
            let edits = workbench.photo_edits(photo);
            assert!(edits.invert);
            let crop = edits.crop.unwrap();
            assert_eq!((crop.width, crop.height), (width / 2, height));
            assert!(!workbench.crop_photo(photo, CropSelection { right: 0.0, ..half }));
            assert_eq!(workbench.photo_edits(photo).crop, Some(crop));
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
