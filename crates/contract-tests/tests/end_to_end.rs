//! End-to-end stitching with the real SIFT/RANSAC/compositor adapters.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use stitch_application::RollService;
use stitch_domain::{
    CoreError, CoreResult, ImageLocator, ImageRepository, LensDistortion, Point, RgbaImage,
    SaveOptions, StitchOptions,
};
use stitch_imaging::FileImageRepository;
use stitch_storage::PanoramaFiles;
use stitch_testkit::fixtures::{film_grain, textured_rgba, warp_rgba};
use stitch_testkit::InMemoryImageRepository;
use stitch_ui_core::{Jobs, StitchState, Workbench};
use tempfile::TempDir;

use common::{load, stitcher, to_canvas};

/// Imports scans in the background, as the app does, and waits for them.
fn import(workbench: &mut Workbench, roll_service: &RollService, names: &[&str]) {
    let mut jobs = Jobs::new(
        roll_service.clone(),
        stitcher(),
        Arc::new(|| {}),
        Arc::new(|| {}),
    );
    jobs.add(names.iter().map(PathBuf::from).collect());
    while !jobs.is_idle(workbench) {
        jobs.poll(workbench);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(workbench.roll().len(), names.len());
}

/// Stitches the active panorama on the calling thread.
fn stitch_now(workbench: &mut Workbench, roll_service: &RollService) -> CoreResult<()> {
    let job = workbench.begin_stitch()?;
    let panorama = job
        .run(&stitcher(), roll_service, &|_| {})
        .inspect_err(|error| workbench.fail_stitch_error(error))?;
    workbench.finish_stitch(panorama);
    Ok(())
}

/// Keeps panoramas in `cache`, as the app does.
fn roll_service(repository: Arc<InMemoryImageRepository>, cache: &TempDir) -> RollService {
    RollService::new(repository)
        .with_panorama_store(Arc::new(PanoramaFiles::in_folder(cache.path())))
}

fn stored_panoramas(cache: &TempDir) -> usize {
    std::fs::read_dir(cache.path()).unwrap().count()
}

fn crop(image: &RgbaImage, x: u32, width: u32) -> RgbaImage {
    RgbaImage::from_fn(width, image.height(), |dx, y| image.pixel(x + dx, y))
}

fn scale(image: &RgbaImage, factor: f32) -> RgbaImage {
    RgbaImage::from_fn(image.width(), image.height(), |x, y| {
        let pixel = image.pixel(x, y);
        [
            (pixel[0] as f32 * factor).round().clamp(0.0, 255.0) as u8,
            (pixel[1] as f32 * factor).round().clamp(0.0, 255.0) as u8,
            (pixel[2] as f32 * factor).round().clamp(0.0, 255.0) as u8,
            pixel[3],
        ]
    })
}

#[test]
fn stitches_overlapping_scans_through_the_workbench() {
    let base = textured_rgba(760, 440, 21);
    let left = crop(&base, 0, 480);
    let right = crop(&base, 280, 480);

    let repository = Arc::new(InMemoryImageRepository::new());
    repository.insert("left.png", left);
    repository.insert("right.png", right);

    let cache = TempDir::new().unwrap();
    let roll_service = roll_service(repository.clone(), &cache);
    let mut workbench = Workbench::new();
    import(&mut workbench, &roll_service, &["left.png", "right.png"]);
    assert_eq!(workbench.roll().len(), 2);

    stitch_now(&mut workbench, &roll_service).unwrap();
    let result = workbench.result().expect("a panorama must exist");
    assert!(
        result.scan.width() >= 700,
        "expected a wide panorama, got {}x{}",
        result.scan.width(),
        result.scan.height()
    );
    assert_eq!(stored_panoramas(&cache), 1);
    let full_size = result.scan.width().max(result.scan.height());
    assert!(
        result.scan.cached_preview(full_size).is_none(),
        "the full panorama must not stay in memory"
    );
    assert_eq!(result.placements.len(), 2);
    assert!(result
        .diagnostics
        .pairs
        .iter()
        .any(|pair| pair.used_for_alignment && pair.num_inliers >= 12));

    let export = ImageLocator::new("panorama.png");
    workbench.export(&roll_service, &export).unwrap();
    assert!(repository.saved().iter().any(|name| name == "panorama.png"));
    let exported = repository.stored("panorama.png").unwrap();
    assert_eq!(
        (exported.width(), exported.height()),
        (result.scan.width(), result.scan.height())
    );
}

#[test]
fn color_normalization_matches_exposure_between_frames() {
    let base = textured_rgba(760, 440, 21);
    let left = crop(&base, 0, 480);
    let right = scale(&crop(&base, 280, 480), 0.6);

    let repository = Arc::new(InMemoryImageRepository::new());
    repository.insert("left.png", left);
    repository.insert("right.png", right);
    let cache = TempDir::new().unwrap();
    let roll_service = roll_service(repository, &cache);
    let mut workbench = Workbench::new();
    import(&mut workbench, &roll_service, &["left.png", "right.png"]);
    stitch_now(&mut workbench, &roll_service).unwrap();
    let panorama = workbench.result().unwrap().scan.decode().unwrap();

    let mut output = [0u64; 3];
    let mut expected = [0u64; 3];
    let mut count = 0u64;
    for y in 100..160 {
        for x in 650..720 {
            let actual = panorama.pixel(x, y);
            let wanted = base.pixel(x, y);
            for channel in 0..3 {
                output[channel] += actual[channel] as u64;
                expected[channel] += wanted[channel] as u64;
            }
            count += 1;
        }
    }
    for channel in 0..3 {
        let difference = (output[channel] as i64 - expected[channel] as i64).unsigned_abs() / count;
        assert!(
            difference <= 8,
            "channel {channel} differs by {difference} levels"
        );
    }
}

#[test]
fn manual_placement_aligns_featureless_scans() {
    let left = RgbaImage::from_fn(120, 80, |_, _| [20, 20, 20, 255]);
    let right = RgbaImage::from_fn(120, 80, |_, _| [20, 20, 20, 255]);
    let repository = Arc::new(InMemoryImageRepository::new());
    repository.insert("left.png", left);
    repository.insert("right.png", right);
    let cache = TempDir::new().unwrap();
    let roll_service = roll_service(repository, &cache);
    let mut workbench = Workbench::new();
    import(&mut workbench, &roll_service, &["left.png", "right.png"]);
    let right_id = workbench.roll().images()[1].id;
    workbench.set_manual_placement(right_id, stitch_domain::Homography::translation(60.0, 0.0));
    stitch_now(&mut workbench, &roll_service).unwrap();
    let result = workbench.result().unwrap();
    assert_eq!((result.scan.width(), result.scan.height()), (180, 80));
    assert_eq!(
        result.scan.decode().unwrap().pixel(170, 40),
        [20, 20, 20, 255]
    );
}

#[test]
fn a_failed_stitch_reports_the_missing_overlap() {
    let repository = Arc::new(InMemoryImageRepository::new());
    for name in ["left.png", "right.png"] {
        repository.insert(name, RgbaImage::from_fn(120, 80, |_, _| [20, 20, 20, 255]));
    }
    let cache = TempDir::new().unwrap();
    let roll_service = roll_service(repository, &cache);
    let mut workbench = Workbench::new();
    import(&mut workbench, &roll_service, &["left.png", "right.png"]);
    let error = stitch_now(&mut workbench, &roll_service).unwrap_err();
    assert!(matches!(error, CoreError::NotEnoughOverlap(_)), "{error}");
    let panorama = workbench.active_panorama().unwrap();
    assert_eq!(
        workbench.panorama_state(panorama),
        Some(StitchState::Failed(error.to_string()))
    );
    assert!(workbench.result().is_none());
    assert_eq!(stored_panoramas(&cache), 0);
}

#[test]
fn automatic_registration_wins_over_a_rough_placement() {
    let base = textured_rgba(760, 440, 21);
    let left = crop(&base, 0, 480);
    let right = crop(&base, 280, 480);

    let repository = Arc::new(InMemoryImageRepository::new());
    repository.insert("left.png", left);
    repository.insert("right.png", right);
    let cache = TempDir::new().unwrap();
    let roll_service = roll_service(repository, &cache);
    let mut workbench = Workbench::new();
    import(&mut workbench, &roll_service, &["left.png", "right.png"]);
    let right_id = workbench.roll().images()[1].id;
    workbench.set_manual_placement(
        right_id,
        stitch_domain::Homography::translation(3000.0, 900.0),
    );
    stitch_now(&mut workbench, &roll_service).unwrap();
    let result = workbench.result().unwrap();
    assert_eq!((result.scan.width(), result.scan.height()), (760, 440));
}

#[test]
fn a_single_scan_is_a_photo_and_the_stitcher_passes_it_through() {
    let repository = Arc::new(InMemoryImageRepository::new());
    repository.insert("single.png", textured_rgba(320, 240, 4));
    let cache = TempDir::new().unwrap();
    let roll_service = roll_service(repository, &cache);
    let mut workbench = Workbench::new();
    import(&mut workbench, &roll_service, &["single.png"]);
    assert!(matches!(
        stitch_now(&mut workbench, &roll_service),
        Err(CoreError::PanoramaSize { .. })
    ));
    assert!(workbench.roll().panoramas().is_empty());

    let result = stitcher()
        .stitch(
            workbench.roll().images(),
            &[],
            &[],
            workbench.options(),
            &|_| {},
        )
        .unwrap();
    assert_eq!((result.image.width(), result.image.height()), (320, 240));
    assert_eq!(result.placements.len(), 1);
}

#[test]
fn registers_a_rotated_scan() {
    let base = textured_rgba(640, 480, 33);
    let transform = stitch_domain::Homography::translation(70.0, 40.0).then(
        &stitch_domain::Homography::from_rows([
            [1.04, -0.09, 0.0],
            [0.09, 1.04, 0.0],
            [0.0, 0.0, 1.0],
        ]),
    );
    let warped = warp_rgba(&base, &transform, 760, 620, [18, 18, 18, 255]);

    let repository = Arc::new(InMemoryImageRepository::new());
    repository.insert("base.png", base);
    repository.insert("rotated.png", warped);
    let cache = TempDir::new().unwrap();
    let roll_service = roll_service(repository, &cache);
    let mut workbench = Workbench::new();
    import(&mut workbench, &roll_service, &["base.png", "rotated.png"]);
    stitch_now(&mut workbench, &roll_service).unwrap();
    let result = workbench.result().unwrap();
    assert!(result
        .diagnostics
        .pairs
        .iter()
        .any(|pair| pair.used_for_alignment && pair.num_inliers >= 12));
    assert!(result.scan.width() > 640 && result.scan.height() > 480);

    // A point of the base must land on the same canvas pixel through either
    // frame, otherwise the size check above passes with a wrong transform.
    for probe in [
        stitch_domain::Point::new(80.0, 60.0),
        stitch_domain::Point::new(560.0, 90.0),
        stitch_domain::Point::new(320.0, 400.0),
    ] {
        let through_base = result.placements[0].homography.transform(probe).unwrap();
        let in_rotated = transform.transform(probe).unwrap();
        let through_rotated = result.placements[1]
            .homography
            .transform(in_rotated)
            .unwrap();
        assert!(
            through_base.distance(through_rotated) < 1.5,
            "{probe:?}: {through_base:?} vs {through_rotated:?}"
        );
    }
}

/// Four frames in two rows, scanned through a lens that bends them.
#[test]
fn matched_frames_come_out_straight_from_a_bent_lens() {
    let size = (900, 600);
    let bent = LensDistortion {
        curvature: 0.012 / 450.0f64.powi(2),
    };
    let film = textured_rgba(1500, 1000, 33);
    let grain = film_grain(1500, 1000, 34);
    let film = RgbaImage::from_fn(1500, 1000, |x, y| {
        let [level, _, _, alpha] = film.pixel(x, y);
        let level = (level as f32 * 0.6 + grain.at(x, y) * 90.0) as u8;
        [level, level, level, alpha]
    });
    let corners = [(20.0, 20.0), (570.0, 26.0), (14.0, 370.0), (575.0, 377.0)];
    let folder = TempDir::new().unwrap();
    let paths = corners.map(|(left, top)| {
        let scan = RgbaImage::from_fn(size.0, size.1, |x, y| {
            let straight = bent.straighten(Point::new(x as f64, y as f64), size.0, size.1);
            let spot = straight.and_then(|p| film.sample_bilinear(p.x + left, p.y + top));
            spot.expect("the film is larger than the frames")
        });
        let path = folder.path().join(format!("{left}-{top}.png"));
        FileImageRepository::default()
            .save(
                &ImageLocator::from(path.as_path()),
                &scan,
                None,
                &SaveOptions::default(),
            )
            .unwrap();
        path
    });

    let result = stitcher()
        .stitch(&load(&paths), &[], &[], &StitchOptions::default(), &|_| {})
        .unwrap();
    let placements = &result.placements;
    let found = placements[0].lens.curvature / bent.curvature;
    assert!((found - 1.0).abs() < 0.1, "{found} of the lens");
    for pair in &result.diagnostics.pairs {
        assert!(
            pair.rms_error < 0.5,
            "{} -> {}: {}",
            pair.from.0,
            pair.to.0,
            pair.rms_error
        );
    }
    for (placement, (left, top)) in placements.iter().zip(corners) {
        for (x, y) in [(620.0, 420.0), (700.0, 560.0), (800.0, 400.0)] {
            let seen = |placement, (left, top): (f64, f64)| {
                let scan = bent.bend(Point::new(x - left, y - top), size.0, size.1)?;
                (scan.x >= 0.0 && scan.y >= 0.0 && scan.x < 899.0 && scan.y < 599.0)
                    .then(|| to_canvas(placement, scan, size))?
            };
            let (Some(spot), Some(first)) = (
                seen(placement, (left, top)),
                seen(&placements[0], corners[0]),
            ) else {
                continue;
            };
            let off = spot.distance(first);
            assert!(
                off < 0.5,
                "{} is {off:.2} px off at {x}, {y}",
                placement.name
            );
        }
    }
}
