//! Native entry point: reads the settings and wires the production adapters
//! into the egui shell. `ducttape mcp` opens no window: it connects
//! an agent to the window that is open.

mod mcp;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use stitch_application::{
    AppConfig, CommandService, ConfigStore, FeatureService, FileService, FilmService,
    RegistrationService, RollService, StitchService, SystemClock,
};
use stitch_imaging::{
    automatic_memory_limit, release_free_memory, BilinearCompositor, CacheDir, FileImageRepository,
    JpegPictures,
};
use stitch_storage::{
    this_program, AgentSocket, CommandLink, ConfigFile, LocalFileRepository, PanoramaFiles,
    SystemFonts,
};
use stitch_ui_core::{agent_channel, AgentSetup, CommandSetup, Wake};
use stitch_ui_egui::{DucttapeApp, Fonts, Services, Settings};
use stitch_vision::{PatchAligner, RansacHomographyEstimator, RatioMatcher, SiftExtractor};

/// mimalloc returns freed decode buffers to the system on request and keeps
/// the peak of parallel decoding at about half of the system allocator.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The icon of the window on X11, and of the Dock when macOS runs the bare
/// program, as `just run` does. An app bundle and Wayland show the installed
/// icon; the empty one keeps eframe from replacing it with its own logo.
fn window_icon() -> eframe::egui::IconData {
    let png: &[u8] = if cfg!(target_os = "macos") {
        if this_program().is_ok_and(|program| in_app_bundle(&program)) {
            return eframe::egui::IconData::default();
        }
        // With the margin that macOS icons have around their shape.
        include_bytes!("../../../packaging/macos/dock-icon.png")
    } else {
        include_bytes!("../../../packaging/icons/ducttape-256.png")
    };
    eframe::icon_data::from_png_bytes(png).unwrap_or_default()
}

fn in_app_bundle(program: &Path) -> bool {
    program
        .parent()
        .is_some_and(|folder| folder.ends_with("Contents/MacOS"))
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let arguments: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let agent_socket = AgentSocket::locate();
    if let [first, rest @ ..] = arguments.as_slice() {
        if first == "mcp" {
            return mcp::run(rest, agent_socket);
        }
    }
    let initial_paths: Vec<std::path::PathBuf> = arguments.into_iter().map(Into::into).collect();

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
    let settings = Settings::new(
        config,
        automatic_memory_limit(),
        config_file.map(|file| Arc::new(file) as Arc<dyn ConfigStore>),
    );

    let repository = Arc::new(FileImageRepository {
        max_dimension: settings.config.scan.max_size,
        thumbnail_size: settings.config.scan.thumbnail_size,
    });
    let limits = settings.limits();
    log::debug!("memory limit: {} MiB", limits.total >> 20);
    let mut roll_service = RollService::new(repository).with_limits(limits);
    if let Some(cache) = &_cache {
        roll_service =
            roll_service.with_panorama_store(Arc::new(PanoramaFiles::in_folder(cache.path())));
    }

    let mut stitch_service = StitchService::new(
        RegistrationService::new(
            FeatureService::new(
                Arc::new(SiftExtractor::default()),
                Arc::new(RatioMatcher),
                Arc::new(RansacHomographyEstimator::default()),
            ),
            FilmService::new(Arc::new(PatchAligner)),
        ),
        Arc::new(BilinearCompositor),
        Arc::new(SystemClock),
    );

    stitch_service.configure(settings.config.stitching);

    let files = FileService::new(Arc::new(LocalFileRepository::of_this_user()));
    let SystemFonts {
        interface,
        bold,
        symbols,
    } = SystemFonts::load();
    let fonts = Fonts {
        interface,
        bold,
        symbols,
    };

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("ducttape")
        .with_app_id("ducttape")
        .with_icon(window_icon())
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

    // Held until the app exits; dropping it removes the socket.
    let open_socket = agent_socket.and_then(|socket| {
        socket
            .open()
            .inspect_err(|error| log::warn!("agents cannot reach this window: {error}"))
            .ok()
    });
    let agent_config = settings.config.agents;
    let agent_listener = open_socket
        .as_ref()
        .and_then(|socket| socket.listener.try_clone().ok());

    let result = eframe::run_native(
        "ducttape",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();

            let wake: Wake = Arc::new(move || ctx.request_repaint());
            let (agent, door) = agent_channel(agent_config, wake.clone(), Arc::new(JpegPictures));
            let command = CommandService::new(Arc::new(CommandLink::new(this_program())));
            let command_setup = CommandSetup::new(command, wake.clone());
            let agent_setup =
                AgentSetup::new(Arc::new(mcp::find_agents), mcp::server_command(), wake);
            if let Some(listener) = agent_listener {
                stitch_agent::serve(listener, Arc::new(door));
            }
            Ok(Box::new(DucttapeApp::new(
                cc,
                Services {
                    roll: roll_service,
                    stitch: stitch_service,
                    files,
                    release_memory: Arc::new(release_free_memory),
                    agent,
                    agent_setup,
                    command_setup,
                },
                settings,
                fonts,
                initial_paths,
            )))
        }),
    );
    if let Err(error) = result {
        log::error!("the window did not open: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_program_inside_an_app_bundle_has_the_icon_of_the_bundle() {
        assert!(in_app_bundle(Path::new(
            "/Applications/ducttape.app/Contents/MacOS/ducttape"
        )));
        assert!(!in_app_bundle(Path::new("/src/target/fast/ducttape")));
    }

    /// Tests run outside an app bundle, so every system has an icon here.
    #[test]
    fn the_bare_program_brings_its_own_icon() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
    }
}
