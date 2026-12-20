//! Descriptive metadata as EXIF.
//!
//! The `image` encoders put the TIFF block into the PNG, JPEG or WebP
//! container, and the `exif` reader finds it in any of these and in TIFF.

use std::io::Cursor;

use exif::experimental::Writer;
use exif::{Exif, Field, In, Rational, Tag, Value};
use stitch_domain::PhotoMetadata;

/// The EXIF block (a little-endian TIFF structure) for `metadata`.
pub(crate) fn exif_block(metadata: &PhotoMetadata) -> Option<Vec<u8>> {
    let mut fields = Vec::new();
    let mut ascii = |tag, value: &str| {
        let value = value.trim();
        if !value.is_empty() {
            fields.push(field(tag, Value::Ascii(vec![value.as_bytes().to_vec()])));
        }
    };
    ascii(Tag::ImageDescription, &metadata.summary());
    let camera = metadata.camera.trim();
    ascii(
        Tag::Make,
        camera.split_whitespace().next().unwrap_or_default(),
    );
    ascii(Tag::Model, camera);
    ascii(Tag::Software, "scan-to-img");
    let datetime = exif_datetime(&metadata.date).unwrap_or_default();
    ascii(Tag::DateTime, &datetime);
    ascii(Tag::DateTimeOriginal, &datetime);
    ascii(Tag::LensModel, &metadata.lens);

    let rationals = [
        (Tag::ExposureTime, parse_exposure(&metadata.shutter_speed)),
        (Tag::FNumber, parse_aperture(&metadata.aperture)),
        (Tag::FocalLength, parse_focal_length(&metadata.focal_length)),
    ];
    for (tag, value) in rationals {
        if let Some((num, denom)) = value {
            fields.push(field(tag, Value::Rational(vec![Rational { num, denom }])));
        }
    }
    if let Some(iso) = parse_iso(&metadata.iso) {
        let iso = iso.min(u32::from(u16::MAX)) as u16;
        fields.push(field(Tag::PhotographicSensitivity, Value::Short(vec![iso])));
    }
    let comment = labeled_comment(metadata);
    if !comment.is_empty() {
        let data = [b"ASCII\0\0\0".as_slice(), comment.as_bytes()].concat();
        fields.push(field(Tag::UserComment, Value::Undefined(data, 0)));
    }

    let mut writer = Writer::new();
    for field in &fields {
        writer.push_field(field);
    }
    let mut block = Cursor::new(Vec::new());
    writer.write(&mut block, true).ok()?;
    Some(block.into_inner())
}

fn field(tag: Tag, value: Value) -> Field {
    Field {
        tag,
        ifd_num: In::PRIMARY,
        value,
    }
}

/// Reads descriptive metadata from PNG, JPEG, WebP or TIFF bytes.
pub(crate) fn extract_metadata(bytes: &[u8]) -> PhotoMetadata {
    exif::Reader::new()
        .read_from_container(&mut Cursor::new(bytes))
        .map(|exif| read_metadata(&exif))
        .unwrap_or_default()
}

