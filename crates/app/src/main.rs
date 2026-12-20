//! Native entry point: reads the settings and wires the production adapters
//! into the egui shell.

mod config_file;

use std::sync::Arc;

use config_file::ConfigFile;
use stitch_application::{AppConfig, ConfigStore, RollService, StitchService, SystemClock};
use stitch_imaging::{automatic_memory_limit, BilinearCompositor, CacheDir, FileImageRepository};
use stitch_ui_egui::{ScanToImgApp, Settings};
use stitch_vision::{RansacHomographyEstimator, RatioMatcher, SiftExtractor};

/// mimalloc returns freed decode buffers to the system on request and keeps
/// the peak of parallel decoding at about half of the system allocator.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> eframe::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let initial_paths: Vec<std::path::PathBuf> =
        std::env::args_os().skip(1).map(Into::into).collect();

    // Held until the app exits; dropping it removes the cache directory.
    let _cache = match CacheDir::create() {
        Ok(cache) => {
            log::debug!("cache directory: {}", cache.path().display());
            Some(cache)
        }
        Err(error) => {
            log::warn!("could not create the cache directory: {error}");
            None
        }
    };

    let config_file = ConfigFile::locate();
    let (config, warnings) = config_file.as_ref().map_or_else(
        || (AppConfig::default(), Vec::new()),
        |file| file.load(std::env::vars()),
    );
    for warning in warnings {
        log::warn!("{warning}");
    }
    if let Some(file) = &config_file {
        log::debug!("config file: {}", file.path().display());
    }
    let settings = Settings {
        automatic_memory: automatic_memory_limit(),
        store: config_file.map(|file| Arc::new(file) as Arc<dyn ConfigStore>),
        config,
    };

    let repository = Arc::new(FileImageRepository {
        max_dimension: settings.config.scan.max_size,
        thumbnail_size: settings.config.scan.thumbnail_size,
    });
    let limits = settings.limits();
    log::debug!("memory limit: {} MiB", limits.total >> 20);
    let mut roll_service = RollService::new(repository).with_limits(limits);
    if let Some(cache) = &_cache {
        roll_service = roll_service.with_cache_dir(cache.path());
    }

    let stitch_service = StitchService::new(
        Arc::new(SiftExtractor::default()),
        Arc::new(RatioMatcher),
        Arc::new(RansacHomographyEstimator::default()),
        Arc::new(BilinearCompositor),
        Arc::new(SystemClock),
    );

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Scan to Image")
        .with_app_id("scan-to-img")
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([960.0, 600.0]);
    if cfg!(target_os = "macos") {
        // A unified window: the toolbar sits in the title bar next to the
        // window controls, as in Finder, Photos and Preview.
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        multisampling: 0,
        persist_window: false,
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Scan to Image",
        options,
        Box::new(move |cc| {
            Ok(Box::new(ScanToImgApp::new(
                cc,
                roll_service,
                stitch_service,
                settings,
                initial_paths,
            )))
        }),
    )
}
