//! The tools: what an agent reads about them, and how a call becomes a
//! [`RollRequest`].

use std::ops::RangeInclusive;
use std::path::PathBuf;

use serde_json::{json, Value};
use stitch_application::orientation::MAX_STRAIGHTENING;
use stitch_application::{Rendition, RollRequest, ViewRequest};
use stitch_domain::{
    ChannelLevelsChange, CropChange, CurvesChange, EditChange, MetadataChange, SaveFormat,
    BLACK_RANGE, CONTRAST_RANGE, EXPOSURE_RANGE, GAMMA_RANGE, JPEG_QUALITIES, MAX_TONE,
};

use crate::arguments::{required, Arguments, Parsed};

/// How the tools work together. Clients give this to the model.
pub(crate) const INSTRUCTIONS: &str = "\
ducttape turns scans of film into finished photos. These tools work on the roll in its open \
window, and the user sees every change there.

Usual order: import_scans, contact_sheet, group_frames, stitch, view_photo, adjust, export.

- The roll name is also the name of the export folder. If the user did not say how to name the \
roll, ask before you import.
- Frames that show parts of one scene, with overlap, are one panorama. Look at the contact sheet \
to find them. Frames without overlap stay single photos.
- Frame numbers start at 1 and change when frames are removed. Panorama IDs do not change.
- Scans of negatives need invert. After that, set the black and the white point of red, green and \
blue near the tone_range that view_photo gives. This also removes the orange cast of the film. \
Crop the film border first, because it changes the tone range.
- To make midtones brighter and keep the blacks dark, bend the curve and hold the shadows with \
points on the diagonal. The gamma of the levels also lifts the shadows, which looks like haze.
- Photos that are upside down need rotate_right: 2. If text in a photo reads mirrored, the film \
was scanned from the wrong side: use one flip.
- Scans and stitched panoramas are often tilted by a few degrees. Before you crop, always look at \
the uncropped photo for tilt, and use straighten in adjust. Do not cut a bigger border away to hide \
a tilt, because that loses picture. Straighten first, view the uncropped photo again, then crop.
- Stitching joins whole scans. Film borders that overlap the next frame can show as dark lines in \
the panorama. These tools cannot remove them, so tell the user.
- The film base and the arrangement of frames by hand are for the user. If a panorama does not \
stitch, tell the user to use Rough Arrange in the window.
- The user can work on one photo while you work on the others. on_canvas in get_roll is the \
photo that the user looks at. If the user keeps a photo for themself, do not change it.
- Source scans are never changed.";

