//! Example: stitches files from the command line.

#[path = "../tests/common/mod.rs"]
mod common;

use stitch_domain::{ImageLocator, ImageRepository, SaveOptions, StitchOptions};
use stitch_imaging::FileImageRepository;

use common::{load, stitcher};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().expect("output path");
    let inputs: Vec<String> = args.collect();

    let result = stitcher()
        .stitch(&load(&inputs), &[], &[], &StitchOptions::default(), &|_| {})
        .unwrap();
    println!(
        "{}x{} placements={} pairs={:?}",
        result.image.width(),
        result.image.height(),
        result.placements.len(),
        result
            .diagnostics
            .pairs
            .iter()
            .map(|p| (p.num_matches, p.num_inliers, p.used_for_alignment))
            .collect::<Vec<_>>()
    );
    FileImageRepository::default()
        .save(
            &ImageLocator::new(out),
            &result.image,
            None,
            &SaveOptions::default(),
        )
        .unwrap();
}