fn read_metadata(exif: &Exif) -> PhotoMetadata {
    let value = |tag| exif.get_field(tag, In::PRIMARY).map(|field| &field.value);
    let ascii = |tag| match value(tag)? {
        Value::Ascii(parts) => {
            let text = String::from_utf8_lossy(parts.first()?).trim().to_owned();
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    };
    let rationals = |tag| match value(tag)? {
        Value::Rational(values) => Some(values.iter().map(|r| (r.num, r.denom)).collect()),
        Value::SRational(values) => Some(
            values
                .iter()
                .map(|r| (r.num as u32, r.denom as u32))
                .collect::<Vec<_>>(),
        ),
        _ => None,
    };
    let first_rational = |tag| {
        rationals(tag)?
            .first()
            .copied()
            .filter(|&(num, denom)| num != 0 && denom != 0)
    };

    let comment = match value(Tag::UserComment) {
        Some(Value::Undefined(bytes, _)) => user_comment(bytes, exif.little_endian()),
        _ => None,
    };
    let mut metadata = match comment {
        Some(comment) => {
            let parsed = parse_labeled_comment(&comment);
            if parsed.is_empty() {
                PhotoMetadata {
                    notes: comment,
                    ..PhotoMetadata::default()
                }
            } else {
                parsed
            }
        }
        None => PhotoMetadata {
            notes: ascii(Tag::ImageDescription).unwrap_or_default(),
            ..PhotoMetadata::default()
        },
    };

    if let Some(camera) = camera(ascii(Tag::Make), ascii(Tag::Model)) {
        metadata.camera = camera;
    }
    if let Some(lens) = ascii(Tag::LensModel).or_else(|| lens(&rationals(Tag::LensSpecification)?))
    {
        metadata.lens = lens;
    }
    let iso = [
        Tag::PhotographicSensitivity,
        Tag::ISOSpeed,
        Tag::RecommendedExposureIndex,
    ]
    .into_iter()
    .find_map(|tag| value(tag)?.get_uint(0).filter(|&iso| iso > 0));
    if let Some(iso) = iso {
        metadata.iso = iso.to_string();
    }
    if let Some((num, denom)) = first_rational(Tag::FNumber) {
        metadata.aperture = format!("f/{}", format_decimal(num, denom));
    }
    if let Some((num, denom)) = first_rational(Tag::ExposureTime) {
        metadata.shutter_speed = format_exposure(num, denom);
    }
    if let Some((num, denom)) = first_rational(Tag::FocalLength) {
        metadata.focal_length = format!("{} mm", format_decimal(num, denom));
    }
    let date = [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime]
        .into_iter()
        .find_map(|tag| normalize_date(&ascii(tag)?));
    if let Some(date) = date {
        metadata.date = date;
    }
    metadata
}

fn user_comment(bytes: &[u8], little_endian: bool) -> Option<String> {
    let trim = |text: &str| {
        text.trim_matches(|character: char| character == '\0' || character.is_whitespace())
            .to_owned()
    };
    let text = if let Some(rest) = bytes.strip_prefix(b"ASCII\0\0\0") {
        trim(&String::from_utf8_lossy(rest))
    } else if let Some(rest) = bytes.strip_prefix(b"UNICODE\0") {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&unit| match little_endian {
                true => u16::from_le_bytes(unit),
                false => u16::from_be_bytes(unit),
            })
            .take_while(|&unit| unit != 0)
            .collect();
        trim(&String::from_utf16_lossy(&units))
    } else {
        trim(&String::from_utf8_lossy(bytes))
    };
    (!text.is_empty()).then_some(text)
}

/// The camera name from make and model, without repeating a make that the
/// model already starts with.
fn camera(make: Option<String>, model: Option<String>) -> Option<String> {
    match (make, model) {
        (Some(make), Some(model)) => {
            let first_make = make.split_whitespace().next().unwrap_or_default();
            if model
                .to_ascii_lowercase()
                .starts_with(&first_make.to_ascii_lowercase())
            {
                Some(model)
            } else {
                Some(format!("{make} {model}"))
            }
        }
        (make, model) => make.or(model),
    }
}

/// A lens name such as `24-70 mm f/2.8` from the EXIF lens specification.
fn lens(specification: &[(u32, u32)]) -> Option<String> {
    let [(min_num, min_denom), (max_num, max_denom), ..] = *specification else {
        return None;
    };
    let minimum = format_decimal(min_num, min_denom);
    let maximum = format_decimal(max_num, max_denom);
    let mut lens = if minimum == maximum {
        format!("{minimum} mm")
    } else {
        format!("{minimum}-{maximum} mm")
    };
    if let Some(&(num, denom)) = specification
        .get(3)
        .filter(|(num, denom)| *num != 0 && *denom != 0)
    {
        lens.push_str(&format!(" f/{}", format_decimal(num, denom)));
    }
    Some(lens)
}