/// The definitions for `tools/list`, always in this order.
pub(crate) fn definitions() -> Vec<Value> {
    let text = |about: &str| json!({"type": "string", "description": about});
    let flag = |about: &str| json!({"type": "boolean", "description": about});
    let number = |about: &str| json!({"type": "number", "description": about});
    let frames = |about: &str| json!({"type": "array", "items": {"type": "integer", "minimum": 1}, "description": about});
    let turns = |direction: &str| {
        json!({
            "type": "integer",
            "minimum": 1,
            "description": format!(
                "How many times to turn the photo by 90 degrees {direction}, from how it shows \
                 now: 1 is a quarter turn, 2 is a half turn. A second call turns it further. \
                 Turns come before flips. The crop keeps its content. Give rotate_left or \
                 rotate_right, not both."
            ),
        })
    };
    let area = |about: &str| {
        let side = json!({"type": "number", "minimum": 0, "maximum": 1});
        json!({
            "type": "object",
            "description": about,
            "properties": {"left": side, "top": side, "right": side, "bottom": side},
            "required": ["left", "top", "right", "bottom"],
            "additionalProperties": false,
        })
    };
    let points = json!({
        "type": "array",
        "items": {
            "type": "array",
            "items": {"type": "number", "minimum": 0, "maximum": 1},
            "minItems": 2,
            "maxItems": 2,
        },
    });
    let photo = json!({
        "type": "object",
        "description": "Exactly one of: frame, a frame number; panorama, a panorama ID.",
        "properties": {"frame": {"type": "integer", "minimum": 1}, "panorama": {"type": "integer"}},
        "minProperties": 1,
        "maxProperties": 1,
        "additionalProperties": false,
    });
    let photos = json!({"type": "array", "items": photo, "minItems": 1});
    let panorama = json!({"type": "integer", "description": "A panorama ID."});
    let levels = json!({
        "type": "object",
        "properties": {
            "black": {"type": "number", "description": format!("Tone that becomes black, {}.", span(&BLACK_RANGE))},
            "white": {"type": "number", "description": format!("Tone that becomes white, up to {MAX_TONE}.")},
            "gamma": {"type": "number", "description": format!("Midtones, {}. More than 1 is brighter.", span(&GAMMA_RANGE))},
        },
        "additionalProperties": false,
    });

    vec![
        tool(
            "get_roll",
            Effect::Reads,
            "Shows the open roll: its name, frames, panoramas, their stitch state, edits and \
             metadata, the photo on the canvas and running work.",
            json!({"wait": flag("Return when no work runs. Use it after a call that says still_running.")}),
            &[],
        ),
        tool(
            "import_scans",
            Effect::Adds,
            "Adds scans to the open roll. A folder adds the scans in it, in name order. If the \
             user gave no name for the roll, ask before this call.",
            json!({
                "paths": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "Full paths of files and folders."},
                "roll_name": text("Name of the roll. Without it, a new roll gets the name of the folder."),
            }),
            &["paths"],
        ),
        tool(
            "new_roll",
            Effect::Destroys,
            "Starts an empty roll. If the open roll has photos, the user decides in the window, \
             because its edits are lost.",
            json!({"name": text("Name of the new roll.")}),
            &[],
        ),
        tool(
            "rename",
            Effect::Changes,
            "Names the roll, or a panorama. The name of the roll is the name of its export folder.",
            json!({"name": text("The new name."), "panorama": panorama}),
            &["name"],
        ),
        tool(
            "contact_sheet",
            Effect::Reads,
            "Returns one picture with small versions of the scans, to find the frames that belong \
             together. The scans show no edits.",
            json!({"frames": frames("Frame numbers. Without it, all frames.")}),
            &[],
        ),
        tool(
            "group_frames",
            Effect::Changes,
            "Groups frames into a new panorama, or adds them to one. A frame leaves the panorama \
             that it was in. A changed panorama must be stitched again.",
            json!({"frames": frames("Frame numbers."), "panorama": panorama}),
            &["frames"],
        ),
        tool(
            "ungroup_frames",
            Effect::Changes,
            "Takes frames out of their panoramas, so they are single photos again.",
            json!({"frames": frames("Frame numbers.")}),
            &["frames"],
        ),
        tool(
            "remove_frames",
            Effect::Destroys,
            "Takes frames out of the roll. The files stay on disk. The frames after them get new \
             numbers.",
            json!({"frames": frames("Frame numbers.")}),
            &["frames"],
        ),
        tool(
            "stitch",
            Effect::Changes,
            "Stitches panoramas.",
            json!({"panoramas": {"type": "array", "items": {"type": "integer"}, "description": "Panorama IDs. Without it, all that are not stitched."}}),
            &[],
        ),
        tool(
            "view_photo",
            Effect::Reads,
            "Returns a picture of a frame or of a stitched panorama, with its edits, its \
             histogram and its tone_range. The histogram gives the share of the pixels in \
             equal steps from black to white. tone_range is the darkest and brightest tone \
             before levels, for the black and white points.",
            json!({
                "photo": photo,
                "show": {
                    "type": "string",
                    "enum": ["edited", "uncropped", "original"],
                    "description": "edited: as it exports. uncropped: edited, but the whole photo, to choose a crop. original: the scan. Default: edited.",
                },
                "region": area("Shows only this part of the picture in full detail, in shares from 0 to 1."),
            }),
            &["photo"],
        ),
        tool(
            "adjust",
            Effect::Changes,
            "Changes photos. Only the given values change. All photos change, or none if a value \
             is not possible. Returns the edits before and after.",
            json!({
                "photos": photos,
                "invert": flag("Turns a negative into a positive."),
                "monochrome": flag("Black and white."),
                "exposure": number(&format!("Stops, {}.", span(&EXPOSURE_RANGE))),
                "contrast": number(&format!("{}.", span(&CONTRAST_RANGE))),
                "levels": {
                    "type": "object",
                    "description": "Black point, white point and midtones of each channel. gray applies to monochrome photos.",
                    "properties": {"red": levels, "green": levels, "blue": levels, "gray": levels},
                    "additionalProperties": false,
                },
                "curves": {
                    "type": "object",
                    "description": "The tone curve of each channel as a list of [x, y] points. x is the tone after the levels, y the tone that shows, 0 is black and 1 is white. gray applies to monochrome photos. A list replaces all points of its curve, so to add, move or remove a point, take the list from the edits of the photo and give it back changed. A curve needs a point at x 0 and at x 1. An empty list makes it straight: [[0, 0], [1, 1]].",
                    "properties": {"red": points, "green": points, "blue": points, "gray": points},
                    "additionalProperties": false,
                },
                "rotate_left": turns("counterclockwise"),
                "rotate_right": turns("clockwise"),
                "flip_horizontal": flag("true mirrors the photo left to right, false shows it without this flip. true twice is still one flip."),
                "flip_vertical": flag("true mirrors the photo top to bottom, false shows it without this flip. true twice is still one flip."),
                "straighten": number(&format!(
                    "Fine rotation in degrees, {}, in steps as small as 0.1. More than 0 turns the \
                     photo clockwise in the crop, as it shows after turns and flips. That is the \
                     same as a crop rectangle turned counterclockwise. Use it for each photo whose \
                     film frame, or horizon if the frame does not show, is not level. To find the \
                     angle, measure an edge of the film frame in the uncropped picture, in pixels: \
                     if its right end is d lower than its left end over a width of w, give \
                     -57.3 * d / w. If the right end is higher, the value is more than 0. The value \
                     replaces the straighten that the edits show, so add the angle that you still \
                     measure to it. 0 undoes it. A crop turns with the photo and can get smaller. \
                     Without a crop, the photo gets empty corners, so give a crop inside them.",
                    span(&(-MAX_STRAIGHTENING..=MAX_STRAIGHTENING))
                )),
                "crop": area("The part to keep, in shares of the uncropped photo from 0 to 1, after rotation, flips and straighten. Straighten a tilted photo first. Replaces the crop."),
                "remove_crop": flag("Shows the whole photo again."),
            }),
            &["photos"],
        ),
        tool(
            "set_metadata",
            Effect::Changes,
            "Writes down how photos were made. Only the given fields change. An empty text clears \
             a field.",
            {
                let mut properties = json!({"photos": photos});
                for field in METADATA {
                    properties[field] = json!({"type": "string"});
                }
                properties
            },
            &["photos"],
        ),
        tool(
            "export",
            Effect::Changes,
            "Writes the finished photos into a folder with the name of the roll. If files would \
             be replaced, the user decides in the window. Not possible while the user is in \
             crop mode.",
            json!({
                "format": {"type": "string", "enum": ["jpeg", "tiff", "png"]},
                "parent_folder": text("Full path of the folder that gets the roll folder. Default: next to the scans."),
                "jpeg_quality": {"type": "integer", "minimum": JPEG_QUALITIES.start(), "maximum": JPEG_QUALITIES.end()},
            }),
            &["format"],
        ),
    ]
}

