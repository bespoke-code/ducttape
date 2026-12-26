//! What an agent reads back: a [`RollReply`] as the content of a tool result.

use serde_json::{json, Map, Value};
use stitch_application::orientation::straightening;
use stitch_application::{
    Adjusted, FrameState, PanoramaState, PhotoEdits, PhotoRef, PhotoView, Picture, Refusal,
    RollReply, RollState, StitchState, Work,
};
use stitch_domain::{ChannelLevels, CropSelection, CurvePoint, PhotoMetadata, ToneCurve};

/// Four digits: enough for every control, and short to read.
const PRECISION: f64 = 10_000.0;
const CHANNELS: [&str; 3] = ["red", "green", "blue"];

/// The result of a `tools/call`.
pub(crate) fn result(reply: Result<RollReply, Refusal>) -> Value {
    match reply {
        Ok(RollReply::State(state)) => success(&[text(&roll(&state))]),
        Ok(RollReply::View(view)) => success(&[image(&view.picture), text(&photo_view(&view))]),
        Ok(RollReply::ContactSheet(sheet)) => success(&[
            image(&sheet.picture),
            text(&json!({"frames_by_row": sheet.rows})),
        ]),
        Ok(RollReply::Adjusted(adjusted)) => success(&[text(&json!({
            "adjusted": adjusted.iter().map(adjustment).collect::<Vec<_>>(),
        }))]),
        Err(refusal) => failure(&refusal.to_string()),
    }
}

fn success(content: &[Value]) -> Value {
    json!({"content": content, "isError": false})
}

