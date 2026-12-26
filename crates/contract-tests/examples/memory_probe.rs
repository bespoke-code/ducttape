//! Reports the resident memory of a long roll: load, view every frame,
//! stitch one panorama and export the roll.
//!
//! `cargo run --release -p stitch-contract-tests --example memory_probe -- 36 a.jpg b.jpg`

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use stitch_application::{AppConfig, RollService, StitchService, SystemClock};
use stitch_domain::SaveOptions;
use stitch_imaging::{automatic_memory_limit, BilinearCompositor, CacheDir, FileImageRepository};
use stitch_storage::PanoramaFiles;
use stitch_ui_core::{Jobs, Workbench};
use stitch_vision::{RansacHomographyEstimator, RatioMatcher, SiftExtractor};

/// Physical memory the process uses, compressed pages included. Falls back
/// to the resident set size where `footprint` is not available.
fn resident_mib() -> String {
    let pid = std::process::id().to_string();
    if let Ok(output) = std::process::Command::new("footprint").arg(&pid).output() {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(value) = text
            .lines()
            .find_map(|line| line.split("Footprint: ").nth(1))
            .and_then(|rest| rest.split(" (").next())
        {
            return value.to_owned();
        }
    }
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .expect("ps runs");
    let kib: u64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    format!("{} MB", kib / 1024)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let count: usize = args.next().expect("frame count").parse().expect("number");
    let files: Vec<String> = args.collect();
    let paths: Vec<PathBuf> = (0..count)
        .map(|index| PathBuf::from(&files[index % files.len()]))
        .collect();

    let mut config = AppConfig::default();
    for problem in config.read_environment(std::env::vars()) {
        eprintln!("{problem}");
    }
    // Held until the probe ends; dropping it removes the cache directory.
    let cache = CacheDir::create().expect("cache directory");
    let roll_service = RollService::new(Arc::new(FileImageRepository::default()))
        .with_limits(config.memory.limits(automatic_memory_limit()))
        .with_panorama_store(Arc::new(PanoramaFiles::in_folder(cache.path())));
    let stitch_service = StitchService::new(
        Arc::new(SiftExtractor::default()),
        Arc::new(RatioMatcher),
        Arc::new(RansacHomographyEstimator::default()),
        Arc::new(BilinearCompositor),
        Arc::new(SystemClock),
    );
    let mut workbench = Workbench::new();
    let limits = roll_service.limits();
    workbench.set_preview_size(limits.preview_size);

    let started = std::time::Instant::now();
    let mut jobs = Jobs::new(
        roll_service.clone(),
        stitch_service.clone(),
        Arc::new(|| {}),
        Arc::new(|| {}),
    );
    jobs.add(paths);
    while !jobs.is_idle(&workbench) {
        jobs.poll(&mut workbench);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(workbench.roll().len(), count, "every frame loads");
    println!(
        "loaded {count} frames in {:.1} s: {}",
        started.elapsed().as_secs_f32(),
        resident_mib()
    );

    let previews: usize = workbench
        .roll()
        .images()
        .iter()
        .filter_map(|image| image.scan.cached_preview(limits.preview_size))
        .map(|preview| preview.pixels().len())
        .sum();
    println!(
        "previews keep {} MB of a {} MB limit",
        previews >> 20,
        limits.previews >> 20
    );
    if std::env::var_os("PROBE_DETAIL").is_some() {
        let output = std::process::Command::new("footprint")
            .arg(std::process::id().to_string())
            .output()
            .expect("footprint runs");
        for line in String::from_utf8_lossy(&output.stdout).lines().take(14) {
            println!("{line}");
        }
    }

    let ids: Vec<_> = workbench
        .roll()
        .images()
        .iter()
        .map(|image| image.id)
        .collect();
    let started = std::time::Instant::now();
    for id in &ids {
        workbench.select_image(*id).unwrap();
        workbench.preview().unwrap();
    }
    println!(
        "viewed every frame in {:.1} s: {}",
        started.elapsed().as_secs_f32(),
        resident_mib()
    );

    let panorama = workbench
        .group_frames(&ids[..files.len().min(ids.len())])
        .unwrap();
    workbench.select_panorama(panorama).unwrap();
    let job = workbench.begin_stitch().unwrap();
    match job.run(&stitch_service, &roll_service, &|_| {}) {
        Ok(result) => {
            workbench.finish_stitch(result);
            println!("stitched one panorama: {}", resident_mib());
        }
        Err(error) => {
            workbench.fail_stitch_error(&error);
            println!("did not stitch the panorama: {error}");
        }
    }

    let folder = std::env::temp_dir().join(format!("memory-probe-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let written = workbench
        .export_roll(&roll_service, &folder, "jpg", &SaveOptions::default())
        .unwrap();
    let _ = std::fs::remove_dir_all(&folder);
    println!("exported {written} files: {}", resident_mib());
}