const METADATA: [&str; 10] = [
    "camera",
    "lens",
    "film",
    "iso",
    "aperture",
    "shutter_speed",
    "focal_length",
    "date",
    "location",
    "notes",
];

fn span<T: std::fmt::Display>(range: &RangeInclusive<T>) -> String {
    format!("{} to {}", range.start(), range.end())
}

enum Effect {
    Reads,
    Adds,
    Changes,
    Destroys,
}

fn tool(name: &str, effect: Effect, about: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": about,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": {
            "readOnlyHint": matches!(effect, Effect::Reads),
            "destructiveHint": matches!(effect, Effect::Destroys),
            "openWorldHint": false,
        },
    })
}

pub(crate) fn request(tool: &str, arguments: Value) -> Parsed<RollRequest> {
    let mut given = Arguments::new(arguments)?;
    let request = match tool {
        "get_roll" => RollRequest::State {
            wait: given.flag("wait")?.unwrap_or_default(),
        },
        "import_scans" => RollRequest::Import {
            paths: given.list("paths", "a list of paths", |path| {
                path.as_str().map(PathBuf::from)
            })?,
            roll_name: given.text("roll_name")?,
        },
        "new_roll" => RollRequest::NewRoll {
            name: given.text("name")?,
        },
        "rename" => RollRequest::Rename {
            panorama: given.whole("panorama")?,
            name: required("name", given.text("name")?)?,
        },
        "contact_sheet" => RollRequest::ContactSheet {
            frames: given.wholes("frames")?,
        },
        "group_frames" => RollRequest::Group {
            frames: given.wholes("frames")?,
            panorama: given.whole("panorama")?,
        },
        "ungroup_frames" => RollRequest::Ungroup {
            frames: given.wholes("frames")?,
        },
        "remove_frames" => RollRequest::Remove {
            frames: given.wholes("frames")?,
        },
        "stitch" => RollRequest::Stitch {
            panoramas: given.wholes("panoramas")?,
        },
        "view_photo" => RollRequest::View(ViewRequest {
            photo: required("photo", given.photo("photo")?)?,
            rendition: match given.text("show")?.as_deref() {
                None | Some("edited") => Rendition::Edited,
                Some("uncropped") => Rendition::Uncropped,
                Some("original") => Rendition::Original,
                Some(_) => return Err("show must be edited, uncropped or original".to_owned()),
            },
            region: given.area("region")?,
        }),
        "adjust" => RollRequest::Adjust {
            photos: given.photos("photos")?,
            change: edit_change(&mut given)?,
            straightening: given.number("straighten")?,
            crop: match (given.area("crop")?, given.flag("remove_crop")?) {
                (Some(_), Some(true)) => {
                    return Err("give crop or remove_crop, not both".to_owned())
                }
                (Some(area), _) => CropChange::To(area),
                (None, Some(true)) => CropChange::Remove,
                (None, _) => CropChange::Keep,
            },
        },
        "set_metadata" => RollRequest::Describe {
            photos: given.photos("photos")?,
            change: MetadataChange {
                camera: given.text("camera")?,
                lens: given.text("lens")?,
                film: given.text("film")?,
                iso: given.text("iso")?,
                aperture: given.text("aperture")?,
                shutter_speed: given.text("shutter_speed")?,
                focal_length: given.text("focal_length")?,
                date: given.text("date")?,
                location: given.text("location")?,
                notes: given.text("notes")?,
            },
        },
        "export" => RollRequest::Export {
            parent: given.text("parent_folder")?.map(PathBuf::from),
            format: match required("format", given.text("format")?)?.as_str() {
                "jpeg" => SaveFormat::Jpeg,
                "tiff" => SaveFormat::Tiff,
                "png" => SaveFormat::Png,
                _ => return Err("format must be jpeg, tiff or png".to_owned()),
            },
            jpeg_quality: given.whole("jpeg_quality")?,
        },
        _ => return Err(format!("there is no tool {tool:?}")),
    };
    given.finish()?;
    Ok(request)
}