fn labeled_comment(metadata: &PhotoMetadata) -> String {
    let mut lines = Vec::new();
    push_line(&mut lines, "Camera", &metadata.camera);
    push_line(&mut lines, "Lens", &metadata.lens);
    push_line(&mut lines, "Film", &metadata.film);
    push_line(&mut lines, "ISO", &metadata.iso);
    push_line(&mut lines, "Aperture", &metadata.aperture);
    push_line(&mut lines, "Shutter speed", &metadata.shutter_speed);
    push_line(&mut lines, "Focal length", &metadata.focal_length);
    push_line(&mut lines, "Date", &metadata.date);
    push_line(&mut lines, "Location", &metadata.location);
    push_line(&mut lines, "Notes", &metadata.notes);
    lines.join("\n")
}

fn push_line(lines: &mut Vec<String>, label: &str, value: &str) {
    let value = value.trim();
    if !value.is_empty() {
        lines.push(format!("{label}: {value}"));
    }
}

fn exif_datetime(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.replace('-', ":");
    let (date, time) = match normalized.split_once([' ', 'T']) {
        Some((date, time)) => (date, time.trim()),
        None => (normalized.as_str(), ""),
    };
    let date_valid = date
        .chars()
        .enumerate()
        .all(|(index, character)| match index {
            4 | 7 => character == ':',
            _ => character.is_ascii_digit(),
        });
    if date.len() != 10 || !date_valid {
        return None;
    }
    let time = if valid_time(time) {
        if time.len() == 5 {
            format!("{time}:00")
        } else {
            time.to_owned()
        }
    } else {
        "00:00:00".to_owned()
    };
    Some(format!("{date} {time}"))
}

fn valid_time(value: &str) -> bool {
    if value.len() != 5 && value.len() != 8 {
        return false;
    }
    value
        .chars()
        .enumerate()
        .all(|(index, character)| match index {
            2 | 5 => character == ':',
            _ => character.is_ascii_digit(),
        })
}

fn parse_iso(raw: &str) -> Option<u32> {
    let value = raw.trim();
    let value = value
        .strip_prefix("ISO")
        .or_else(|| value.strip_prefix("iso"))
        .unwrap_or(value)
        .trim();
    value.parse().ok()
}

fn parse_exposure(raw: &str) -> Option<(u32, u32)> {
    let value = raw.trim().trim_end_matches('s').trim();
    if value.is_empty() {
        return None;
    }
    if let Some((numerator, denominator)) = value.split_once('/') {
        let numerator = numerator.trim().parse::<u32>().ok()?;
        let denominator = denominator.trim().parse::<u32>().ok()?;
        if numerator == 0 || denominator == 0 {
            return None;
        }
        return Some(reduce(numerator, denominator));
    }
    let seconds = value.parse::<f64>().ok()?;
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    if seconds >= 1.0 {
        let denominator = 1_000_000_u32;
        let numerator = (seconds * f64::from(denominator)).round();
        if numerator <= 0.0 || numerator > f64::from(u32::MAX) {
            return None;
        }
        Some(reduce(numerator as u32, denominator))
    } else {
        let denominator = (1.0 / seconds).round();
        if denominator < 1.0 || denominator > f64::from(u32::MAX) {
            return None;
        }
        Some(reduce(1, denominator as u32))
    }
}

fn parse_aperture(raw: &str) -> Option<(u32, u32)> {
    let value = raw.trim();
    let value = value
        .strip_prefix("f/")
        .or_else(|| value.strip_prefix("F/"))
        .unwrap_or(value)
        .trim();
    let value = value.parse::<f64>().ok()?;
    scaled_rational(value, 10)
}

fn parse_focal_length(raw: &str) -> Option<(u32, u32)> {
    let value = raw.trim().trim_end_matches("mm").trim();
    let value = value.parse::<f64>().ok()?;
    scaled_rational(value, 100)
}

fn scaled_rational(value: f64, scale: u32) -> Option<(u32, u32)> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let numerator = (value * f64::from(scale)).round();
    if numerator <= 0.0 || numerator > f64::from(u32::MAX) {
        return None;
    }
    Some(reduce(numerator as u32, scale))
}

fn reduce(numerator: u32, denominator: u32) -> (u32, u32) {
    let divisor = gcd(numerator, denominator);
    match (
        numerator.checked_div(divisor),
        denominator.checked_div(divisor),
    ) {
        (Some(numerator), Some(denominator)) => (numerator, denominator),
        _ => (0, 1),
    }
}

fn gcd(mut left: u32, mut right: u32) -> u32 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}

