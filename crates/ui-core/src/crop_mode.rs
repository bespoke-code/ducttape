//! Opens and closes crop mode on the workbench, and stores what it returns.

use stitch_domain::{CropHandle, CropSelection, RollItem};

use crate::crop::CropSession;
use crate::workbench::Workbench;

impl Workbench {
    pub fn is_cropping(&self) -> bool {
        self.crop_session.is_some()
    }

    /// True while the crop tool holds a selection that Done would apply.
    pub(crate) fn has_open_crop(&self, photo: RollItem) -> bool {
        self.crop_session
            .as_ref()
            .is_some_and(|session| session.photo == photo && session.changes_crop(&self.document))
    }

    /// Opens crop mode on the shown photo, if there is one.
    pub fn begin_crop(&mut self) {
        let photo = self.shown_photo().filter(|_| self.can_edit());
        self.crop_session = photo.map(|photo| CropSession::open(&self.document, photo));
    }

    /// Closes crop mode and puts back the crop, rotation, flips and rough
    /// placements the photo had when it opened. Tones and colors stay.
    pub fn cancel_crop(&mut self) {
        if let Some(session) = &self.crop_session {
            let (photo, edits) = (session.photo, session.cancelled(&self.document));
            // The open session puts the rough placements back.
            self.store_edits(photo, edits);
            self.crop_session = None;
        }
    }

    /// Closes crop mode and crops the photo to the selection. One that is too
    /// small keeps the crop the photo had.
    pub fn finish_crop(&mut self) {
        if let Some(session) = self.crop_session.take() {
            if let Some(edits) = session.finished(&self.document) {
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

    /// The selection in crop mode.
    pub fn crop_selection(&self) -> Option<CropSelection> {
        self.crop_session.as_ref()?.selection(&self.document)
    }

    /// Selects the whole photo in crop mode.
    pub fn select_whole_photo(&mut self) {
        if let Some(session) = &mut self.crop_session {
            session.select_whole_photo(&self.document);
        }
    }

    /// Starts a drag of the selection in crop mode. `anchor` is a fraction
    /// of the rotated photo.
    pub fn begin_crop_drag(&mut self, handle: CropHandle, anchor: (f32, f32)) {
        if let Some(session) = &mut self.crop_session {
            session.begin_drag(&self.document, handle, anchor);
        }
    }

    /// Moves the drag to `pointer`, but keeps the selection at least as large
    /// as `smallest`.
    pub fn drag_crop(&mut self, pointer: (f32, f32), smallest: (f32, f32)) {
        if let Some(session) = &mut self.crop_session {
            session.drag_to(&self.document, pointer, smallest);
        }
    }

    pub fn end_crop_drag(&mut self) {
        if let Some(session) = &mut self.crop_session {
            session.end_drag();
        }
    }

    pub fn is_dragging_crop(&self) -> bool {
        self.crop_session
            .as_ref()
            .is_some_and(CropSession::is_dragging)
    }
}
