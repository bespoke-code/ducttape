//! JPEG pictures in memory, and the encoder quality of a JPEG read without
//! decoding its pixels.

use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType;
use stitch_domain::{CoreError, CoreResult, PhotoEncoder, RgbaImage};

/// Encodes pictures for the screen of someone else, small and without
/// metadata.
#[derive(Clone, Copy, Debug)]
pub struct JpegPictures {
    pub quality: u8,
}

impl Default for JpegPictures {
    fn default() -> Self {
        Self { quality: 85 }
    }
}

impl PhotoEncoder for JpegPictures {
    fn encode(&self, picture: &RgbaImage) -> CoreResult<Vec<u8>> {
        let rgb: Vec<u8> = picture
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|[red, green, blue, _]| [*red, *green, *blue])
            .collect();
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, self.quality)
            .encode(
                &rgb,
                picture.width(),
                picture.height(),
                ExtendedColorType::Rgb8,
            )
            .map_err(|error| CoreError::Encode {
                name: "picture".to_owned(),
                message: error.to_string(),
            })?;
        Ok(bytes)
    }
}

/// Luminance quantization table from ITU-T T.81, Annex K.1.
#[rustfmt::skip]
const STANDARD_LUMA: [u8; 64] = [
    16, 11, 10, 16,  24,  40,  51,  61,
    12, 12, 14, 19,  26,  58,  60,  55,
    14, 13, 16, 24,  40,  57,  69,  56,
    14, 17, 22, 29,  51,  87,  80,  62,
    18, 22, 37, 56,  68, 109, 103,  77,
    24, 35, 55, 64,  81, 104, 113,  92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103,  99,
];

/// Maps a zigzag position to its coefficient index.
#[rustfmt::skip]
const UNZIGZAG: [u8; 64] = [
     0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

/// Estimates the quality of a baseline JPEG from its luminance quantization
/// table. Returns `None` for non-JPEG data, 12-bit tables or custom tables that
/// do not resemble the standard scaling curve.
pub(crate) fn jpeg_quality(bytes: &[u8]) -> Option<u8> {
    let table = find_luma_table(bytes)?;
    let mut best = (0u8, u32::MAX);
    for quality in 1..=100u8 {
        let candidate = scaled_luma(quality);
        let score: u32 = table
            .iter()
            .zip(candidate)
            .map(|(actual, expected)| u32::from(actual.abs_diff(expected)))
            .sum();
        if score <= best.1 {
            best = (quality, score);
        }
    }
    (best.1 <= 64 * 4).then_some(best.0)
}

fn scaled_luma(quality: u8) -> [u8; 64] {
    let quality = u32::from(quality.clamp(1, 100));
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - quality * 2
    };
    let mut table = [0u8; 64];
    for (value, standard) in table.iter_mut().zip(STANDARD_LUMA) {
        *value = (((u32::from(standard) * scale + 50) / 100).clamp(1, 255)) as u8;
    }
    table
}

fn find_luma_table(bytes: &[u8]) -> Option<[u8; 64]> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut position = 2;
    while position + 1 < bytes.len() {
        if bytes[position] != 0xFF {
            return None;
        }
        let mut marker = position + 1;
        while marker < bytes.len() && bytes[marker] == 0xFF {
            marker += 1;
        }
        let kind = *bytes.get(marker)?;
        if kind == 0xDA || kind == 0xD9 {
            return None;
        }
        if kind == 0x01 || kind == 0xD8 || (0xD0..=0xD7).contains(&kind) {
            position = marker + 1;
            continue;
        }
        let length = usize::from(u16::from_be_bytes(
            bytes.get(marker + 1..marker + 3)?.try_into().ok()?,
        ));
        if length < 2 {
            return None;
        }
        let payload_start = marker + 3;
        let payload_end = marker.checked_add(1 + length)?;
        let payload = bytes.get(payload_start..payload_end)?;
        if kind == 0xDB {
            if let Some(table) = luma_table(payload) {
                return Some(table);
            }
        }
        position = payload_end;
    }
    None
}