/// A result that tells the agent what went wrong.
pub(crate) fn failure(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn text(value: &Value) -> Value {
    json!({"type": "text", "text": value.to_string()})
}

fn image(picture: &Picture) -> Value {
    json!({"type": "image", "data": base64(&picture.jpeg), "mimeType": "image/jpeg"})
}

fn roll(state: &RollState) -> Value {
    let mut value = json!({
        "name": state.name,
        "export_folder_name": state.folder_name,
        "frames": state.frames.iter().map(frame).collect::<Vec<_>>(),
        "panoramas": state.panoramas.iter().map(panorama).collect::<Vec<_>>(),
    });
    if let Some(photo) = state.shown {
        value["on_canvas"] = photo_ref(photo);
    }
    if let Some(message) = &state.message {
        value["message"] = json!(message);
    }
    if state.paused {
        value["paused_by_user"] = json!(true);
    }
    match &state.work {
        None => {}
        Some(Work::WaitingForUser) => {
            value["waiting_for_user"] =
                json!("The user must answer an alert in the ducttape window.");
        }
        Some(Work::Importing { done, total }) => running(&mut value, "import", *done, *total),
        Some(Work::Stitching { done, total }) => running(&mut value, "stitch", *done, *total),
        Some(Work::Exporting { done, total }) => running(&mut value, "export", *done, *total),
    }
    value
}

fn running(value: &mut Value, work: &str, done: usize, total: usize) {
    value["still_running"] = json!({
        "work": work,
        "done": done,
        "total": total,
        "next": "Call get_roll with wait: true.",
    });
}

fn frame(frame: &FrameState) -> Value {
    let mut value = json!({
        "frame": frame.number,
        "file": frame.file,
        "size": frame.size,
    });
    if let Some(id) = frame.panorama {
        value["panorama"] = json!(id);
    }
    details(&mut value, &frame.edits, &frame.metadata);
    value
}

fn panorama(panorama: &PanoramaState) -> Value {
    let mut value = json!({
        "panorama": panorama.id,
        "name": panorama.name,
        "frames": panorama.frames,
        "state": match &panorama.stitch {
            StitchState::NotStitched => "not stitched",
            StitchState::Queued => "queued",
            StitchState::Stitching => "stitching",
            StitchState::Stitched => "stitched",
            StitchState::Failed(_) => "failed",
        },
    });
    if let StitchState::Failed(message) = &panorama.stitch {
        value["error"] = json!(message);
    }
    if let Some(size) = panorama.size {
        value["size"] = json!(size);
        details(&mut value, &panorama.edits, &panorama.metadata);
    }
    value
}

/// Edits and metadata, when there are any.
fn details(value: &mut Value, edits: &PhotoEdits, metadata: &PhotoMetadata) {
    if *edits != PhotoEdits::default() {
        value["edits"] = self::edits(edits);
    }
    let metadata = self::metadata(metadata);
    if !metadata.is_empty() {
        value["metadata"] = Value::Object(metadata);
    }
}

fn photo_view(view: &PhotoView) -> Value {
    json!({
        "photo": photo_ref(view.photo),
        "size": view.size,
        "edits": edits(&view.edits),
        "histogram": channels(view.histogram.clone().map(|steps| {
            steps.into_iter().map(rounded).collect()
        })),
        "tone_range": channels(view.tone_range.map(|(dark, bright)| {
            json!({"darkest": rounded(dark), "brightest": rounded(bright)})
        })),
    })
}

fn adjustment(adjusted: &Adjusted) -> Value {
    json!({
        "photo": photo_ref(adjusted.photo),
        "before": edits(&adjusted.before),
        "after": edits(&adjusted.after),
    })
}

fn photo_ref(photo: PhotoRef) -> Value {
    match photo {
        PhotoRef::Frame(number) => json!({"frame": number}),
        PhotoRef::Panorama(id) => json!({"panorama": id}),
    }
}

/// The edits under the names that `adjust` takes. Only `rotation` differs: it
/// is the sum of all turns and of `straighten`, in degrees clockwise as the
/// viewer sees it.
fn edits(edits: &PhotoEdits) -> Value {
    let settings = &edits.settings;
    let levels = &settings.levels;
    json!({
        "invert": settings.invert,
        "monochrome": settings.monochrome,
        "exposure": rounded(settings.exposure),
        "contrast": rounded(settings.contrast),
        "levels": {
            "red": channel(levels.red),
            "green": channel(levels.green),
            "blue": channel(levels.blue),
            "gray": channel(levels.gray),
        },
        "curves": {
            "red": curve(&settings.curves.red),
            "green": curve(&settings.curves.green),
            "blue": curve(&settings.curves.blue),
            "gray": curve(&settings.curves.gray),
        },
        "rotation": rounded(settings.view_rotation()),
        "straighten": rounded(straightening(settings) as f32),
        "flip_horizontal": settings.flip_horizontal,
        "flip_vertical": settings.flip_vertical,
        "crop": edits.crop.map(area),
    })
}

fn channel(levels: ChannelLevels) -> Value {
    json!({
        "black": rounded(levels.black),
        "white": rounded(levels.white),
        "gamma": rounded(levels.gamma),
    })
}

fn curve(curve: &ToneCurve) -> Value {
    let point = |point: &CurvePoint| json!([rounded(point.x), rounded(point.y)]);
    curve.points().iter().map(point).collect()
}

fn area(area: CropSelection) -> Value {
    json!({
        "left": rounded(area.left),
        "top": rounded(area.top),
        "right": rounded(area.right),
        "bottom": rounded(area.bottom),
    })
}

fn metadata(metadata: &PhotoMetadata) -> Map<String, Value> {
    [
        ("camera", &metadata.camera),
        ("lens", &metadata.lens),
        ("film", &metadata.film),
        ("iso", &metadata.iso),
        ("aperture", &metadata.aperture),
        ("shutter_speed", &metadata.shutter_speed),
        ("focal_length", &metadata.focal_length),
        ("date", &metadata.date),
        ("location", &metadata.location),
        ("notes", &metadata.notes),
    ]
    .into_iter()
    .filter(|(_, text)| !text.is_empty())
    .map(|(name, text)| (name.to_owned(), json!(text)))
    .collect()
}

fn channels(values: [Value; 3]) -> Value {
    CHANNELS
        .into_iter()
        .map(str::to_owned)
        .zip(values)
        .collect::<Map<_, _>>()
        .into()
}

fn rounded(value: f32) -> Value {
    json!((f64::from(value) * PRECISION).round() / PRECISION)
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |index: usize| u32::from(chunk.get(index).copied().unwrap_or_default());
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for digit in 0..4 {
            text.push(if digit <= chunk.len() {
                char::from(DIGITS[(bits >> (18 - 6 * digit)) as usize & 63])
            } else {
                '='
            });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use stitch_domain::{CoreError, EditSettings};

    fn read(result: &Value, index: usize) -> Value {
        serde_json::from_str(result["content"][index]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn base64_matches_the_test_vectors_of_the_standard() {
        for (bytes, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(bytes.as_bytes()), expected);
        }
        assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
    }

    #[test]
    fn a_roll_shows_what_is_there_and_nothing_empty() {
        let frame = |number, invert| FrameState {
            number,
            file: format!("{number}.tif"),
            size: (60, 40),
            panorama: None,
            edits: PhotoEdits {
                settings: EditSettings {
                    invert,
                    exposure: if invert { 0.1 } else { 0.0 },
                    rotation: if invert { 178.5 } else { 0.0 },
                    flip_horizontal: invert,
                    ..EditSettings::default()
                },
                crop: None,
            },
            metadata: PhotoMetadata::default(),
        };
        let state = RollState {
            name: "Lisbon".to_owned(),
            folder_name: "Lisbon".to_owned(),
            frames: vec![frame(1, false), frame(2, true)],
            panoramas: vec![PanoramaState {
                id: 5,
                name: "River".to_owned(),
                frames: vec![1, 2],
                stitch: StitchState::Failed("no overlap".to_owned()),
                size: None,
                edits: PhotoEdits::default(),
                metadata: PhotoMetadata::default(),
            }],
            shown: Some(PhotoRef::Frame(2)),
            work: Some(Work::Stitching { done: 1, total: 3 }),
            message: None,
            paused: false,
        };
        let value = read(&result(Ok(RollReply::State(state))), 0);
        assert_eq!(
            value["frames"][0],
            json!({"frame": 1, "file": "1.tif", "size": [60, 40]})
        );
        assert_eq!(value["frames"][1]["edits"]["exposure"], json!(0.1));
        assert_eq!(value["frames"][1]["edits"]["rotation"], json!(181.5));
        assert_eq!(value["frames"][1]["edits"]["straighten"], json!(1.5));
        assert_eq!(value["frames"][1]["edits"]["flip_horizontal"], json!(true));
        assert_eq!(value["frames"][1]["edits"]["flip_vertical"], json!(false));
        assert_eq!(value["panoramas"][0]["state"], "failed");
        assert_eq!(value["panoramas"][0]["error"], "no overlap");
        assert_eq!(value["on_canvas"], json!({"frame": 2}));
        assert_eq!(value["still_running"]["done"], 1);
        assert!(value.get("paused_by_user").is_none());
    }

    #[test]
    fn a_view_has_the_picture_and_the_histogram() {
        let view = PhotoView {
            photo: PhotoRef::Panorama(1),
            picture: Picture {
                jpeg: b"foo".to_vec(),
                size: (10, 10),
            },
            size: (100, 100),
            edits: PhotoEdits::default(),
            histogram: [vec![0.0, 1.0], vec![0.5, 0.5], vec![1.0, 0.0]],
            tone_range: [(0.25, 0.75), (0.0, 1.0), (0.0, 1.0)],
        };
        let result = result(Ok(RollReply::View(Box::new(view))));
        assert_eq!(
            result["content"][0],
            json!({"type": "image", "data": "Zm9v", "mimeType": "image/jpeg"})
        );
        let value = read(&result, 1);
        assert_eq!(value["histogram"]["red"], json!([0.0, 1.0]));
        assert_eq!(value["tone_range"]["red"]["darkest"], json!(0.25));
    }

    #[test]
    fn a_refusal_is_an_error_result() {
        let result = result(Err(CoreError::UnknownPanorama(4).into()));
        assert_eq!(result["isError"], true);
    }
}