fn parse_labeled_comment(text: &str) -> PhotoMetadata {
    let mut metadata = PhotoMetadata::default();
    let mut in_notes = false;
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((label, value)) = trimmed.split_once(':') else {
            if in_notes && !trimmed.is_empty() {
                if !metadata.notes.is_empty() {
                    metadata.notes.push('\n');
                }
                metadata.notes.push_str(line);
            }
            continue;
        };
        let label = label.trim().to_ascii_lowercase();
        let value = value.trim();
        let known = matches!(
            label.as_str(),
            "camera"
                | "lens"
                | "film"
                | "iso"
                | "aperture"
                | "shutter"
                | "shutter speed"
                | "focal length"
                | "date"
                | "location"
                | "notes"
        );
        if in_notes && !known {
            // A note line may contain a colon, such as a time or a ratio.
            metadata.notes.push('\n');
            metadata.notes.push_str(line);
            continue;
        }
        in_notes = false;
        match label.as_str() {
            "camera" => metadata.camera = value.to_owned(),
            "lens" => metadata.lens = value.to_owned(),
            "film" => metadata.film = value.to_owned(),
            "iso" => metadata.iso = value.to_owned(),
            "aperture" => metadata.aperture = value.to_owned(),
            "shutter" | "shutter speed" => metadata.shutter_speed = value.to_owned(),
            "focal length" => metadata.focal_length = value.to_owned(),
            "date" => metadata.date = value.to_owned(),
            "location" => metadata.location = value.to_owned(),
            "notes" => {
                metadata.notes = value.to_owned();
                in_notes = true;
            }
            _ => {}
        }
    }
    metadata
}

fn normalize_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.replace('T', " ");
    let (date, time) = match normalized.split_once(' ') {
        Some((date, time)) => (date, time.trim()),
        None => (normalized.as_str(), ""),
    };
    let date = date.replace(':', "-");
    let valid = date.len() == 10
        && date
            .chars()
            .enumerate()
            .all(|(index, character)| match index {
                4 | 7 => character == '-',
                _ => character.is_ascii_digit(),
            });
    if !valid {
        return Some(raw.to_owned());
    }
    if time.is_empty() {
        Some(date)
    } else {
        Some(format!("{date} {time}"))
    }
}