fn edit_change(given: &mut Arguments) -> Parsed<EditChange> {
    let mut change = EditChange {
        invert: given.flag("invert")?,
        monochrome: given.flag("monochrome")?,
        exposure: given.number("exposure")?,
        contrast: given.number("contrast")?,
        quarter_turns: quarter_turns(given)?,
        flip_horizontal: given.flag("flip_horizontal")?,
        flip_vertical: given.flag("flip_vertical")?,
        ..EditChange::default()
    };
    if let Some(mut levels) = given.object("levels")? {
        change.red = channel(&mut levels, "red")?;
        change.green = channel(&mut levels, "green")?;
        change.blue = channel(&mut levels, "blue")?;
        change.gray = channel(&mut levels, "gray")?;
        levels.finish()?;
    }
    if let Some(mut curves) = given.object("curves")? {
        change.curves = CurvesChange {
            red: curves.points("red")?,
            green: curves.points("green")?,
            blue: curves.points("blue")?,
            gray: curves.points("gray")?,
        };
        curves.finish()?;
    }
    Ok(change)
}

/// Clockwise turns of 90 degrees.
fn quarter_turns(given: &mut Arguments) -> Parsed<i32> {
    let left = given.whole::<u8>("rotate_left")?;
    let right = given.whole::<u8>("rotate_right")?;
    match (left, right) {
        (Some(_), Some(_)) => Err("give rotate_left or rotate_right, not both".to_owned()),
        (Some(turns), None) => Ok(-i32::from(turns)),
        (None, turns) => Ok(turns.map_or(0, i32::from)),
    }
}

