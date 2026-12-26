//! Partial changes of edits and metadata: what is not named stays as it is.
//! A value out of range is an error here, because who asks must know that it
//! was not applied.

use std::ops::RangeInclusive;

use crate::edit::{CropSelection, EditSettings, CONTRAST_RANGE, EXPOSURE_RANGE};
use crate::levels::{
    ChannelLevels, CurvePoint, Curves, ToneCurve, BLACK_RANGE, GAMMA_RANGE, MAX_TONE,
    MIN_LEVELS_SPAN,
};
use crate::{CoreError, CoreResult, PhotoMetadata};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelLevelsChange {
    pub black: Option<f32>,
    pub white: Option<f32>,
    pub gamma: Option<f32>,
}

impl ChannelLevelsChange {
    fn apply(self, levels: ChannelLevels) -> CoreResult<ChannelLevels> {
        let black = checked("black", self.black, levels.black, BLACK_RANGE)?;
        let white = checked(
            "white",
            self.white,
            levels.white,
            black + MIN_LEVELS_SPAN..=MAX_TONE,
        )?;
        // A new black point can pass the white point that was there.
        if white < black + MIN_LEVELS_SPAN {
            return Err(CoreError::InvalidValue(format!(
                "black {black} is not below white {white}"
            )));
        }
        Ok(ChannelLevels {
            black,
            white,
            gamma: checked("gamma", self.gamma, levels.gamma, GAMMA_RANGE)?,
        })
    }
}

/// New points for the tone curves. A list replaces all points of its curve,
/// and an empty list makes the curve straight.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurvesChange {
    pub red: Option<Vec<CurvePoint>>,
    pub green: Option<Vec<CurvePoint>>,
    pub blue: Option<Vec<CurvePoint>>,
    pub gray: Option<Vec<CurvePoint>>,
}

impl CurvesChange {
    fn apply(&self, curves: &mut Curves) -> CoreResult<()> {
        for (points, curve) in [
            (&self.red, &mut curves.red),
            (&self.green, &mut curves.green),
            (&self.blue, &mut curves.blue),
            (&self.gray, &mut curves.gray),
        ] {
            if let Some(points) = points {
                *curve = ToneCurve::through(points.clone())?;
            }
        }
        Ok(())
    }
}

/// A change of the crop, in shares of the whole photo.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CropChange {
    #[default]
    Keep,
    Remove,
    To(CropSelection),
}

/// A change of the tones, the rotation and the flips.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditChange {
    pub invert: Option<bool>,
    pub monochrome: Option<bool>,
    pub exposure: Option<f32>,
    pub contrast: Option<f32>,
    pub red: ChannelLevelsChange,
    pub green: ChannelLevelsChange,
    pub blue: ChannelLevelsChange,
    pub gray: ChannelLevelsChange,
    pub curves: CurvesChange,
    /// Turns of 90 degrees from how the viewer sees the photo now, before
    /// new flips. More than 0 is clockwise.
    pub quarter_turns: i32,
    pub flip_horizontal: Option<bool>,
    pub flip_vertical: Option<bool>,
}

impl EditChange {
    /// The crop keeps its content when the photo turns or mirrors.
    pub fn apply(&self, edits: &EditSettings) -> CoreResult<EditSettings> {
        let mut changed = edits.clone();
        changed.invert = self.invert.unwrap_or(edits.invert);
        changed.monochrome = self.monochrome.unwrap_or(edits.monochrome);
        changed.exposure = checked("exposure", self.exposure, edits.exposure, EXPOSURE_RANGE)?;
        changed.contrast = checked("contrast", self.contrast, edits.contrast, CONTRAST_RANGE)?;
        changed.levels.red = self.red.apply(edits.levels.red)?;
        changed.levels.green = self.green.apply(edits.levels.green)?;
        changed.levels.blue = self.blue.apply(edits.levels.blue)?;
        changed.levels.gray = self.gray.apply(edits.levels.gray)?;
        self.curves.apply(&mut changed.curves)?;
        let turns = self.quarter_turns.rem_euclid(4);
        if turns != 0 {
            changed.set_view_rotation(edits.view_rotation() + 90.0 * turns as f32);
        }
        changed.flip_horizontal = self.flip_horizontal.unwrap_or(edits.flip_horizontal);
        changed.flip_vertical = self.flip_vertical.unwrap_or(edits.flip_vertical);
        Ok(changed)
    }
}

