//! Turns and straightens a photo as the viewer sees it.
//!
//! Every function takes the edits of a photo and returns the new ones.

use stitch_domain::{normalized_rotation, EditSettings};

/// Largest straightening to each side, in degrees. At 45 the nearest quarter
/// turn would be the next one.
pub const MAX_STRAIGHTENING: f64 = 44.9;

/// A quarter turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// Counterclockwise.
    Left,
    /// Clockwise.
    Right,
}

/// The clockwise angle after a quarter turn from `degrees`. Turns have no end
/// stop: they continue through a full turn in both directions.
pub fn quarter_turn(degrees: f32, turn: Turn) -> f32 {
    normalized_rotation(match turn {
        Turn::Left => degrees - 90.0,
        Turn::Right => degrees + 90.0,
    })
}

/// Gives the photo a quarter turn and keeps its straightening.
pub fn turned(mut edits: EditSettings, turn: Turn) -> EditSettings {
    edits.set_view_rotation(quarter_turn(edits.view_rotation(), turn));
    edits
}

/// Clockwise degrees from the nearest quarter turn.
pub fn straightening(edits: &EditSettings) -> f64 {
    f64::from(edits.view_rotation() - nearest_quarter(edits))
}

/// Turns the photo to `degrees` from its nearest quarter turn, up to
/// [`MAX_STRAIGHTENING`].
pub fn straightened(mut edits: EditSettings, degrees: f64) -> EditSettings {
    let degrees = degrees.clamp(-MAX_STRAIGHTENING, MAX_STRAIGHTENING);
    edits.set_view_rotation(nearest_quarter(&edits) + degrees as f32);
    edits
}

fn nearest_quarter(edits: &EditSettings) -> f32 {
    (edits.view_rotation() / 90.0).round() * 90.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen_at(degrees: f32, flip_horizontal: bool) -> EditSettings {
        let mut edits = EditSettings {
            flip_horizontal,
            ..EditSettings::default()
        };
        edits.set_view_rotation(degrees);
        edits
    }

    #[test]
    fn quarter_turns_continue_through_a_full_turn_both_ways() {
        for mirrored in [false, true] {
            for (turn, views) in [
                (Turn::Left, [270.0, 180.0, 90.0, 0.0, 270.0]),
                (Turn::Right, [90.0, 180.0, 270.0, 0.0, 90.0]),
            ] {
                let mut edits = seen_at(0.0, mirrored);
                for view in views {
                    edits = turned(edits, turn);
                    assert_eq!(edits.view_rotation(), view);
                }
            }
        }
    }

    #[test]
    fn quarter_turns_keep_the_straightening() {
        let edits = turned(seen_at(3.0, false), Turn::Left);
        assert_eq!(edits.view_rotation(), 273.0);
        assert_eq!(straightening(&edits), 3.0);
        assert_eq!(turned(edits, Turn::Right).view_rotation(), 3.0);
    }

    #[test]
    fn straightening_starts_at_the_nearest_quarter_turn() {
        for mirrored in [false, true] {
            for (view, fine) in [(0.0, 0.0), (95.0, 5.0), (175.0, -5.0), (350.0, -10.0)] {
                assert_eq!(straightening(&seen_at(view, mirrored)), fine);
            }
            let edits = straightened(seen_at(350.0, mirrored), 10.0);
            assert_eq!(edits.view_rotation(), 10.0);
            let edits = straightened(edits, -5.0);
            assert_eq!(edits.view_rotation(), 355.0);
            assert_eq!(straightened(edits, 0.0).view_rotation(), 0.0);
        }
    }

    #[test]
    fn the_largest_straightening_stays_at_its_quarter_turn() {
        for mirrored in [false, true] {
            for quarter in [0.0, 90.0, 180.0, 270.0] {
                for degrees in [-45.0, 45.0] {
                    let once = straightened(seen_at(quarter, mirrored), degrees);
                    let twice = straightened(once.clone(), degrees);
                    assert_eq!(twice.view_rotation(), once.view_rotation());
                    assert_eq!(straightened(twice, 0.0).view_rotation(), quarter);
                }
            }
        }
    }
}
