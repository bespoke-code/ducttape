//! Which roll commands the user can run now. A UI enables its menu items,
//! buttons and shortcuts from these answers.

use stitch_domain::ImageId;

use crate::workbench::Workbench;

impl Workbench {
    pub fn can_start_new_roll(&self) -> bool {
        !self.document.roll.is_empty() && !self.is_busy()
    }

    pub fn can_add_scans(&self) -> bool {
        !self.is_busy()
    }

    /// Crop mode blocks every export: its turns, flips and selection are not
    /// confirmed yet.
    pub fn can_export_roll(&self) -> bool {
        !self.document.roll.is_empty() && !self.is_busy() && !self.is_cropping()
    }

    pub fn can_export_photo(&self) -> bool {
        self.has_preview() && !self.is_busy() && !self.is_cropping()
    }

    /// True when `frames` can become a new panorama.
    pub fn can_group(&self, frames: &[ImageId]) -> bool {
        frames.len() >= 2 && !self.is_busy()
    }

    pub fn can_stitch_all(&self) -> bool {
        !self.is_busy() && !self.unstitched_panoramas().is_empty()
    }

    pub fn can_arrange(&self) -> bool {
        self.arrange_frames().len() > 1 && !self.is_busy()
    }

    pub fn can_remove(&self, frames: &[ImageId]) -> bool {
        !frames.is_empty() && !self.is_busy()
    }

    /// True when the shown photo can be adjusted, cropped or compared with
    /// its original.
    pub fn can_edit(&self) -> bool {
        self.has_preview()
    }

    pub fn can_show_panorama(&self) -> bool {
        self.result().is_some()
    }
}

#[cfg(test)]
mod tests {
    use stitch_domain::StitchProgress;

    use crate::fixtures::*;
    use crate::*;

    #[test]
    fn an_empty_roll_only_takes_scans() {
        let workbench = Workbench::new();
        assert!(workbench.can_add_scans());
        assert!(!workbench.can_start_new_roll());
        assert!(!workbench.can_export_roll());
        assert!(!workbench.can_export_photo());
        assert!(!workbench.can_stitch_all());
        assert!(!workbench.can_arrange());
        assert!(!workbench.can_edit());
        assert!(!workbench.can_show_panorama());
        assert!(!workbench.can_remove(&[]));
    }

    #[test]
    fn a_roll_of_frames_can_be_grouped_arranged_and_exported() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        assert!(workbench.can_start_new_roll());
        assert!(workbench.can_export_roll());
        assert!(workbench.can_export_photo());
        assert!(workbench.can_edit());
        assert!(workbench.can_arrange());
        assert!(workbench.can_group(&ids[..2]));
        assert!(!workbench.can_group(&ids[..1]));
        assert!(workbench.can_remove(&ids[..1]));
        assert!(!workbench.can_remove(&[]));
        assert!(!workbench.can_stitch_all());
        assert!(!workbench.can_show_panorama());

        let id = workbench.group_frames(&ids[..2]).unwrap();
        assert!(workbench.can_stitch_all());
        assert!(workbench.can_arrange());
        stitch_panorama(&mut workbench, id);
        assert!(!workbench.can_stitch_all());
        assert!(workbench.can_show_panorama());
    }

    #[test]
    fn crop_mode_blocks_exports_until_it_closes() {
        let repo = repo_with(1);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        let closings: [fn(&mut Workbench); 2] = [Workbench::cancel_crop, |workbench| {
            workbench.finish_crop(None)
        }];
        for close in closings {
            workbench.begin_crop();
            turn_to(&mut workbench, 90.0);
            assert!(!workbench.can_export_roll());
            assert!(!workbench.can_export_photo());
            assert!(workbench.can_edit());
            close(&mut workbench);
            assert!(workbench.can_export_roll());
            assert!(workbench.can_export_photo());
        }
    }

    #[test]
    fn arranging_needs_two_frames_in_the_active_panorama() {
        let repo = repo_with(4);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 1);
        assert!(!workbench.can_arrange());
        workbench.clear();
        add(&mut workbench, &repo, 4);
        let ids = frame_ids(&workbench);
        workbench.group_frames(&ids[..2]).unwrap();
        workbench.group_frames(&ids[2..]).unwrap();
        assert!(workbench.can_arrange());
        // The active panorama dissolves with one frame left, and the other
        // panorama is not active.
        workbench.make_single(&ids[3..]).unwrap();
        assert_eq!(workbench.active_panorama(), None);
        assert!(!workbench.can_arrange());
    }

    #[test]
    fn a_running_stitch_blocks_every_roll_command() {
        let repo = repo_with(3);
        let mut workbench = Workbench::new();
        add(&mut workbench, &repo, 3);
        let ids = frame_ids(&workbench);
        workbench.group_frames(&ids[..2]).unwrap();
        workbench.begin_stitch().unwrap();
        workbench.report_progress(StitchProgress {
            current: 1,
            total: 2,
        });
        assert!(!workbench.can_add_scans());
        assert!(!workbench.can_start_new_roll());
        assert!(!workbench.can_export_roll());
        assert!(!workbench.can_export_photo());
        assert!(!workbench.can_group(&ids));
        assert!(!workbench.can_stitch_all());
        assert!(!workbench.can_arrange());
        assert!(!workbench.can_remove(&ids));
        // The user can go on with a frame.
        workbench.select_image(frame_ids(&workbench)[0]).unwrap();
        assert!(workbench.can_edit());
    }
}