/// The new value when there is one and it is in `range`, else the old value.
fn checked(name: &str, new: Option<f32>, old: f32, range: RangeInclusive<f32>) -> CoreResult<f32> {
    match new {
        None => Ok(old),
        Some(value) if range.contains(&value) => Ok(value),
        Some(value) => Err(CoreError::InvalidValue(format!(
            "{name} {value} is not between {} and {}",
            range.start(),
            range.end()
        ))),
    }
}

/// A change of the metadata. An empty text clears the field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetadataChange {
    pub camera: Option<String>,
    pub lens: Option<String>,
    pub film: Option<String>,
    pub iso: Option<String>,
    pub aperture: Option<String>,
    pub shutter_speed: Option<String>,
    pub focal_length: Option<String>,
    pub date: Option<String>,
    pub location: Option<String>,
    pub notes: Option<String>,
}

impl MetadataChange {
    pub fn apply(&self, metadata: PhotoMetadata) -> PhotoMetadata {
        let or = |new: &Option<String>, old: String| new.clone().unwrap_or(old);
        PhotoMetadata {
            camera: or(&self.camera, metadata.camera),
            lens: or(&self.lens, metadata.lens),
            film: or(&self.film, metadata.film),
            iso: or(&self.iso, metadata.iso),
            aperture: or(&self.aperture, metadata.aperture),
            shutter_speed: or(&self.shutter_speed, metadata.shutter_speed),
            focal_length: or(&self.focal_length, metadata.focal_length),
            date: or(&self.date, metadata.date),
            location: or(&self.location, metadata.location),
            notes: or(&self.notes, metadata.notes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Histogram;

    #[test]
    fn only_the_named_values_change() {
        let edits = EditSettings {
            exposure: 0.5,
            film_base: Some([190, 140, 100]),
            ..EditSettings::default()
        };
        let change = EditChange {
            invert: Some(true),
            red: ChannelLevelsChange {
                black: Some(0.1),
                ..ChannelLevelsChange::default()
            },
            ..EditChange::default()
        };
        let mut expected = edits.clone();
        expected.invert = true;
        expected.levels.red.black = 0.1;
        assert_eq!(change.apply(&edits), Ok(expected));
    }

    #[test]
    fn values_out_of_range_are_errors() {
        let edits = EditSettings::default();
        let levels = |black, white, gamma| EditChange {
            blue: ChannelLevelsChange {
                black,
                white,
                gamma,
            },
            ..EditChange::default()
        };
        for change in [
            EditChange {
                exposure: Some(6.1),
                ..EditChange::default()
            },
            EditChange {
                contrast: Some(f32::NAN),
                ..EditChange::default()
            },
            levels(Some(-0.1), None, None),
            levels(Some(0.5), Some(0.4), None),
            levels(None, None, Some(0.0)),
        ] {
            assert!(
                matches!(change.apply(&edits), Err(CoreError::InvalidValue(_))),
                "{change:?}"
            );
        }
        let narrow = levels(None, Some(0.3), None).apply(&edits).unwrap();
        assert!(levels(Some(0.5), None, None).apply(&narrow).is_err());
        assert!(levels(Some(0.5), Some(0.9), None).apply(&narrow).is_ok());
    }

    #[test]
    fn new_points_replace_the_curve_and_no_points_make_it_straight() {
        let point = |x, y| CurvePoint { x, y };
        let bend = |points: &[CurvePoint]| EditChange {
            curves: CurvesChange {
                gray: Some(points.to_vec()),
                ..CurvesChange::default()
            },
            ..EditChange::default()
        };
        let ends = [point(0.0, 0.0), point(1.0, 1.0)];
        let first = [ends[1], point(0.25, 0.2), ends[0]];
        let bent = bend(&first).apply(&EditSettings::default()).unwrap();
        assert_eq!(bent.curves.gray.points(), [ends[0], first[1], ends[1]]);
        assert_eq!(EditChange::default().apply(&bent).as_ref(), Ok(&bent));

        let second = [ends[0], point(0.5, 0.6), point(0.7, 0.8), ends[1]];
        let again = bend(&second).apply(&bent).unwrap();
        assert_eq!(again.curves.gray.points(), second);
        assert_eq!(bend(&[]).apply(&again), Ok(EditSettings::default()));

        for wrong in [
            vec![ends[0]],
            vec![ends[0], point(0.5, 0.5)],
            vec![point(0.5, 0.5), ends[1]],
            vec![ends[0], point(0.5, 1.1), ends[1]],
            vec![ends[0], point(0.5, f32::NAN), ends[1]],
            vec![ends[0], point(0.5, 0.4), point(0.5, 0.6), ends[1]],
        ] {
            assert!(bend(&wrong).apply(&bent).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn quarter_turns_add_to_the_rotation_that_the_viewer_sees() {
        let turned = |edits: &EditSettings, quarter_turns| {
            let change = EditChange {
                quarter_turns,
                ..EditChange::default()
            };
            change.apply(edits).unwrap()
        };
        for flip_vertical in [false, true] {
            let mut edits = EditSettings {
                flip_vertical,
                ..EditSettings::default()
            };
            // Straightened by hand before.
            edits.set_view_rotation(2.0);
            for (turns, expected) in [(1, 92.0), (2, 182.0), (-1, 272.0), (5, 92.0)] {
                let after = turned(&edits, turns);
                assert_eq!(after.view_rotation(), expected, "{turns} {flip_vertical}");
                assert_eq!(after.flip_vertical, flip_vertical);
            }
            assert_eq!(turned(&edits, 4), edits);
            assert_eq!(turned(&turned(&edits, 1), -1), edits);
        }
    }

    #[test]
    fn a_new_flip_mirrors_the_turned_photo() {
        let change = EditChange {
            quarter_turns: 1,
            flip_horizontal: Some(true),
            ..EditChange::default()
        };
        let expected = EditSettings {
            rotation: 90.0,
            flip_horizontal: true,
            ..EditSettings::default()
        };
        assert_eq!(change.apply(&EditSettings::default()), Ok(expected));
    }

    #[test]
    fn a_metadata_change_keeps_and_clears_fields() {
        let before = PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            notes: "wrong".to_owned(),
            ..PhotoMetadata::default()
        };
        let after = MetadataChange {
            film: Some("Portra 400".to_owned()),
            notes: Some(String::new()),
            ..MetadataChange::default()
        }
        .apply(before);
        assert_eq!(after.camera, "Nikon FM2");
        assert_eq!(after.film, "Portra 400");
        assert!(after.notes.is_empty());
    }

    #[test]
    fn a_histogram_gives_its_shares_and_its_tone_range() {
        let mut histogram = Histogram::default();
        histogram.red[0] = 1.0;
        histogram.red[51] = 499.0;
        histogram.red[204] = 500.0;
        let [red, green, _] = histogram.binned(4);
        assert_eq!(red, [0.5, 0.0, 0.0, 0.5]);
        assert_eq!(green, [0.0; 4]);
        assert_eq!(histogram.tone_range(0.002)[0], (0.2, 0.8));
        assert_eq!(histogram.tone_range(0.0)[0], (0.0, 0.8));
    }
}