fn channel(levels: &mut Arguments, name: &str) -> Parsed<ChannelLevelsChange> {
    let Some(mut given) = levels.object(name)? else {
        return Ok(ChannelLevelsChange::default());
    };
    let change = ChannelLevelsChange {
        black: given.number("black")?,
        white: given.number("white")?,
        gamma: given.number("gamma")?,
    };
    given.finish()?;
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;
    use stitch_application::PhotoRef;
    use stitch_domain::{CropSelection, CurvePoint};

    #[test]
    fn every_listed_tool_can_be_called() {
        for definition in definitions() {
            let name = definition["name"].as_str().unwrap();
            let schema = &definition["inputSchema"];
            let mut arguments = json!({});
            for field in schema["required"].as_array().unwrap() {
                let field = field.as_str().unwrap();
                assert!(schema["properties"][field].is_object(), "{name} {field}");
                arguments[field] = match field {
                    "paths" => json!(["/scans"]),
                    "frames" => json!([1, 2]),
                    "photos" => json!([{"frame": 1}]),
                    "photo" => json!({"panorama": 1}),
                    "format" => json!("tiff"),
                    _ => json!("Lisbon"),
                };
            }
            request(name, arguments).unwrap_or_else(|error| panic!("{name}: {error}"));
        }
    }

    /// The film base and the arrangement by hand are for the user.
    #[test]
    fn the_film_base_and_the_arrangement_are_not_available() {
        assert!(request("arrange", json!({})).is_err());
        let base = json!({"photos": [{"frame": 1}], "film_base": "auto"});
        assert!(request("adjust", base).is_err());
    }

    #[test]
    fn an_adjustment_carries_only_the_given_values() {
        let arguments = json!({
            "photos": [{"frame": 3}, {"panorama": 7}],
            "invert": true,
            "contrast": -0.25,
            "rotate_left": 1,
            "flip_horizontal": true,
            "flip_vertical": false,
            "straighten": -1.5,
            "levels": {"blue": {"black": 0.5}},
            "curves": {"red": [], "gray": [[0, 0.25], [1, 1]]},
            "crop": {"left": 0, "top": 0.25, "right": 1, "bottom": 0.75},
        });
        let change = EditChange {
            invert: Some(true),
            contrast: Some(-0.25),
            quarter_turns: -1,
            flip_horizontal: Some(true),
            flip_vertical: Some(false),
            blue: ChannelLevelsChange {
                black: Some(0.5),
                ..ChannelLevelsChange::default()
            },
            curves: CurvesChange {
                red: Some(Vec::new()),
                gray: Some(vec![
                    CurvePoint { x: 0.0, y: 0.25 },
                    CurvePoint { x: 1.0, y: 1.0 },
                ]),
                ..CurvesChange::default()
            },
            ..EditChange::default()
        };
        assert_eq!(
            request("adjust", arguments),
            Ok(RollRequest::Adjust {
                photos: vec![PhotoRef::Frame(3), PhotoRef::Panorama(7)],
                change,
                straightening: Some(-1.5),
                crop: CropChange::To(CropSelection {
                    left: 0.0,
                    top: 0.25,
                    right: 1.0,
                    bottom: 0.75,
                }),
            })
        );
    }

    #[test]
    fn wrong_arguments_are_errors() {
        for (tool, arguments) in [
            ("get_roll", json!([])),
            ("get_roll", json!({"wait": "yes"})),
            ("get_roll", json!({"wiat": true})),
            ("group_frames", json!({"frames": [1.5]})),
            ("group_frames", json!({"frames": [-1]})),
            ("view_photo", json!({})),
            ("view_photo", json!({"photo": {"frame": 1, "panorama": 1}})),
            ("view_photo", json!({"photo": {"frame": 1}, "show": "all"})),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "levels": {"cyan": {}}}),
            ),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "crop": {"left": 0.1}}),
            ),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "remove_crop": true,
                       "crop": {"left": 0, "top": 0, "right": 1, "bottom": 1}}),
            ),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "rotate_right": 0.5}),
            ),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "straighten": "1.5"}),
            ),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "rotate_left": 1, "rotate_right": 1}),
            ),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "curves": {"gray": [[0]]}}),
            ),
            (
                "adjust",
                json!({"photos": [{"frame": 1}], "curves": {"cyan": []}}),
            ),
            ("export", json!({"format": "gif"})),
        ] {
            assert!(request(tool, arguments.clone()).is_err(), "{arguments}");
        }
    }
}