fn luma_table(payload: &[u8]) -> Option<[u8; 64]> {
    let mut position = 0;
    while position + 65 <= payload.len() {
        let precision = payload[position] >> 4;
        let destination = payload[position] & 0x0F;
        position += 1;
        if precision == 0 {
            if destination == 0 {
                let zigzag: [u8; 64] = payload.get(position..position + 64)?.try_into().ok()?;
                let mut table = [0u8; 64];
                for (index, value) in UNZIGZAG.iter().zip(zigzag) {
                    table[*index as usize] = value;
                }
                return Some(table);
            }
            position += 64;
        } else if precision == 1 {
            position += 128;
        } else {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_encodes_to_a_jpeg_of_its_size() {
        let picture = RgbaImage::filled(60, 40, [200, 100, 50, 255]);
        let bytes = JpegPictures::default().encode(&picture).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (60, 40));
        let pixel = decoded.get_pixel(30, 20).0;
        assert!(pixel
            .iter()
            .zip([200u8, 100, 50])
            .all(|(actual, expected)| actual.abs_diff(expected) <= 4));
    }
    use image::codecs::jpeg::JpegEncoder;
    use image::{ExtendedColorType, RgbImage};

    fn encoded(quality: u8) -> Vec<u8> {
        let image = RgbImage::from_fn(32, 24, |x, y| {
            image::Rgb([(x * 5) as u8, (y * 7) as u8, 90])
        });
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, quality)
            .encode(image.as_raw(), 32, 24, ExtendedColorType::Rgb8)
            .unwrap();
        bytes
    }

    #[test]
    fn reads_quality_from_standard_tables() {
        for quality in [10, 40, 75, 90, 92, 100] {
            assert_eq!(jpeg_quality(&encoded(quality)), Some(quality));
        }
    }

    /// A JPEG start marker followed by `segments`.
    fn stream(segments: &[&[u8]]) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8];
        segments
            .iter()
            .for_each(|segment| bytes.extend_from_slice(segment));
        bytes
    }

    /// A marker segment with its big-endian length.
    fn segment(kind: u8, payload: &[u8]) -> Vec<u8> {
        let length = (payload.len() + 2) as u16;
        let mut bytes = vec![0xFF, kind];
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    /// A quantization table entry in zigzag order, as JPEG stores it.
    fn table(destination: u8, natural: [u8; 64]) -> Vec<u8> {
        let mut bytes = vec![destination];
        bytes.extend(UNZIGZAG.iter().map(|&index| natural[index as usize]));
        bytes
    }

    #[test]
    fn the_luminance_table_is_found_past_other_markers_and_tables() {
        let chroma = table(1, [99; 64]);
        let wide = [&[0x10u8][..], &[0; 128]].concat();
        let luma = table(0, scaled_luma(60));
        let tables = [chroma, wide, luma].concat();
        let bytes = stream(&[
            &segment(0xE0, b"JFIF\0"),
            &[0xFF, 0xFF, 0xD0, 0xFF, 0x01],
            &segment(0xDB, &tables),
        ]);
        assert_eq!(find_luma_table(&bytes), Some(scaled_luma(60)));
        assert_eq!(jpeg_quality(&bytes), Some(60));
    }

    #[test]
    fn streams_without_a_readable_luminance_table_have_no_quality() {
        let luma = segment(0xDB, &table(0, scaled_luma(60)));
        for bytes in [
            b"not a jpeg".to_vec(),
            stream(&[&[0xFF, 0xDA], &luma]),
            stream(&[&[0xFF, 0xD9], &luma]),
            stream(&[&[0x00, 0xDB], &luma]),
            stream(&[&[0xFF, 0xE0, 0x00, 0x01], &luma]),
            stream(&[&luma[..40]]),
            stream(&[&segment(0xDB, &[&[0x20u8][..], &[0; 64]].concat())]),
            stream(&[&segment(0xDB, &table(1, scaled_luma(60)))]),
        ] {
            assert_eq!(
                jpeg_quality(&bytes),
                None,
                "{:02X?}",
                &bytes[..bytes.len().min(8)]
            );
        }
    }

    #[test]
    fn custom_tables_match_the_nearest_standard_quality_within_a_tolerance() {
        let mut near = scaled_luma(50);
        near.iter_mut().for_each(|value| *value += 4);
        let bytes = |natural| stream(&[&segment(0xDB, &table(0, natural))]);
        assert_eq!(jpeg_quality(&bytes(near)), Some(48));
        let mut far = scaled_luma(50);
        far.iter_mut().step_by(2).for_each(|value| *value = 255);
        assert_eq!(jpeg_quality(&bytes(far)), None);
        assert_eq!(jpeg_quality(&bytes([1; 64])), Some(100));
    }

    #[test]
    fn reads_example_input_quality() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/example-input.jpg");
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(jpeg_quality(&bytes), Some(92));
    }
}