fn format_decimal(numerator: u32, denominator: u32) -> String {
    if denominator == 0 {
        return String::new();
    }
    let value = f64::from(numerator) / f64::from(denominator);
    let mut text = format!("{value:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

fn format_exposure(numerator: u32, denominator: u32) -> String {
    let (numerator, denominator) = reduce(numerator, denominator.max(1));
    if denominator == 1 {
        numerator.to_string()
    } else if numerator == 1 {
        format!("1/{denominator}")
    } else {
        format_decimal(numerator, denominator)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portra_frame() -> PhotoMetadata {
        PhotoMetadata {
            camera: "Nikon FM2".to_owned(),
            lens: "Nikkor 50mm f/1.8".to_owned(),
            film: "Kodak Portra 400".to_owned(),
            iso: "400".to_owned(),
            aperture: "f/2.8".to_owned(),
            shutter_speed: "1/125".to_owned(),
            focal_length: "50 mm".to_owned(),
            date: "2024-05-01".to_owned(),
            location: "Berlin".to_owned(),
            notes: "Pushed one stop\nDeveloped at 20:30 in HC-110 1:31".to_owned(),
        }
    }

    #[test]
    fn exif_block_reads_back_every_field() {
        let block = exif_block(&portra_frame()).unwrap();
        let read = extract_metadata(&block);
        assert_eq!(
            read,
            PhotoMetadata {
                date: "2024-05-01 00:00:00".to_owned(),
                ..portra_frame()
            }
        );
    }

    #[test]
    fn standard_tags_fill_fields_that_the_comment_lacks() {
        let fields = [
            field(Tag::Make, Value::Ascii(vec![b"FUJIFILM".to_vec()])),
            field(Tag::Model, Value::Ascii(vec![b"X-T5".to_vec()])),
            field(Tag::ISOSpeed, Value::Long(vec![800])),
            field(Tag::ExposureTime, Value::Rational(vec![(1, 250).into()])),
            field(Tag::FocalLength, Value::Rational(vec![(0, 1).into()])),
            field(
                Tag::DateTimeOriginal,
                Value::Ascii(vec![b"2024:06:02 18:45:10".to_vec()]),
            ),
            field(
                Tag::LensSpecification,
                Value::Rational(vec![
                    (16, 1).into(),
                    (55, 1).into(),
                    (28, 10).into(),
                    (28, 10).into(),
                ]),
            ),
            field(
                Tag::UserComment,
                Value::Undefined(b"UNICODE\0R\0o\0l\0l\0 \x003\0".to_vec(), 0),
            ),
        ];
        let mut writer = Writer::new();
        fields.iter().for_each(|field| writer.push_field(field));
        let mut block = Cursor::new(Vec::new());
        writer.write(&mut block, true).unwrap();

        let read = extract_metadata(block.get_ref());
        assert_eq!(read.camera, "FUJIFILM X-T5");
        assert_eq!(read.iso, "800");
        assert_eq!(read.shutter_speed, "1/250");
        assert_eq!(read.focal_length, "", "a zero focal length is unknown");
        assert_eq!(read.date, "2024-06-02 18:45:10");
        assert_eq!(read.lens, "16-55 mm f/2.8");
        assert_eq!(read.notes, "Roll 3");
    }

    fn block(fields: &[Field]) -> Vec<u8> {
        let mut writer = Writer::new();
        fields.iter().for_each(|field| writer.push_field(field));
        let mut block = Cursor::new(Vec::new());
        writer.write(&mut block, true).unwrap();
        block.into_inner()
    }

    #[test]
    fn a_description_is_the_note_without_a_comment_and_a_zero_iso_is_skipped() {
        let read = extract_metadata(&block(&[
            field(
                Tag::ImageDescription,
                Value::Ascii(vec![b"Roll 7".to_vec()]),
            ),
            field(Tag::PhotographicSensitivity, Value::Short(vec![0])),
            field(Tag::ISOSpeed, Value::Long(vec![200])),
            field(
                Tag::UserComment,
                Value::Undefined(b"ASCII\0\0\0 \0".to_vec(), 0),
            ),
        ]));
        assert_eq!((read.notes.as_str(), read.iso.as_str()), ("Roll 7", "200"));
        let comment = |text: &[u8]| user_comment(&[b"ASCII\0\0\0", text].concat(), true);
        assert_eq!(comment(b" \0Roll 3\0 \n").as_deref(), Some("Roll 3"));
    }

    #[test]
    fn data_without_exif_gives_empty_metadata() {
        assert!(extract_metadata(b"not an image").is_empty());
    }

    #[test]
    fn camera_joins_make_and_model_once() {
        let name = |make: Option<&str>, model: Option<&str>| {
            camera(make.map(str::to_owned), model.map(str::to_owned))
        };
        assert_eq!(
            name(Some("NIKON CORPORATION"), Some("NIKON D850")).as_deref(),
            Some("NIKON D850")
        );
        assert_eq!(
            name(Some("Canon"), Some("AE-1")).as_deref(),
            Some("Canon AE-1")
        );
        assert_eq!(name(Some("Leica"), None).as_deref(), Some("Leica"));
        assert_eq!(name(None, Some("M6")).as_deref(), Some("M6"));
        assert_eq!(name(None, None), None);
    }

    #[test]
    fn lens_specification_names_prime_and_zoom_lenses() {
        assert_eq!(lens(&[(50, 1), (50, 1)]).as_deref(), Some("50 mm"));
        assert_eq!(
            lens(&[(24, 1), (70, 1), (28, 10), (28, 10)]).as_deref(),
            Some("24-70 mm f/2.8")
        );
        assert_eq!(
            lens(&[(24, 1), (70, 1), (0, 0), (0, 1)]).as_deref(),
            Some("24-70 mm")
        );
        assert_eq!(lens(&[(50, 1)]), None);
    }

    #[test]
    fn labeled_comments_keep_multiline_notes() {
        let parsed = parse_labeled_comment(
            "Camera: Nikon FM2\nShutter: 1/60\nNotes: first line\nsecond line\nratio 1:31\nLocation: Berlin",
        );
        assert_eq!(parsed.camera, "Nikon FM2");
        assert_eq!(parsed.shutter_speed, "1/60");
        assert_eq!(parsed.notes, "first line\nsecond line\nratio 1:31");
        assert_eq!(parsed.location, "Berlin");

        let every_field = "Camera: Nikon FM2\nLens: Nikkor 50mm f/1.8\nFilm: Kodak Portra 400\n\
            ISO: 400\nAperture: f/2.8\nShutter speed: 1/125\nFocal length: 50 mm\n\
            Date: 2024-05-01\nLocation: Berlin\nNotes: Pushed one stop\n\n\
            Developed at 20:30 in HC-110 1:31";
        assert_eq!(parse_labeled_comment(every_field), portra_frame());
        assert!(parse_labeled_comment("stray line\nCamera: M6")
            .notes
            .is_empty());
    }

    #[test]
    fn dates_convert_between_editor_and_exif_forms() {
        assert_eq!(
            exif_datetime("2024-05-01").as_deref(),
            Some("2024:05:01 00:00:00")
        );
        assert_eq!(
            exif_datetime("2024:05:01 12:30").as_deref(),
            Some("2024:05:01 12:30:00")
        );
        assert_eq!(
            exif_datetime("2024-05-01T12:30:15").as_deref(),
            Some("2024:05:01 12:30:15")
        );
        assert_eq!(
            exif_datetime("2024-05-01 noon").as_deref(),
            Some("2024:05:01 00:00:00")
        );
        assert_eq!(exif_datetime("May 2024"), None);
        assert_eq!(exif_datetime("2024/05/01"), None);
        assert_eq!(normalize_date("2024:05:0").as_deref(), Some("2024:05:0"));
        assert_eq!(exif_datetime(" "), None);
        assert_eq!(
            normalize_date("2024:05:01 12:30:00").as_deref(),
            Some("2024-05-01 12:30:00")
        );
        assert_eq!(normalize_date("2024:05:01").as_deref(), Some("2024-05-01"));
        assert_eq!(
            normalize_date("summer 2024").as_deref(),
            Some("summer 2024")
        );
        assert_eq!(normalize_date(""), None);
    }

    #[test]
    fn exposure_values_parse_to_reduced_rationals() {
        assert_eq!(parse_exposure("1/125"), Some((1, 125)));
        assert_eq!(parse_exposure("2/500s"), Some((1, 250)));
        assert_eq!(parse_exposure("0.5"), Some((1, 2)));
        assert_eq!(parse_exposure("2.5 s"), Some((5, 2)));
        assert_eq!(parse_exposure("0/60"), None);
        assert_eq!(parse_exposure("-1"), None);
        assert_eq!(parse_exposure("1/0"), None);
        assert_eq!(parse_exposure("inf"), None);
        assert_eq!(parse_exposure("5000"), None);
        assert_eq!(parse_exposure("1e-12"), None);
        assert_eq!(parse_exposure("0.9"), Some((1, 1)));
        assert_eq!(parse_aperture("inf"), None);
        assert_eq!(parse_focal_length("1e9"), None);
        assert_eq!(parse_aperture("f/2.8"), Some((14, 5)));
        assert_eq!(parse_aperture("F/16"), Some((16, 1)));
        assert_eq!(parse_focal_length("50 mm"), Some((50, 1)));
        assert_eq!(parse_focal_length("0mm"), None);
        assert_eq!(parse_iso("ISO 400"), Some(400));
        assert_eq!(parse_iso("iso100"), Some(100));
    }

    #[test]
    fn exposure_and_decimals_format_for_the_editor() {
        assert_eq!(format_exposure(1, 125), "1/125");
        assert_eq!(format_exposure(10, 1250), "1/125");
        assert_eq!(format_exposure(4, 1), "4");
        assert_eq!(format_exposure(5, 2), "2.5");
        assert_eq!(format_decimal(14, 5), "2.8");
        assert_eq!(format_decimal(1, 3), "0.3333");
        assert_eq!(format_decimal(1, 0), "");
    }
}
