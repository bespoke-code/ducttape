//! egui adapter for the scan-to-img workbench.
//!
//! The adapter only renders [`Workbench`] state and forwards user intents.
//! Stitching runs on a background thread; the GPU preview goes through
//! [`stitch_renderer_wgpu::PreviewRenderer`] inside an egui-wgpu paint callback.

mod dialog;
mod export_sheet;
mod icons;
#[cfg(target_os = "macos")]
mod menu;
#[cfg(target_os = "macos")]
mod native;
mod settings;
mod sidebar;
mod style;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;

use dialog::{
    folder_has_raw_images, images_in_folder, is_raw_image, is_supported_image,
    with_format_extension, DialogMode, DialogOutcome, FileDialog, SaveFormat,
};
use eframe::egui;
use export_sheet::{ExportSheet, ExportSheetAction, ReplaceAlert};
use icons::Icon;
pub use settings::Settings;
use sidebar::{Sidebar, SidebarAction};
use stitch_application::{FrameLoad, RollService, StitchService};
use stitch_domain::{
    normalized_rotation, rotation_is_identity, CoreResult, CurvePoint, EditSettings, Histogram,
    Homography, ImageId, ImageLocator, PanoramaId, RgbaImage, RollItem, SaveOptions, SourceImage,
    StitchOptions, StitchProgress, StitchResult, ToneCurve, TonePoint,
};
use stitch_renderer_wgpu::PreviewRenderer;
use stitch_ui_core::{PreviewTarget, StitchState, Workbench, WorkbenchStatus};

/// A user intent shared by the menu bar, keyboard shortcuts, the toolbar and
/// context menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    NewRoll,
    AddImages,
    OpenFolder,
    Export,
    ExportPhoto,
    Settings,
    Quit,
    NewPanorama,
    Stitch,
    StitchAll,
    RoughArrange,
    RemoveImage,
    LevelsAndCurves,
    Crop,
    ShowOriginal,
    ShowPanorama,
    ToggleSidebar,
    ToggleInspector,
    ZoomIn,
    ZoomOut,
    ZoomToFit,
}

impl Command {
    const ALL: [Self; 21] = [
        Self::NewRoll,
        Self::AddImages,
        Self::OpenFolder,
        Self::Export,
        Self::ExportPhoto,
        Self::Settings,
        Self::Quit,
        Self::NewPanorama,
        Self::Stitch,
        Self::StitchAll,
        Self::RoughArrange,
        Self::RemoveImage,
        Self::LevelsAndCurves,
        Self::Crop,
        Self::ShowOriginal,
        Self::ShowPanorama,
        Self::ToggleSidebar,
        Self::ToggleInspector,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomToFit,
    ];

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::NewRoll => "new-roll",
            Self::AddImages => "add-images",
            Self::OpenFolder => "open-folder",
            Self::Export => "export",
            Self::ExportPhoto => "export-photo",
            Self::Settings => "settings",
            Self::Quit => "quit",
            Self::NewPanorama => "new-panorama",
            Self::Stitch => "stitch",
            Self::StitchAll => "stitch-all",
            Self::RoughArrange => "rough-arrange",
            Self::RemoveImage => "remove-image",
            Self::LevelsAndCurves => "levels-and-curves",
            Self::Crop => "crop",
            Self::ShowOriginal => "show-original",
            Self::ShowPanorama => "show-panorama",
            Self::ToggleSidebar => "toggle-sidebar",
            Self::ToggleInspector => "toggle-inspector",
            Self::ZoomIn => "zoom-in",
            Self::ZoomOut => "zoom-out",
            Self::ZoomToFit => "zoom-to-fit",
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.id() == id)
    }

    /// Title-case labels with an ellipsis when another step follows, as the
    /// macOS Human Interface Guidelines ask for.
    pub(crate) fn menu_title(self) -> &'static str {
        match self {
            Self::NewRoll => "New Roll",
            Self::AddImages => "Add Images…",
            Self::OpenFolder => "Open Folder…",
            Self::Export => "Export Roll…",
            Self::ExportPhoto => "Export Photo…",
            Self::Settings => "Settings…",
            Self::Quit => "Quit Scan to Image",
            Self::NewPanorama => "New Panorama from Selection",
            Self::Stitch => "Stitch Panorama",
            Self::StitchAll => "Stitch All Panoramas",
            Self::RoughArrange => "Rough Arrange…",
            Self::RemoveImage => "Remove from Roll",
            Self::LevelsAndCurves => "Levels & Curves",
            Self::Crop => "Crop",
            Self::ShowOriginal => "Show Original",
            Self::ShowPanorama => "Show Panorama",
            Self::ToggleSidebar => "Show or Hide Sidebar",
            Self::ToggleInspector => "Show or Hide Inspector",
            Self::ZoomIn => "Zoom In",
            Self::ZoomOut => "Zoom Out",
            Self::ZoomToFit => "Zoom to Fit",
        }
    }

    /// Command-key shortcut (Control on Linux) plus any Shift or Option.
    pub(crate) fn shortcut(self) -> Option<(egui::Modifiers, egui::Key)> {
        use egui::{Key, Modifiers};
        let plain = Modifiers::NONE;
        let shift = Modifiers::SHIFT;
        let alt = Modifiers::ALT;
        Some(match self {
            Self::NewRoll => (plain, Key::N),
            Self::AddImages => (plain, Key::O),
            Self::OpenFolder => (shift, Key::O),
            Self::Export => (plain, Key::E),
            Self::ExportPhoto => (shift, Key::E),
            Self::Settings => (plain, Key::Comma),
            Self::Quit => (plain, Key::Q),
            Self::NewPanorama => (alt, Key::G),
            Self::Stitch => (plain, Key::R),
            Self::StitchAll => (alt, Key::R),
            Self::RoughArrange => (shift, Key::R),
            Self::RemoveImage => (plain, Key::Backspace),
            Self::LevelsAndCurves => (plain, Key::L),
            Self::Crop => (plain, Key::K),
            Self::ToggleSidebar => (alt, Key::S),
            Self::ToggleInspector => (alt, Key::I),
            Self::ZoomIn => (plain, Key::Equals),
            Self::ZoomOut => (plain, Key::Minus),
            Self::ZoomToFit => (plain, Key::Num9),
            Self::ShowOriginal | Self::ShowPanorama => return None,
        })
    }

    /// Commands that act on the sidebar must not fire while a text field
    /// is being edited, where the same keys edit text.
    fn conflicts_with_text(self) -> bool {
        matches!(self, Self::RemoveImage)
    }
}

enum WorkerEvent {
    Progress(StitchProgress),
    Done(Box<CoreResult<stitch_ui_core::StitchedPanorama>>),
}

enum ImportEvent {
    Frame(usize, Box<FrameLoad>),
    Done,
}

/// Loads the frames of an import in the background. Frames that finish
/// early wait in `ready` so they join the roll in file order.
struct ImportWorker {
    receiver: Receiver<ImportEvent>,
    handle: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    names: Vec<String>,
    ready: BTreeMap<usize, FrameLoad>,
    next: usize,
}

impl ImportWorker {
    /// Takes the frames that arrived. Returns true when the worker is done.
    fn receive(&mut self) -> bool {
        loop {
            match self.receiver.try_recv() {
                Ok(ImportEvent::Frame(index, result)) => {
                    self.ready.insert(index, *result);
                }
                Ok(ImportEvent::Done) | Err(TryRecvError::Disconnected) => return true,
                Err(TryRecvError::Empty) => return false,
            }
        }
    }

    /// The next frame in file order with its file name. Once the worker is
    /// done, frames after a gap left by a stop also come, still in order.
    fn next_frame(&mut self, done: bool) -> Option<(String, FrameLoad)> {
        let (&index, _) = self.ready.first_key_value()?;
        if index != self.next && !done {
            return None;
        }
        let (index, result) = self.ready.pop_first()?;
        self.next = index + 1;
        Some((self.names.get(index).cloned().unwrap_or_default(), result))
    }

    /// Waits for the worker thread. Returns true when the user stopped it.
    fn finish(mut self) -> bool {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.cancel.load(Ordering::Relaxed)
    }
}

struct StitchWorker {
    receiver: Receiver<WorkerEvent>,
    handle: Option<JoinHandle<()>>,
}

struct PreviewState {
    zoom: f32,
    pan: egui::Vec2,
    key: Option<(PreviewTarget, u32, u32)>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            key: None,
        }
    }
}

struct PreviewCallback {
    image: Option<std::sync::Arc<RgbaImage>>,
    revision: u64,
    ndc_rect: [f32; 4],
}

impl egui_wgpu::CallbackTrait for PreviewCallback {
    fn prepare(
        &self,
        device: &egui_wgpu::wgpu::Device,
        queue: &egui_wgpu::wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut egui_wgpu::wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<egui_wgpu::wgpu::CommandBuffer> {
        if let Some(renderer) = resources.get_mut::<PreviewRenderer>() {
            renderer.prepare(
                device,
                queue,
                self.image.as_ref(),
                self.revision,
                self.ndc_rect,
            );
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut egui_wgpu::wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(renderer) = resources.get::<PreviewRenderer>() {
            // egui-wgpu sets the viewport but not the scissor for callbacks.
            // Clip the image to the central panel so a zoomed image cannot
            // paint over the side panels.
            let clip = info.clip_rect_in_pixels();
            let screen = [info.screen_size_px[0] as i32, info.screen_size_px[1] as i32];
            let min_x = clip.left_px.max(0);
            let min_y = clip.top_px.max(0);
            let max_x = (clip.left_px + clip.width_px).min(screen[0]);
            let max_y = (clip.top_px + clip.height_px).min(screen[1]);
            if max_x > min_x && max_y > min_y {
                pass.set_scissor_rect(
                    min_x as u32,
                    min_y as u32,
                    (max_x - min_x) as u32,
                    (max_y - min_y) as u32,
                );
                renderer.paint(pass);
            }
        }
    }
}

/// What a click in the preview picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picker {
    FilmBase,
    Tone(TonePoint),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LevelChannel {
    Red,
    Green,
    Blue,
    Gray,
}

/// Default horizontal overlap when a rough layout starts.
const ARRANGE_OVERLAP: f32 = 0.15;

/// Smallest useful adjustment for each tone control.
const EXPOSURE_RANGE: f32 = 6.0;
const EXPOSURE_STEP: f64 = 0.01;
const CONTRAST_STEP: f64 = 0.005;
const LEVEL_STEP: f64 = 0.001;
const GAMMA_STEP: f64 = 0.001;

/// Visual size of the crop handles and the thinnest usable border.
const CROP_HANDLE_RADIUS: f32 = 7.0;
const CROP_HANDLE_SIZE: f32 = 6.0;
const CROP_MIN_SIZE: f32 = 12.0;
/// The straighten slider turns the photo this far, in degrees, to each side
/// of the nearest quarter turn.
const STRAIGHTEN_RANGE: f32 = 45.0;
const STRAIGHTEN_STEP: f64 = 0.1;

/// A crop selection in normalized image coordinates.
type CropDraft = egui::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CropHandle {
    New,
    Move,
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

#[derive(Clone, Copy, Debug)]
struct CropDrag {
    handle: CropHandle,
    origin: CropDraft,
    anchor: egui::Pos2,
}

struct ArrangeItem {
    id: ImageId,
    name: String,
    /// Top-left corner of the transformed bounds in reference-image pixels.
    position: egui::Vec2,
    /// Source image size after the edit rotation, in pixels.
    source_size: egui::Vec2,
    /// Clockwise placement rotation in degrees.
    rotation: f32,
    /// Placement scale relative to the source pixels.
    zoom: f32,
    texture: egui::TextureHandle,
}

impl ArrangeItem {
    fn transformed_size(&self) -> egui::Vec2 {
        transformed_size(self.source_size, self.rotation, self.zoom)
    }

    fn homography(&self) -> Homography {
        let rotation = Homography::rotation(f64::from(self.rotation));
        let scale = Homography::scale(f64::from(self.zoom), f64::from(self.zoom));
        let linear = rotation.then(&scale);
        let width = f64::from(self.source_size.x);
        let height = f64::from(self.source_size.y);
        let (min_x, min_y) = projected_bounds(&linear, width, height);
        Homography::translation(
            f64::from(self.position.x) - min_x,
            f64::from(self.position.y) - min_y,
        )
        .then(&linear)
    }
}

fn transformed_size(source: egui::Vec2, rotation: f32, zoom: f32) -> egui::Vec2 {
    let (sin, cos) = rotation.to_radians().sin_cos();
    let width = source.x * zoom;
    let height = source.y * zoom;
    egui::vec2(
        width * cos.abs() + height * sin.abs(),
        width * sin.abs() + height * cos.abs(),
    )
}

fn projected_bounds(homography: &Homography, width: f64, height: f64) -> (f64, f64) {
    let corners = [
        stitch_domain::Point::new(0.0, 0.0),
        stitch_domain::Point::new(width, 0.0),
        stitch_domain::Point::new(width, height),
        stitch_domain::Point::new(0.0, height),
    ];
    corners
        .into_iter()
        .filter_map(|corner| homography.transform(corner))
        .fold((f64::INFINITY, f64::INFINITY), |(min_x, min_y), point| {
            (min_x.min(point.x), min_y.min(point.y))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArrangeLayout {
    Horizontal,
    Vertical,
}

struct ArrangeState {
    items: Vec<ArrangeItem>,
    scale: f32,
    view_zoom: f32,
    /// Scroll offset to apply on the next frame, set by a pinch.
    scroll_to: Option<egui::Vec2>,
    scene: egui::Rect,
    drag: Option<usize>,
    selected: Option<usize>,
    layout: ArrangeLayout,
}

#[derive(Default)]
struct ArrangeAction {
    reset: Option<ArrangeLayout>,
    confirm: bool,
}

impl ArrangeState {
    fn reset_layout(&mut self) {
        self.drag = None;
        let extent = self
            .items
            .iter()
            .map(|item| match self.layout {
                ArrangeLayout::Horizontal => item.transformed_size().y,
                ArrangeLayout::Vertical => item.transformed_size().x,
            })
            .fold(0.0_f32, f32::max);
        let mut cursor = 0.0;
        for item in &mut self.items {
            let size = item.transformed_size();
            item.position = match self.layout {
                ArrangeLayout::Horizontal => egui::vec2(cursor, ((extent - size.y) * 0.5).max(0.0)),
                ArrangeLayout::Vertical => egui::vec2(((extent - size.x) * 0.5).max(0.0), cursor),
            };
            cursor += match self.layout {
                ArrangeLayout::Horizontal => size.x,
                ArrangeLayout::Vertical => size.y,
            } * (1.0 - ARRANGE_OVERLAP);
        }
        self.rebuild_scene();
    }

    fn rebuild_scene(&mut self) {
        let mut bounds = egui::Rect::NOTHING;
        for item in &self.items {
            let rect = egui::Rect::from_min_size(
                egui::pos2(item.position.x, item.position.y),
                item.transformed_size(),
            );
            bounds = bounds.union(rect);
        }
        if !bounds.is_positive() {
            bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1.0, 1.0));
        }
        self.scene = bounds.expand2(egui::vec2(
            bounds.width() * 0.25 + 200.0,
            bounds.height() * 0.25 + 200.0,
        ));
    }
}

/// Tabs of the inspector, as a segmented control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InspectorTab {
    Adjust,
    Info,
    Stitch,
}

/// Panoramas waiting for a batch stitch, stitched one after the other.
struct Batch {
    queue: VecDeque<PanoramaId>,
    total: usize,
}

/// A roll export that waits for the user to confirm replacing files.
struct PendingExport {
    folder: PathBuf,
    format: SaveFormat,
    quality: u8,
}

/// The egui application shell.
pub struct ScanToImgApp {
    was_busy: bool,
    workbench: Workbench,
    roll_service: RollService,
    stitch_service: StitchService,
    worker: Option<StitchWorker>,
    import: Option<ImportWorker>,
    batch: Option<Batch>,
    ctx: egui::Context,
    dialog: FileDialog,
    /// What the in-app or system folder panel was opened for.
    folder_for_export: bool,
    thumbnails: HashMap<ImageId, egui::TextureHandle>,
    options: StitchOptions,
    preview: PreviewState,
    gpu_available: bool,
    pending_paths: Vec<PathBuf>,
    picker: Option<Picker>,
    level_channel: LevelChannel,
    levels_open: bool,
    curve_drag: Option<usize>,
    crop_mode: bool,
    /// True while the user drags the straighten slider.
    straightening: bool,
    crop_draft: Option<CropDraft>,
    crop_drag: Option<CropDrag>,
    arrange_open: bool,
    arrange: Option<ArrangeState>,
    sidebar: Sidebar,
    show_sidebar: bool,
    show_inspector: bool,
    inspector_tab: InspectorTab,
    export_sheet: ExportSheet,
    replace_alert: Option<(ReplaceAlert, PendingExport)>,
    photo_format: SaveFormat,
    roll_title: Option<String>,
    settings: Settings,
    settings_open: bool,
    /// Settings ▸ Advanced: show stitch diagnostics and tuning in the
    /// inspector. Off by default; the details always go to the log.
    show_stitching_details: bool,
    #[cfg(target_os = "macos")]
    menu: Option<menu::MenuBar>,
    /// The window fills the screen; it has no window controls then.
    full_screen: bool,
    /// The frame and preview size a worker decodes now, and the channel
    /// that tells if the decode succeeded.
    preview_decode: Option<(ImageId, u32, Receiver<bool>)>,
}

impl ScanToImgApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        roll_service: RollService,
        stitch_service: StitchService,
        settings: Settings,
        pending_paths: Vec<PathBuf>,
    ) -> Self {
        let gpu_available = if let Some(state) = cc.wgpu_render_state.as_ref() {
            let renderer = PreviewRenderer::new(&state.device, state.target_format, 1);
            state.renderer.write().callback_resources.insert(renderer);
            true
        } else {
            log::error!("wgpu render state is unavailable; the preview will be disabled");
            false
        };

        style::apply(&cc.egui_ctx);
        #[cfg(target_os = "macos")]
        native::unify_title_bar();
        let options = StitchOptions::default();
        let mut workbench = Workbench::new();
        workbench.set_preview_size(roll_service.limits().preview_size);
        Self {
            was_busy: false,
            workbench,
            roll_service,
            stitch_service,
            worker: None,
            import: None,
            batch: None,
            ctx: cc.egui_ctx.clone(),
            dialog: FileDialog::default(),
            folder_for_export: false,
            thumbnails: HashMap::new(),
            options,
            preview: PreviewState::default(),
            gpu_available,
            pending_paths,
            picker: None,
            level_channel: LevelChannel::Red,
            levels_open: false,
            curve_drag: None,
            crop_mode: false,
            straightening: false,
            crop_draft: None,
            crop_drag: None,
            arrange_open: false,
            arrange: None,
            sidebar: Sidebar::new(),
            show_sidebar: true,
            show_inspector: true,
            inspector_tab: InspectorTab::Adjust,
            export_sheet: ExportSheet::new(),
            replace_alert: None,
            photo_format: SaveFormat::Jpeg,
            roll_title: None,
            settings,
            settings_open: false,
            show_stitching_details: std::env::var_os("SCAN_TO_IMG_STITCHING_DETAILS").is_some(),
            #[cfg(target_os = "macos")]
            menu: menu::MenuBar::install(&cc.egui_ctx),
            full_screen: false,
            preview_decode: None,
        }
    }

    /// Frames shown in Rough Arrange: the active panorama, or the whole roll
    /// while it has no panorama.
    fn arrange_frames(&self) -> Vec<ImageId> {
        let roll = self.workbench.roll();
        match self.workbench.active_panorama() {
            Some(id) => roll
                .panorama(id)
                .map(|panorama| panorama.frames().to_vec())
                .unwrap_or_default(),
            None if roll.panoramas().is_empty() => {
                roll.images().iter().map(|image| image.id).collect()
            }
            None => Vec::new(),
        }
    }

    /// Frames a Remove command acts on.
    fn removal_targets(&self) -> Vec<ImageId> {
        if self.sidebar.selection.is_empty() {
            match self.workbench.preview_target() {
                PreviewTarget::Image(id) => vec![id],
                PreviewTarget::Stitched => Vec::new(),
            }
        } else {
            self.sidebar.selection.clone()
        }
    }

    fn can_run(&self, command: Command) -> bool {
        let busy = self.workbench.is_busy();
        let empty = self.workbench.roll().is_empty();
        let has_preview = self.workbench.has_preview();
        match command {
            Command::NewRoll => !empty && !busy,
            Command::AddImages => !busy,
            Command::OpenFolder => !busy,
            Command::Export => !empty && !busy,
            Command::ExportPhoto => self.workbench.can_export() && has_preview,
            Command::Settings
            | Command::Quit
            | Command::ZoomIn
            | Command::ZoomOut
            | Command::ZoomToFit
            | Command::ToggleSidebar
            | Command::ToggleInspector => true,
            Command::NewPanorama => self.sidebar.selection.len() >= 2 && !busy,
            Command::Stitch => self.workbench.can_stitch(),
            Command::StitchAll => !busy && !self.workbench.unstitched_panoramas().is_empty(),
            Command::RoughArrange => self.arrange_frames().len() > 1 && !busy,
            Command::RemoveImage => !self.removal_targets().is_empty() && !busy,
            Command::LevelsAndCurves | Command::Crop | Command::ShowOriginal => has_preview,
            Command::ShowPanorama => self.workbench.result().is_some(),
        }
    }

    fn menu_title(&self, command: Command) -> &'static str {
        match command {
            Command::ToggleSidebar if self.show_sidebar => "Hide Sidebar",
            Command::ToggleSidebar => "Show Sidebar",
            Command::ToggleInspector if self.show_inspector => "Hide Inspector",
            Command::ToggleInspector => "Show Inspector",
            other => other.menu_title(),
        }
    }

    fn run_command(&mut self, ctx: &egui::Context, command: Command) {
        if !self.can_run(command)
            || (command.conflicts_with_text() && ctx.egui_wants_keyboard_input())
        {
            return;
        }
        match command {
            Command::NewRoll => {
                self.workbench.clear();
                self.thumbnails.clear();
                self.sidebar = Sidebar::new();
                self.close_arrange();
                self.batch = None;
            }
            Command::AddImages => self.request_file(DialogMode::AddImages),
            Command::OpenFolder => self.request_file(DialogMode::OpenFolder),
            Command::Export => self.export_sheet.open(),
            Command::ExportPhoto => self.request_file(DialogMode::SaveImage),
            Command::Settings => self.settings_open = true,
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::NewPanorama => {
                let frames = self.sidebar.selection.clone();
                self.group(frames);
            }
            Command::Stitch => self.start_stitch(ctx),
            Command::StitchAll => {
                let ids = self.workbench.unstitched_panoramas();
                self.start_batch(ctx, ids);
            }
            Command::RoughArrange => self.open_arrange(ctx),
            Command::RemoveImage => {
                let frames = self.removal_targets();
                self.remove(frames);
            }
            Command::LevelsAndCurves => {
                self.show_inspector = true;
                self.inspector_tab = InspectorTab::Adjust;
                self.levels_open = true;
            }
            Command::Crop => self.toggle_crop(),
            Command::ShowOriginal => {
                let show = self.workbench.show_edits();
                self.workbench.set_show_edits(!show);
            }
            Command::ShowPanorama => {
                let _ = self.workbench.show_stitched();
                self.picker = None;
            }
            Command::ToggleSidebar => self.show_sidebar = !self.show_sidebar,
            Command::ToggleInspector => self.show_inspector = !self.show_inspector,
            Command::ZoomIn => self.preview.zoom = (self.preview.zoom * 1.25).min(20.0),
            Command::ZoomOut => self.preview.zoom = (self.preview.zoom / 1.25).max(0.1),
            Command::ZoomToFit => {
                self.preview.zoom = 1.0;
                self.preview.pan = egui::Vec2::ZERO;
            }
        }
    }

    /// Commands chosen this frame. macOS delivers them through the menu bar,
    /// which owns the key equivalents; elsewhere they come from shortcuts.
    fn pending_commands(&mut self, ctx: &egui::Context) -> Vec<Command> {
        #[cfg(target_os = "macos")]
        if let Some(menu) = &self.menu {
            return menu.take_commands();
        }
        if self.dialog_open() {
            return Vec::new();
        }
        // Shortcuts with Shift or Option first, so Command-O does not also
        // match Shift-Command-O.
        let mut shortcuts: Vec<(Command, egui::KeyboardShortcut)> = Command::ALL
            .into_iter()
            .filter_map(|command| {
                let (modifiers, key) = command.shortcut()?;
                Some((
                    command,
                    egui::KeyboardShortcut::new(modifiers | egui::Modifiers::COMMAND, key),
                ))
            })
            .collect();
        shortcuts.sort_by_key(|(_, shortcut)| {
            std::cmp::Reverse(shortcut.modifiers.shift as u8 + shortcut.modifiers.alt as u8)
        });
        ctx.input_mut(|input| {
            shortcuts
                .into_iter()
                .filter(|(_, shortcut)| input.consume_shortcut(shortcut))
                .map(|(command, _)| command)
                .collect()
        })
    }

    fn dialog_open(&self) -> bool {
        self.dialog.is_open() || self.export_sheet.is_open() || self.replace_alert.is_some()
    }

    fn toggle_crop(&mut self) {
        self.crop_mode = !self.crop_mode;
        self.crop_drag = None;
        self.straightening = false;
        self.picker = None;
        self.crop_draft = if self.crop_mode {
            let crop = self.workbench.current_edits().crop;
            self.workbench.crop_preview().and_then(|preview| {
                crop.map(|crop| {
                    crop_to_normalized(crop, preview.source_width, preview.source_height)
                })
            })
        } else {
            None
        };
    }

    /// Opens the Open or Save panel for `mode`: the system panel on macOS,
    /// the matching in-app panel elsewhere.
    fn request_file(&mut self, mode: DialogMode) {
        let (start, filename) = match mode {
            DialogMode::AddImages | DialogMode::OpenFolder => (None, String::new()),
            DialogMode::SaveImage => (self.default_export_dir(), self.default_export_name()),
            DialogMode::SaveFolder => (self.default_export_dir(), String::new()),
        };
        self.folder_for_export = mode == DialogMode::SaveFolder;
        // SCAN_TO_IMG_BUILTIN_PANELS=1 shows the Linux panels on macOS, so
        // both can be checked on one machine.
        #[cfg(target_os = "macos")]
        if std::env::var_os("SCAN_TO_IMG_BUILTIN_PANELS").is_none() {
            if let Some(outcome) = native::run(mode, start, filename) {
                self.handle_dialog_outcome(outcome);
            }
            return;
        }
        self.dialog.open_in(mode, start, filename);
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(worker) = &self.worker {
            loop {
                match worker.receiver.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        let mut finished = false;
        for event in events {
            match event {
                WorkerEvent::Progress(progress) => self.workbench.report_progress(progress),
                WorkerEvent::Done(result) => {
                    match *result {
                        Ok(result) => self.workbench.finish_stitch(result),
                        Err(error) => self.workbench.fail_stitch_error(&error),
                    }
                    finished = true;
                }
            }
        }
        if disconnected && !finished {
            self.workbench
                .fail_stitch("The stitching worker stopped unexpectedly.");
            finished = true;
        }
        if finished {
            if let Some(mut worker) = self.worker.take() {
                if let Some(handle) = worker.handle.take() {
                    let _ = handle.join();
                }
            }
            self.next_in_batch(ctx);
        }
    }

    fn start_stitch(&mut self, ctx: &egui::Context) {
        match self.workbench.begin_stitch() {
            Ok(job) => self.spawn(ctx, job),
            Err(error) => self.workbench.fail_stitch(error.to_string()),
        }
    }

    /// Stitches panoramas one after the other in the background.
    fn start_batch(&mut self, ctx: &egui::Context, ids: Vec<PanoramaId>) {
        if ids.is_empty() || self.workbench.is_busy() {
            return;
        }
        self.workbench.queue_panoramas(&ids);
        self.batch = Some(Batch {
            total: ids.len(),
            queue: ids.into(),
        });
        self.next_in_batch(ctx);
    }

    fn next_in_batch(&mut self, ctx: &egui::Context) {
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        while let Some(id) = batch.queue.pop_front() {
            match self.workbench.begin_stitch_panorama(id) {
                Ok(job) => {
                    self.spawn(ctx, job);
                    return;
                }
                Err(error) => log::warn!("skipped a panorama in the batch: {error}"),
            }
        }
        let total = batch.total;
        self.batch = None;
        self.workbench.cancel_queue();
        let failed = self
            .workbench
            .roll_view()
            .panoramas
            .iter()
            .filter(|row| matches!(row.state, StitchState::Failed(_)))
            .count();
        let stitched = total.saturating_sub(failed);
        self.workbench.notify(match failed {
            0 => format!("Stitched {stitched} panorama{}.", plural(stitched)),
            _ => format!(
                "Stitched {stitched} panorama{}. {failed} need{} arranging by hand.",
                plural(stitched),
                if failed == 1 { "s" } else { "" }
            ),
        });
    }

    /// Batch progress for the title bar: done and total panoramas.
    fn batch_progress(&self) -> Option<(usize, usize)> {
        self.batch.as_ref().map(|batch| {
            let remaining = batch.queue.len() + usize::from(self.worker.is_some());
            (batch.total - remaining, batch.total)
        })
    }

    fn spawn(&mut self, ctx: &egui::Context, job: stitch_ui_core::StitchJob) {
        let service = self.stitch_service.clone();
        let roll_service = self.roll_service.clone();
        let (sender, receiver) = mpsc::channel();
        let progress_sender = sender.clone();
        let progress_context = ctx.clone();
        let finish_context = ctx.clone();
        let handle = std::thread::spawn(move || {
            let progress = move |progress: StitchProgress| {
                let _ = progress_sender.send(WorkerEvent::Progress(progress));
                progress_context.request_repaint();
            };
            let result = service.stitch_with_rotations(
                &job.images,
                &job.rotations,
                &job.manual,
                &job.options,
                &progress,
            );
            // Writing here keeps the full panorama off the UI thread and
            // out of memory once only its preview is needed.
            let panorama = result.map(|result: StitchResult| {
                stitch_ui_core::StitchedPanorama::store(result, &roll_service)
            });
            let _ = sender.send(WorkerEvent::Done(Box::new(panorama)));
            finish_context.request_repaint();
        });
        self.worker = Some(StitchWorker {
            receiver,
            handle: Some(handle),
        });
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        if self.workbench.is_busy() {
            self.pending_paths.extend(paths);
            return;
        }
        let mut images = Vec::new();
        let mut raw_files = 0usize;
        for path in paths {
            if path.is_dir() {
                images.extend(images_in_folder(&path));
            } else if is_supported_image(&path) {
                images.push(path);
            } else if is_raw_image(&path) {
                raw_files += 1;
            }
        }
        if images.is_empty() {
            if raw_files > 0 {
                self.workbench.notify(
                    "RAW files are not supported yet. Convert them to TIFF, JPEG or PNG first.",
                );
            } else {
                self.workbench
                    .notify("No supported images (PNG, JPEG, WebP, BMP, TIFF) were found.");
            }
            return;
        }
        let was_empty = self.workbench.roll().is_empty();
        let locators: Vec<ImageLocator> = images
            .iter()
            .map(|path| ImageLocator::from(path.as_path()))
            .collect();
        if let Err(error) = self.workbench.begin_import(locators.len()) {
            self.workbench.fail_stitch(error.to_string());
            return;
        }
        // The scans of one roll usually sit in a folder named after it.
        if was_empty && self.workbench.roll_name() == stitch_domain::UNTITLED_ROLL {
            if let Some(folder) = images
                .first()
                .and_then(|path| path.parent())
                .and_then(Path::file_name)
            {
                self.workbench.rename_roll(&folder.to_string_lossy());
            }
        }
        self.close_arrange();
        self.spawn_import(locators);
    }

    /// Loads frames on a worker, so the window keeps drawing and each frame
    /// shows as soon as it is decoded.
    fn spawn_import(&mut self, locators: Vec<ImageLocator>) {
        let service = self.roll_service.clone();
        let ctx = self.ctx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let names = locators.iter().map(ImageLocator::display_name).collect();
        let (sender, receiver) = mpsc::channel();
        let worker_cancel = cancel.clone();
        let handle = std::thread::spawn(move || {
            let frame_sender = sender.clone();
            let frame_ctx = ctx.clone();
            service.load_frames(&locators, &worker_cancel, &move |index, result| {
                let _ = frame_sender.send(ImportEvent::Frame(index, Box::new(result)));
                frame_ctx.request_repaint();
            });
            let _ = sender.send(ImportEvent::Done);
            ctx.request_repaint();
        });
        self.import = Some(ImportWorker {
            receiver,
            handle: Some(handle),
            cancel,
            names,
            ready: BTreeMap::new(),
            next: 0,
        });
    }

    /// Adds the frames that arrived, in file order, and ends the import
    /// when the worker is done.
    fn poll_import(&mut self) {
        let Some(import) = self.import.as_mut() else {
            return;
        };
        let done = import.receive();
        while let Some((name, result)) = import.next_frame(done) {
            match result {
                Ok(frame) => {
                    self.workbench.add_loaded_frame(frame);
                }
                Err(error) => self.workbench.skip_frame(&name, &error),
            }
        }
        if done {
            let cancelled = self.import.take().is_some_and(ImportWorker::finish);
            self.workbench.finish_import(cancelled);
        }
    }

    fn stop_import(&mut self) {
        if let Some(import) = &self.import {
            import.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Shows the decoded preview of the frame on the canvas, then starts the
    /// decode the canvas needs now. One decode runs at a time, so a frame
    /// that is no longer selected is not decoded.
    fn poll_preview_decode(&mut self) {
        if let Some((frame, size, receiver)) = &self.preview_decode {
            let decoded = match receiver.try_recv() {
                Ok(decoded) => decoded,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => false,
            };
            let (frame, size) = (*frame, *size);
            self.preview_decode = None;
            if decoded {
                self.workbench.preview_ready(frame);
            } else {
                self.workbench.preview_failed(frame, size);
            }
        }
        if let Some((frame, scan, size)) = self.workbench.pending_preview() {
            self.spawn_preview_decode(frame, scan, size);
        }
    }

    fn spawn_preview_decode(&mut self, frame: ImageId, scan: stitch_domain::Scan, size: u32) {
        let ctx = self.ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let decoded = scan
                .preview(size)
                .map_err(|error| log::warn!("cannot decode the preview of {frame:?}: {error}"))
                .is_ok();
            let _ = sender.send(decoded);
            ctx.request_repaint();
        });
        self.preview_decode = Some((frame, size, receiver));
    }

    fn close_arrange(&mut self) {
        self.arrange = None;
        self.arrange_open = false;
    }

    fn remove(&mut self, frames: Vec<ImageId>) {
        for id in frames {
            if let Err(error) = self.workbench.remove_image(id) {
                self.workbench.fail_stitch(error.to_string());
                break;
            }
            self.thumbnails.remove(&id);
        }
        self.sidebar.selection.clear();
        self.close_arrange();
    }

    fn group(&mut self, frames: Vec<ImageId>) {
        match self.workbench.group_frames(&frames) {
            Ok(id) => {
                self.sidebar.selection.clear();
                let _ = self.workbench.select_panorama(id);
                self.close_arrange();
            }
            Err(error) => self.workbench.notify(error.to_string()),
        }
    }

    fn handle_sidebar(&mut self, ctx: &egui::Context, actions: Vec<SidebarAction>) {
        for action in actions {
            let result = match action {
                SidebarAction::SelectFrame(id) => {
                    self.picker = None;
                    self.workbench.select_image(id)
                }
                SidebarAction::SelectPanorama(id) => {
                    self.picker = None;
                    self.workbench.select_panorama(id)
                }
                SidebarAction::Group(frames) => {
                    self.group(frames);
                    Ok(())
                }
                SidebarAction::AddToPanorama(frames, id) => {
                    self.workbench.add_to_panorama(&frames, id)
                }
                SidebarAction::MakeSingle(frames) => self.workbench.make_single(&frames),
                SidebarAction::Ungroup(id) => self.workbench.ungroup(id),
                SidebarAction::Rename(id, name) => {
                    self.workbench.rename_panorama(id, &name);
                    Ok(())
                }
                SidebarAction::Stitch(id) => {
                    let _ = self.workbench.select_panorama(id);
                    self.start_stitch(ctx);
                    Ok(())
                }
                SidebarAction::StitchAll => {
                    let ids = self.workbench.unstitched_panoramas();
                    self.start_batch(ctx, ids);
                    Ok(())
                }
                SidebarAction::RoughArrange(id) => {
                    let _ = self.workbench.select_panorama(id);
                    self.open_arrange(ctx);
                    Ok(())
                }
                SidebarAction::SetMonochrome(frames, monochrome) => {
                    self.workbench.set_monochrome(&frames, monochrome);
                    Ok(())
                }
                SidebarAction::Remove(frames) => {
                    self.remove(frames);
                    Ok(())
                }
            };
            if let Err(error) = result {
                self.workbench.notify(error.to_string());
            }
        }
    }

    /// File name offered by Export Photo: the photo's name in the roll export.
    fn default_export_name(&self) -> String {
        let item = match self.workbench.preview_target() {
            PreviewTarget::Image(id) => RollItem::Single(id),
            PreviewTarget::Stitched => match self.workbench.active_panorama() {
                Some(id) => RollItem::Panorama(id),
                None => return with_format_extension("FSC_001", self.photo_format),
            },
        };
        self.workbench
            .export_plan(self.photo_format.extension())
            .into_iter()
            .find(|entry| entry.item == item)
            .map(|entry| entry.file_name)
            .unwrap_or_else(|| with_format_extension("FSC_001", self.photo_format))
    }

    fn default_export_dir(&self) -> Option<PathBuf> {
        self.workbench
            .roll()
            .images()
            .first()
            .and_then(|image| Path::new(image.locator.as_str()).parent())
            .map(Path::to_path_buf)
    }

    fn handle_dialog_outcome(&mut self, outcome: DialogOutcome) {
        match outcome {
            DialogOutcome::AddImages(paths) => self.add_paths(paths),
            DialogOutcome::OpenFolder(folder) => {
                let images = images_in_folder(&folder);
                if images.is_empty() {
                    if folder_has_raw_images(&folder) {
                        self.workbench.notify(
                            "RAW files are not supported yet. Convert them to TIFF, JPEG or PNG first.",
                        );
                    } else if !self.workbench.is_busy() {
                        self.workbench.fail_stitch(format!(
                            "No supported images were found in {}.",
                            folder.display()
                        ));
                    }
                } else {
                    self.add_paths(images);
                }
            }
            DialogOutcome::SaveImage(mut path) => {
                match SaveFormat::from_path(&path) {
                    Some(format) => self.photo_format = format,
                    None => {
                        path.set_extension(self.photo_format.extension());
                    }
                }
                let locator = ImageLocator::from(path.as_path());
                match self.workbench.export_with_options(
                    &self.roll_service,
                    &locator,
                    &SaveOptions::default(),
                ) {
                    Ok(()) => self
                        .workbench
                        .notify(format!("Exported {}.", locator.display_name())),
                    Err(error) => self.workbench.fail_stitch(error.to_string()),
                }
            }
            DialogOutcome::SaveFolder(folder) => {
                if self.folder_for_export {
                    self.export_sheet.set_folder(folder);
                    self.export_sheet.open();
                }
            }
        }
    }

    /// Checks for files the export would replace and asks first.
    fn begin_roll_export(&mut self, export: PendingExport) {
        let existing: Vec<String> = self
            .workbench
            .export_plan(export.format.extension())
            .into_iter()
            .filter(|entry| entry.ready && export.folder.join(&entry.file_name).exists())
            .map(|entry| entry.file_name)
            .collect();
        if existing.is_empty() {
            self.export_roll(export);
        } else {
            let alert = ReplaceAlert::new(self.workbench.roll_folder_name(), existing);
            self.replace_alert = Some((alert, export));
        }
    }

    fn export_roll(&mut self, export: PendingExport) {
        if let Err(error) = std::fs::create_dir_all(&export.folder) {
            self.workbench.fail_stitch(format!(
                "Could not create the folder {}: {error}",
                export.folder.display()
            ));
            return;
        }
        let options = SaveOptions {
            jpeg_quality: export.quality,
        };
        match self.workbench.export_roll(
            &self.roll_service,
            &export.folder,
            export.format.extension(),
            &options,
        ) {
            Ok(count) => self.workbench.notify(format!(
                "Exported {count} photo{} to {}.",
                plural(count),
                self.workbench.roll_folder_name()
            )),
            Err(error) => self.workbench.fail_stitch(error.to_string()),
        }
        stitch_imaging::release_free_memory();
    }

    fn thumbnail(&mut self, ctx: &egui::Context, image: &SourceImage) -> egui::TextureHandle {
        self.thumbnails
            .entry(image.id)
            .or_insert_with(|| load_thumbnail(ctx, image))
            .clone()
    }

    fn thumbnail_of(&mut self, ctx: &egui::Context, id: ImageId) -> Option<egui::TextureHandle> {
        let image = self.workbench.roll().get(id)?.clone();
        Some(self.thumbnail(ctx, &image))
    }

    /// Subtitle under the roll name: status, or batch progress.
    fn subtitle(&self) -> String {
        if let Some((done, total)) = self.batch_progress() {
            return format!("Stitching {} of {total}", (done + 1).min(total));
        }
        match self.workbench.status() {
            WorkbenchStatus::Busy { .. } => "Stitching…".to_owned(),
            WorkbenchStatus::Loading { done, total } => {
                format!("Loading {} of {total}", (done + 1).min(*total))
            }
            WorkbenchStatus::Ready(message) => message.clone(),
            WorkbenchStatus::Empty | WorkbenchStatus::Failed(_) => {
                let view = self.workbench.roll_view();
                let frames = self.workbench.roll().len();
                if frames == 0 {
                    "No photos".to_owned()
                } else {
                    format!(
                        "{} panorama{} · {frames} photo{}",
                        view.panoramas.len(),
                        plural(view.panoramas.len()),
                        plural(frames)
                    )
                }
            }
        }
    }

    /// Overall progress for the title bar while a stitch runs.
    fn progress(&self) -> Option<f32> {
        if let WorkbenchStatus::Loading { done, total } = self.workbench.status() {
            return Some(*done as f32 / (*total).max(1) as f32);
        }
        let WorkbenchStatus::Busy { fraction, .. } = self.workbench.status() else {
            return None;
        };
        let current = fraction.unwrap_or(0.0);
        Some(match self.batch_progress() {
            Some((done, total)) if total > 0 => (done as f32 + current) / total as f32,
            _ => current,
        })
    }

    /// In full screen macOS shows the title bar toolbar as an opaque bar over
    /// the window content, so the toolbar is hidden while the window fills
    /// the screen.
    fn follow_full_screen(&mut self, ctx: &egui::Context) {
        let full_screen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
        if full_screen == self.full_screen {
            return;
        }
        self.full_screen = full_screen;
        #[cfg(target_os = "macos")]
        native::show_title_bar_toolbar(!full_screen);
    }

    /// A unified toolbar: on macOS it shares the title bar with the window
    /// controls and drags the window like a title bar does. Leading: sidebar
    /// and the roll. Center: adding, stitching and the photo tools. Trailing:
    /// Original, the inspector and the prominent Export.
    fn toolbar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let background = ui.interact(
            ui.max_rect(),
            ui.scope_id().with("toolbar-background"),
            egui::Sense::click_and_drag(),
        );
        if cfg!(target_os = "macos") {
            if background.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if background.double_clicked() {
                let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            }
        }

        let mut chosen = None;
        let full = ui.max_rect();
        ui.horizontal_centered(|ui| {
            if cfg!(target_os = "macos") && !self.full_screen {
                ui.add_space(MACOS_WINDOW_CONTROLS_WIDTH);
            }
            if icons::toolbar_button(
                ui,
                Icon::Sidebar,
                false,
                true,
                &self.tooltip(Command::ToggleSidebar),
            )
            .clicked()
            {
                chosen = Some(Command::ToggleSidebar);
            }
            ui.add_space(4.0);
            self.roll_title(ui);
            if let Some(progress) = self.progress() {
                ui.add(egui::ProgressBar::new(progress).desired_width(110.0));
            }
            if self.import.is_some() && ui.small_button("Stop").clicked() {
                self.stop_import();
            }
        });

        if self.crop_mode {
            ui.put(
                egui::Rect::from_center_size(full.center(), egui::vec2(420.0, full.height())),
                |ui: &mut egui::Ui| self.crop_toolbar(ui),
            );
        } else {
            let center =
                egui::Rect::from_center_size(full.center(), egui::vec2(330.0, full.height()));
            ui.put(center, |ui: &mut egui::Ui| {
                ui.horizontal_centered(|ui| {
                    chosen = chosen.or(self.add_menu(ui));
                    chosen = chosen.or(self.stitch_menu(ui));
                    ui.add_space(6.0);
                    icons::toolbar_group(ui, |ui| {
                        chosen = chosen.or(self.tool_buttons(ui));
                    });
                })
                .response
            });
        }

        let trailing_width = if cfg!(target_os = "macos") {
            220.0
        } else {
            260.0
        };
        let trailing = egui::Rect::from_min_max(
            egui::pos2(full.right() - trailing_width, full.top()),
            full.right_bottom(),
        );
        ui.put(trailing, |ui: &mut egui::Ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                if !cfg!(target_os = "macos") {
                    chosen = chosen.or(self.main_menu(ui));
                    ui.add_space(6.0);
                }
                let export = prominent("Export");
                if ui
                    .add_enabled(self.can_run(Command::Export) && !self.crop_mode, export)
                    .on_hover_text(self.tooltip(Command::Export))
                    .clicked()
                {
                    chosen = Some(Command::Export);
                }
                ui.add_space(6.0);
                icons::toolbar_group(ui, |ui| {
                    if icons::toolbar_button(
                        ui,
                        Icon::Inspector,
                        self.show_inspector,
                        true,
                        &self.tooltip(Command::ToggleInspector),
                    )
                    .clicked()
                    {
                        chosen = Some(Command::ToggleInspector);
                    }
                    let original = !self.workbench.show_edits();
                    if icons::toolbar_button(
                        ui,
                        Icon::Compare,
                        original,
                        self.can_run(Command::ShowOriginal),
                        "Show Original",
                    )
                    .clicked()
                    {
                        chosen = Some(Command::ShowOriginal);
                    }
                });
            })
            .response
        });
        if let Some(command) = chosen {
            self.run_command(ctx, command);
        }
    }

    fn tooltip(&self, command: Command) -> String {
        let title = self.menu_title(command);
        match command.shortcut() {
            Some((modifiers, key)) => {
                let shortcut =
                    egui::KeyboardShortcut::new(modifiers | egui::Modifiers::COMMAND, key);
                let mac = cfg!(target_os = "macos");
                let names = if mac {
                    &egui::ModifierNames::SYMBOLS
                } else {
                    &egui::ModifierNames::NAMES
                };
                format!("{title}  {}", shortcut.format(names, mac))
            }
            None => title.to_owned(),
        }
    }

    /// The roll name, renamed in place like a document title.
    fn roll_title(&mut self, ui: &mut egui::Ui) {
        let subtitle = self.subtitle();
        let full = ui.max_rect();
        let rect = egui::Rect::from_min_size(
            egui::pos2(ui.cursor().left(), full.center().y - 16.0),
            egui::vec2(200.0, 32.0),
        );
        let builder = egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min));
        ui.scope_builder(builder, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            match self.roll_title.as_mut() {
                Some(draft) => {
                    let response = ui.add(
                        egui::TextEdit::singleline(draft)
                            .desired_width(180.0)
                            .font(egui::TextStyle::Body),
                    );
                    response.request_focus();
                    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
                    if escape {
                        self.roll_title = None;
                    } else if enter || response.lost_focus() {
                        let name = draft.clone();
                        self.workbench.rename_roll(&name);
                        self.roll_title = None;
                    }
                }
                None => {
                    let name = egui::RichText::new(self.workbench.roll_name()).strong();
                    if ui
                        .add(egui::Label::new(name).sense(egui::Sense::click()))
                        .on_hover_text("Rename Roll")
                        .on_hover_cursor(egui::CursorIcon::Text)
                        .clicked()
                    {
                        self.roll_title = Some(self.workbench.roll_name().to_owned());
                    }
                }
            }
            ui.add(egui::Label::new(egui::RichText::new(subtitle).small().weak()).truncate());
        });
    }

    fn add_menu(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut chosen = None;
        let response = icons::pull_down_button(
            ui,
            Icon::AddPhoto,
            self.can_run(Command::OpenFolder),
            "Add Images or Open Folder",
        );
        egui::Popup::menu(&response).show(|ui| {
            for command in [Command::AddImages, Command::OpenFolder] {
                if ui
                    .add_enabled(
                        self.can_run(command),
                        egui::Button::new(command.menu_title()),
                    )
                    .clicked()
                {
                    chosen = Some(command);
                }
            }
        });
        chosen
    }

    /// The primary menu of a Linux header bar. macOS has these commands in
    /// the app menu.
    fn main_menu(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut chosen = None;
        let response = icons::toolbar_button(ui, Icon::Menu, false, true, "Main Menu");
        egui::Popup::menu(&response).show(|ui| {
            for (index, command) in [Command::Settings, Command::Quit].into_iter().enumerate() {
                if index == 1 {
                    ui.separator();
                }
                let button = egui::Button::new(command.menu_title())
                    .shortcut_text(shortcut_text(ui.ctx(), command));
                if ui.add_enabled(self.can_run(command), button).clicked() {
                    chosen = Some(command);
                }
            }
        });
        chosen
    }

    fn stitch_menu(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut chosen = None;
        let response = icons::pull_down_button(
            ui,
            Icon::Stitch,
            !self.workbench.roll().is_empty(),
            "Stitch",
        );
        egui::Popup::menu(&response).show(|ui| {
            for (index, command) in [
                Command::Stitch,
                Command::StitchAll,
                Command::RoughArrange,
                Command::NewPanorama,
            ]
            .into_iter()
            .enumerate()
            {
                if index == 2 || index == 3 {
                    ui.separator();
                }
                let button = egui::Button::new(command.menu_title())
                    .shortcut_text(shortcut_text(ui.ctx(), command));
                if ui.add_enabled(self.can_run(command), button).clicked() {
                    chosen = Some(command);
                }
            }
        });
        chosen
    }

    /// Move, the three pickers and Crop. One tool is active at a time.
    fn tool_buttons(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let enabled = self.workbench.has_preview();
        if icons::toolbar_button(
            ui,
            Icon::Hand,
            self.picker.is_none(),
            enabled,
            "Move and Zoom",
        )
        .clicked()
        {
            self.picker = None;
        }
        for (icon, picker, tip) in [
            (Icon::Eyedropper, Picker::FilmBase, "Pick Film Base"),
            (
                Icon::EyedropperBlack,
                Picker::Tone(TonePoint::Black),
                "Pick Black Point",
            ),
            (
                Icon::EyedropperWhite,
                Picker::Tone(TonePoint::White),
                "Pick White Point",
            ),
        ] {
            let active = self.picker == Some(picker);
            if icons::toolbar_button(ui, icon, active, enabled, tip).clicked() {
                self.picker = (!active).then_some(picker);
            }
        }
        icons::toolbar_button(ui, Icon::Crop, false, enabled, &self.tooltip(Command::Crop))
            .clicked()
            .then_some(Command::Crop)
    }

    /// Crop is a temporary editing state: the toolbar shows only its
    /// controls, with Cancel and Done. The straighten slider is below the
    /// photo.
    fn crop_toolbar(&mut self, ui: &mut egui::Ui) -> egui::Response {
        ui.horizontal_centered(|ui| {
            let mut edits = self.workbench.current_edits();
            icons::toolbar_group(ui, |ui| {
                if icons::toolbar_button(ui, Icon::RotateLeft, false, true, "Rotate Left").clicked()
                {
                    self.turn_crop(edits.view_rotation() - 90.0);
                }
                if icons::toolbar_button(ui, Icon::RotateRight, false, true, "Rotate Right")
                    .clicked()
                {
                    self.turn_crop(edits.view_rotation() + 90.0);
                }
                if icons::toolbar_button(ui, Icon::FlipHorizontal, false, true, "Flip Horizontal")
                    .clicked()
                {
                    self.flip_crop(stitch_domain::edit::Flip::Horizontal);
                }
                if icons::toolbar_button(ui, Icon::FlipVertical, false, true, "Flip Vertical")
                    .clicked()
                {
                    self.flip_crop(stitch_domain::edit::Flip::Vertical);
                }
            });
            edits = self.workbench.current_edits();
            ui.add_space(8.0);
            if ui.button("Select All").clicked() {
                self.crop_draft = Some(full_crop());
            }
            ui.add_space(8.0);
            if ui.button("Cancel").clicked() {
                self.crop_mode = false;
                self.crop_draft = None;
                self.crop_drag = None;
                self.straightening = false;
            }
            let done = prominent("Done");
            if ui.add(done).clicked() {
                self.apply_crop(&mut edits);
            }
        })
        .response
    }

    /// The straighten slider: a fine turn around the nearest quarter turn,
    /// so the user can level the film edge against the crop grid.
    fn straighten_bar(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let view = self.workbench.current_edits().view_rotation();
        let quarter = normalized_rotation((view / 90.0).round() * 90.0);
        let mut fine = view - (view / 90.0).round() * 90.0;
        let palette = style::palette(ui.visuals());
        let builder = egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Center));
        ui.scope_builder(builder, |ui| {
            egui::Frame::new()
                .fill(palette.hud)
                .stroke(egui::Stroke::new(1.0, palette.separator))
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Straighten");
                        let slider = ui.add(
                            egui::Slider::new(&mut fine, -STRAIGHTEN_RANGE..=STRAIGHTEN_RANGE)
                                .step_by(STRAIGHTEN_STEP)
                                .fixed_decimals(1)
                                .suffix("°"),
                        );
                        self.straightening = slider.dragged();
                        if slider.changed() {
                            self.turn_crop(quarter + fine);
                        }
                        if ui
                            .add_enabled(fine.abs() > 1e-3, egui::Button::new("Reset"))
                            .clicked()
                        {
                            self.turn_crop(quarter);
                        }
                    });
                });
        });
    }

    /// Turns the photo in crop mode to `view_rotation` degrees as the viewer
    /// sees it. The selection turns with the photo and stays inside it.
    fn turn_crop(&mut self, view_rotation: f32) {
        let mut edits = self.workbench.current_edits();
        let before = edits.view_rotation();
        let Some(photo_size) = self.workbench.crop_preview().map(|crop| crop.photo_size) else {
            return;
        };
        edits.set_view_rotation(view_rotation);
        let after = edits.view_rotation();
        if before.to_bits() == after.to_bits() {
            return;
        }
        self.workbench.update_current_edits(edits);
        self.crop_draft = Some(turned_crop_draft(
            self.crop_draft,
            photo_size,
            before,
            after,
        ));
        self.crop_drag = None;
    }

    /// Mirrors the photo in crop mode. The selection mirrors with it.
    fn flip_crop(&mut self, flip: stitch_domain::edit::Flip) {
        use stitch_domain::edit::Flip;
        let mut edits = self.workbench.current_edits();
        let Some(size) = self.workbench.oriented_size() else {
            return;
        };
        edits.toggle_flip(flip, size);
        self.workbench.update_current_edits(edits);
        self.crop_draft = self.crop_draft.map(|draft| match flip {
            Flip::Horizontal => {
                egui::Rect::from_x_y_ranges(1.0 - draft.max.x..=1.0 - draft.min.x, draft.y_range())
            }
            Flip::Vertical => {
                egui::Rect::from_x_y_ranges(draft.x_range(), 1.0 - draft.max.y..=1.0 - draft.min.y)
            }
        });
        self.crop_drag = None;
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        centered(ui, |ui| {
            segmented(
                ui,
                &mut self.inspector_tab,
                &[
                    (InspectorTab::Adjust, "Adjust"),
                    (InspectorTab::Info, "Info"),
                    (InspectorTab::Stitch, "Stitch"),
                ],
            );
        });
        ui.add_space(10.0);
        rule(ui, 0.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 0,
                        bottom: 20,
                    })
                    .show(ui, |ui| match self.inspector_tab {
                        InspectorTab::Adjust => self.adjust_tab(ui),
                        InspectorTab::Info => self.metadata(ui),
                        InspectorTab::Stitch => self.stitch_tab(ui),
                    });
            });
    }

    /// A picker in the inspector: on while it waits for a click in the photo.
    fn tool_toggle(&mut self, ui: &mut egui::Ui, icon: Icon, picker: Picker, hint: &str) {
        let active = self.picker == Some(picker);
        if icons::toolbar_button(ui, icon, active, true, hint).clicked() {
            if !active && self.crop_mode {
                self.toggle_crop();
            }
            self.picker = (!active).then_some(picker);
        }
    }

    /// Histogram and disclosure groups: Negative, Light, Levels & Curves,
    /// Geometry.
    fn adjust_tab(&mut self, ui: &mut egui::Ui) {
        if !self.workbench.has_preview() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.weak("Select a photo or stitch a panorama to adjust it.");
            });
            return;
        }
        if let Some(histogram) = self.workbench.histogram() {
            draw_histogram(ui, &histogram);
        }

        let mut edits = self.workbench.current_edits();
        let mut changed = false;

        disclosure(ui, "Negative", true, |ui| {
            form_row(ui, "Invert", |ui| {
                changed |= ui.checkbox(&mut edits.invert, "").changed();
            });
            form_row(ui, "Film", |ui| {
                let mut mono = edits.monochrome;
                segmented(ui, &mut mono, &[(false, "Color"), (true, "B&W")]);
                if mono != edits.monochrome {
                    edits.monochrome = mono;
                    changed = true;
                }
            });
            form_row(ui, "Film base", |ui| {
                match edits.film_base {
                    Some(base) => draw_swatch(ui, base),
                    None => {
                        ui.weak("None");
                    }
                }
                self.tool_toggle(
                    ui,
                    Icon::Eyedropper,
                    Picker::FilmBase,
                    "Pick the film base in the photo",
                );
                if ui.button("Auto").clicked() {
                    if let Some(preview) = self.workbench.unedited_preview() {
                        edits.film_base = Some(stitch_domain::suggest_film_base(&preview.image));
                        changed = true;
                    }
                }
                if edits.film_base.is_some() && ui.button("Clear").clicked() {
                    edits.film_base = None;
                    changed = true;
                }
            });
        });

        disclosure(ui, "Light", true, |ui| {
            form_row(ui, "Tone range", |ui| {
                self.tool_toggle(
                    ui,
                    Icon::EyedropperBlack,
                    Picker::Tone(TonePoint::Black),
                    "Pick the black point: click the darkest part of the photo",
                );
                self.tool_toggle(
                    ui,
                    Icon::EyedropperWhite,
                    Picker::Tone(TonePoint::White),
                    "Pick the white point: click the lightest part of the photo",
                );
                if ui
                    .button("Reset")
                    .on_hover_text("Reset the black and white levels")
                    .clicked()
                {
                    for levels in [
                        &mut edits.levels.red,
                        &mut edits.levels.green,
                        &mut edits.levels.blue,
                        &mut edits.levels.gray,
                    ] {
                        levels.black = 0.0;
                        levels.white = 1.0;
                    }
                    changed = true;
                }
            });
            changed |= slider_row(
                ui,
                "Exposure",
                &mut edits.exposure,
                -EXPOSURE_RANGE..=EXPOSURE_RANGE,
                2,
                EXPOSURE_STEP,
            );
            changed |= slider_row(
                ui,
                "Contrast",
                &mut edits.contrast,
                -1.0..=1.0,
                3,
                CONTRAST_STEP,
            );
        });

        rule(ui, 14.0);
        let levels = egui::CollapsingHeader::new(egui::RichText::new("Levels & Curves").strong())
            .id_salt("levels-and-curves")
            .open(self.levels_open.then_some(true))
            .show(ui, |ui| {
                changed |= self.tone_controls(ui, &mut edits);
            });
        if self.levels_open {
            levels.header_response.scroll_to_me(Some(egui::Align::TOP));
            self.levels_open = false;
        }

        disclosure(ui, "Geometry", false, |ui| {
            form_row(ui, "Rotate", |ui| {
                let mut view = edits.view_rotation();
                let mut turned = false;
                if icons::toolbar_button(ui, Icon::RotateLeft, false, true, "Rotate Left").clicked()
                {
                    view -= 90.0;
                    turned = true;
                }
                if icons::toolbar_button(ui, Icon::RotateRight, false, true, "Rotate Right")
                    .clicked()
                {
                    view += 90.0;
                    turned = true;
                }
                turned |= ui
                    .add(
                        egui::DragValue::new(&mut view)
                            .range(0.0..=359.9)
                            .speed(0.25)
                            .suffix("°"),
                    )
                    .changed();
                if turned {
                    edits.set_view_rotation(view);
                    changed = true;
                }
            });
            form_row(ui, "Flip", |ui| {
                let size = self.workbench.oriented_size().unwrap_or((1, 1));
                if icons::toolbar_button(ui, Icon::FlipHorizontal, false, true, "Flip Horizontal")
                    .clicked()
                {
                    edits.toggle_flip(stitch_domain::edit::Flip::Horizontal, size);
                    changed = true;
                }
                if icons::toolbar_button(ui, Icon::FlipVertical, false, true, "Flip Vertical")
                    .clicked()
                {
                    edits.toggle_flip(stitch_domain::edit::Flip::Vertical, size);
                    changed = true;
                }
            });
            form_row(ui, "Crop", |ui| {
                if ui.button("Crop…").clicked() {
                    self.toggle_crop();
                }
                if edits.crop.is_some() && ui.button("Reset").clicked() {
                    edits.crop = None;
                    changed = true;
                }
            });
        });

        if changed {
            self.workbench.update_current_edits(edits.clone());
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let others = self.workbench.roll().len() > 1 || self.workbench.result().is_some();
            if ui
                .add_enabled(others, egui::Button::new("Copy to All"))
                .on_hover_text("Copy tone and color settings to every photo and panorama")
                .clicked()
            {
                self.workbench.apply_edits_to_all(edits.clone());
            }
            if ui.button("Reset All").clicked() {
                self.workbench.reset_current_edits();
            }
        });
    }

    fn apply_crop(&mut self, edits: &mut EditSettings) {
        if let (Some(draft), Some(preview)) = (self.crop_draft, self.workbench.crop_preview()) {
            if let Some(crop) =
                crop_from_normalized(draft, preview.source_width, preview.source_height)
            {
                edits.crop = Some(crop);
                self.workbench.update_current_edits(edits.clone());
            }
        }
        self.crop_mode = false;
        self.crop_draft = None;
        self.crop_drag = None;
        self.straightening = false;
    }

    fn metadata(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        if !self.workbench.has_preview() {
            ui.vertical_centered(|ui| {
                ui.weak("Select a photo or stitch a panorama to add details.");
            });
            return;
        }

        let mut metadata = self.workbench.current_metadata();
        let mut changed = false;
        disclosure(ui, "Camera", true, |ui| {
            changed |= metadata_field(ui, "Camera", "Nikon FM2", &mut metadata.camera);
            changed |= metadata_field(ui, "Lens", "Nikkor 50mm f/1.8", &mut metadata.lens);
            changed |= metadata_field(ui, "Focal length", "50 mm", &mut metadata.focal_length);
        });
        disclosure(ui, "Film", true, |ui| {
            changed |= metadata_field(ui, "Film", "Kodak Portra 400", &mut metadata.film);
            changed |= metadata_field(ui, "ISO", "400", &mut metadata.iso);
        });
        disclosure(ui, "Exposure", true, |ui| {
            changed |= metadata_field(ui, "Aperture", "f/2.8", &mut metadata.aperture);
            changed |= metadata_field(ui, "Shutter", "1/125", &mut metadata.shutter_speed);
        });
        disclosure(ui, "Date and Place", true, |ui| {
            changed |= metadata_field(ui, "Date", "YYYY-MM-DD", &mut metadata.date);
            changed |= metadata_field(ui, "Location", "", &mut metadata.location);
        });
        disclosure(ui, "Notes", true, |ui| {
            changed |= ui
                .add(
                    egui::TextEdit::multiline(&mut metadata.notes)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text("Development, scanner, push process…"),
                )
                .changed();
        });

        let mut reset = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let others = self.workbench.roll().len() > 1 || self.workbench.result().is_some();
            if ui
                .add_enabled(others, egui::Button::new("Copy to All"))
                .on_hover_text("Copy these details to every photo and panorama")
                .clicked()
            {
                self.workbench.apply_metadata_to_all(metadata.clone());
            }
            reset = ui.button("Reset").clicked();
        });

        if reset {
            self.workbench.reset_current_metadata();
        } else if changed {
            self.workbench.update_current_metadata(metadata);
        }
    }

    /// Name and stitch actions of the active panorama, then the batch.
    /// Diagnostics and tuning appear only with Show Stitching Details on.
    fn stitch_tab(&mut self, ui: &mut egui::Ui) {
        let view = self.workbench.roll_view();
        let active = self
            .workbench
            .active_panorama()
            .and_then(|id| view.panoramas.iter().find(|row| row.id == id));
        let mut command = None;
        disclosure(ui, "Panorama", true, |ui| match active {
            Some(row) => {
                form_row(ui, "Name", |ui| {
                    let mut name = if row.named {
                        row.name.clone()
                    } else {
                        String::new()
                    };
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut name)
                                .hint_text(row.name.as_str())
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        self.workbench.rename_panorama(row.id, &name);
                    }
                });
                form_row(ui, "Frames", |ui| {
                    ui.label(row.frames.len().to_string());
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.can_run(Command::Stitch), prominent("Stitch Panorama"))
                        .clicked()
                    {
                        command = Some(Command::Stitch);
                    }
                    if ui
                        .add_enabled(
                            self.can_run(Command::RoughArrange),
                            egui::Button::new("Rough Arrange…").min_size(egui::vec2(0.0, 28.0)),
                        )
                        .clicked()
                    {
                        command = Some(Command::RoughArrange);
                    }
                });
            }
            None => {
                ui.weak("Select a panorama in the sidebar.");
            }
        });

        let stitched = view
            .panoramas
            .iter()
            .filter(|row| row.state == StitchState::Stitched)
            .count();
        disclosure(ui, "All Panoramas", true, |ui| {
            form_row(ui, "Stitched", |ui| {
                ui.label(format!("{stitched} of {}", view.panoramas.len()));
            });
            ui.add_space(6.0);
            if ui
                .add_enabled(
                    self.can_run(Command::StitchAll),
                    egui::Button::new("Stitch All").min_size(egui::vec2(0.0, 28.0)),
                )
                .clicked()
            {
                command = Some(Command::StitchAll);
            }
        });

        if self.show_stitching_details {
            disclosure(ui, "Diagnostics", true, |ui| self.diagnostics(ui));
            disclosure(ui, "Stitch Tuning", false, |ui| self.settings(ui));
        }
        if let Some(command) = command {
            let ctx = ui.ctx().clone();
            self.run_command(&ctx, command);
        }
    }

    fn diagnostics(&self, ui: &mut egui::Ui) {
        let monospace = |text: String| egui::RichText::new(text).monospace().small();
        let Some(result) = self.workbench.result() else {
            if let Some(StitchState::Failed(message)) = self
                .workbench
                .active_panorama()
                .and_then(|id| self.workbench.panorama_state(id))
            {
                ui.label(monospace(message));
            } else {
                ui.weak("Stitch the panorama to see its diagnostics.");
            }
            return;
        };
        let diagnostics = &result.diagnostics;
        ui.label(monospace(format!(
            "canvas {}×{} · scale {:.0}% · {:.2} s",
            diagnostics.output_width,
            diagnostics.output_height,
            diagnostics.output_scale * 100.0,
            diagnostics.duration_ms as f64 / 1000.0
        )));
        ui.label(monospace(format!(
            "features {}",
            diagnostics
                .features_per_image
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )));
        for pair in &diagnostics.pairs {
            let from = self.workbench.frame_number(pair.from).unwrap_or(0);
            let to = self.workbench.frame_number(pair.to).unwrap_or(0);
            ui.label(monospace(format!(
                "{from} → {to}  matches {}  inliers {}  rms {:.2} px{}",
                pair.num_matches,
                pair.num_inliers,
                pair.rms_error,
                if pair.used_for_alignment {
                    ""
                } else {
                    "  rejected"
                }
            )));
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::Slider::new(&mut self.options.match_ratio, 0.5..=0.95).text("Match ratio"));
        ui.add(egui::Slider::new(&mut self.options.min_inliers, 6..=200).text("Minimum inliers"));
        ui.add(
            egui::Slider::new(&mut self.options.ransac_threshold, 0.5..=20.0)
                .text("RANSAC threshold (px)"),
        );
        ui.add(
            egui::Slider::new(&mut self.options.max_analysis_dimension, 320..=4096)
                .text("Analysis size (px)"),
        );
        ui.add(
            egui::Slider::new(&mut self.options.max_features, 100..=8000)
                .text("Features per image"),
        );
        ui.add(egui::Slider::new(&mut self.options.feather_fraction, 0.0..=0.5).text("Feather"));
        ui.checkbox(
            &mut self.options.normalize_colors,
            "Normalize color and exposure across frames",
        );
        ui.add(
            egui::Slider::new(&mut self.options.max_canvas_dimension, 512..=16_384)
                .text("Max canvas side (px)"),
        );
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    *self.workbench.options() != self.options,
                    egui::Button::new("Apply"),
                )
                .clicked()
            {
                self.workbench.update_options(self.options.clone());
            }
            if ui.button("Reset").clicked() {
                self.options = StitchOptions::default();
            }
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .show(ctx, |ui| {
                if self.settings.memory_section(ui) {
                    self.apply_settings();
                }
                ui.add_space(8.0);
                ui.strong("Advanced");
                ui.checkbox(&mut self.show_stitching_details, "Show stitching details")
                    .on_hover_text("Show diagnostics and tuning in the Stitch inspector");
            });
        self.settings_open = open;
    }

    /// Hands changed settings to the services and saves them.
    fn apply_settings(&mut self) {
        let limits = self.settings.limits();
        self.roll_service.reconfigure(limits);
        self.workbench.set_preview_size(limits.preview_size);
        self.settings.save();
    }

    /// Errors that stop the user, shown as an alert.
    fn error_alert(&mut self, ctx: &egui::Context) {
        let WorkbenchStatus::Failed(message) = self.workbench.status().clone() else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("error-alert")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.strong("Something went wrong");
            ui.label(message);
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.button("OK").clicked()
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.workbench.acknowledge_error();
        }
    }

    /// What the canvas shows when there is no photo to preview: the frames of
    /// an unstitched panorama, or several selected frames, with a card that
    /// offers the next step.
    fn stage(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) -> bool {
        let selection = self.sidebar.selection.clone();
        let multiple = selection.len() > 1;
        let panorama = match self.workbench.preview_target() {
            PreviewTarget::Stitched if self.workbench.result().is_none() => {
                self.workbench.active_panorama()
            }
            _ => None,
        };
        if !multiple && panorama.is_none() {
            return false;
        }
        let view = self.workbench.roll_view();
        let row = panorama.and_then(|id| view.panoramas.iter().find(|row| row.id == id));
        let frames: Vec<ImageId> = if multiple {
            selection.clone()
        } else {
            row.map(|row| row.frames.iter().map(|frame| frame.id).collect())
                .unwrap_or_default()
        };
        let textures: Vec<egui::TextureHandle> = frames
            .iter()
            .filter_map(|id| self.thumbnail_of(ctx, *id))
            .collect();
        let mut command = None;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.18).max(12.0));
            let columns = textures.len().clamp(1, 4);
            let cell = ((ui.available_width() - 80.0) / columns as f32).clamp(80.0, 180.0);
            let tint = if multiple {
                egui::Color32::WHITE
            } else {
                egui::Color32::from_white_alpha(150)
            };
            for row in textures.chunks(columns) {
                let sizes: Vec<egui::Vec2> = row
                    .iter()
                    .map(|texture| fit_size(texture.size_vec2(), egui::vec2(cell, cell)))
                    .collect();
                let width =
                    sizes.iter().map(|size| size.x).sum::<f32>() + 6.0 * (sizes.len() as f32 - 1.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(((ui.available_width() - width) * 0.5).max(0.0));
                    for (texture, size) in row.iter().zip(sizes) {
                        ui.add(egui::Image::new(texture).fit_to_exact_size(size).tint(tint));
                    }
                });
            }
            ui.add_space(16.0);
            egui::Frame::group(ui.style())
                .corner_radius(12.0)
                .inner_margin(egui::Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    ui.set_max_width(360.0);
                    ui.vertical_centered(|ui| {
                        if multiple {
                            ui.strong(format!("{} frames selected", frames.len()));
                            ui.label("Group them to stitch them into one photo.");
                            if ui
                                .add_enabled(
                                    self.can_run(Command::NewPanorama),
                                    prominent(Command::NewPanorama.menu_title()),
                                )
                                .clicked()
                            {
                                command = Some(Command::NewPanorama);
                            }
                            return;
                        }
                        let Some(row) = row else {
                            return;
                        };
                        match &row.state {
                            StitchState::Failed(_) => {
                                ui.strong(format!("{} could not be stitched", row.name));
                                ui.label(
                                    "One frame shares no detail the app can match. \
                                     Place the frames by hand, then stitch again.",
                                );
                                if ui.add(prominent("Rough Arrange…")).clicked() {
                                    command = Some(Command::RoughArrange);
                                }
                            }
                            StitchState::Queued | StitchState::Stitching => {
                                ui.strong(if row.state == StitchState::Queued {
                                    "Waiting to stitch…"
                                } else {
                                    "Stitching…"
                                });
                                if let (StitchState::Stitching, Some(progress)) =
                                    (&row.state, self.progress())
                                {
                                    ui.add(egui::ProgressBar::new(progress).desired_width(220.0));
                                }
                                ui.weak("You can keep editing other photos.");
                            }
                            StitchState::NotStitched | StitchState::Stitched => {
                                ui.strong("Not stitched yet");
                                ui.label(format!(
                                    "{} frames. The app finds how they fit together.",
                                    row.frames.len()
                                ));
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(
                                            self.can_run(Command::StitchAll),
                                            egui::Button::new("Stitch All"),
                                        )
                                        .clicked()
                                    {
                                        command = Some(Command::StitchAll);
                                    }
                                    if ui
                                        .add_enabled(
                                            self.can_run(Command::Stitch),
                                            prominent("Stitch Panorama"),
                                        )
                                        .clicked()
                                    {
                                        command = Some(Command::Stitch);
                                    }
                                });
                            }
                        }
                    });
                });
        });
        if let Some(command) = command {
            self.run_command(ctx, command);
        }
        true
    }

    fn open_arrange(&mut self, ctx: &egui::Context) {
        let roll = self.workbench.roll();
        let images: Vec<SourceImage> = self
            .arrange_frames()
            .into_iter()
            .filter_map(|id| roll.get(id).cloned())
            .collect();
        if images.len() < 2 {
            self.workbench
                .notify("Group at least two frames before arranging them.");
            return;
        }
        let rotations: Vec<f32> = images
            .iter()
            .map(|image| self.workbench.edits(image.id).rotation)
            .collect();
        let sizes: Vec<egui::Vec2> = images
            .iter()
            .zip(rotations.iter())
            .map(|(image, rotation)| {
                let (width, height) =
                    RgbaImage::rotated_dimensions(image.width(), image.height(), *rotation);
                egui::vec2(width as f32, height as f32)
            })
            .collect();
        let manual = self.workbench.manual_placements();
        let first_height = sizes.first().map(|size| size.y).unwrap_or(0.0);
        let mut cursor = 0.0f32;
        let mut items = Vec::with_capacity(images.len());
        for (index, image) in images.iter().enumerate() {
            let source_size = sizes[index];
            let (position, rotation, zoom) = manual
                .get(&image.id)
                .copied()
                .and_then(|placement| decompose_placement(placement, source_size))
                .unwrap_or_else(|| {
                    (
                        egui::vec2(cursor, ((first_height - source_size.y) * 0.5).max(0.0)),
                        0.0,
                        1.0,
                    )
                });
            cursor = position.x
                + transformed_size(source_size, rotation, zoom).x * (1.0 - ARRANGE_OVERLAP);
            let texture = if rotation_is_identity(rotations[index]) {
                self.thumbnail(ctx, image)
            } else {
                let thumbnail = image.thumbnail.rotated(rotations[index]);
                texture_from_rgba(
                    ctx,
                    format!("arrange-{}-{}", image.id.0, rotations[index].to_bits()),
                    &thumbnail,
                )
            };
            items.push(ArrangeItem {
                id: image.id,
                name: image.name.clone(),
                position,
                source_size,
                rotation,
                zoom,
                texture,
            });
        }
        let max_side = sizes
            .iter()
            .map(|size| size.x.max(size.y))
            .fold(0.0_f32, f32::max)
            .max(1.0);
        let scale = (320.0 / max_side).clamp(0.01, 1.0);
        let mut state = ArrangeState {
            items,
            scale,
            view_zoom: 1.0,
            scroll_to: None,
            scene: egui::Rect::NOTHING,
            drag: None,
            selected: None,
            layout: ArrangeLayout::Horizontal,
        };
        state.rebuild_scene();
        self.arrange = Some(state);
        self.arrange_open = true;
    }

    fn apply_arrangement(&mut self, ctx: &egui::Context) {
        let Some(state) = self.arrange.take() else {
            return;
        };
        self.workbench.clear_manual_placements();
        for item in state.items.iter().skip(1) {
            self.workbench
                .set_manual_placement(item.id, item.homography());
        }
        self.arrange_open = false;
        self.start_stitch(ctx);
    }

    fn arrange_window(&mut self, ctx: &egui::Context) {
        if !self.arrange_open {
            return;
        }
        let mut open = true;
        let mut action = ArrangeAction::default();
        egui::Window::new("Rough Arrange")
            .open(&mut open)
            .default_size(egui::vec2(860.0, 620.0))
            .resizable(true)
            .show(ctx, |ui| {
                ui.weak("Drag the frames until they overlap. The first frame stays in place.");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Row").clicked() {
                        action.reset = Some(ArrangeLayout::Horizontal);
                    }
                    if ui.button("Column").clicked() {
                        action.reset = Some(ArrangeLayout::Vertical);
                    }
                    if ui.button("Apply and Stitch").clicked() {
                        action.confirm = true;
                    }
                });
                if let Some(state) = self.arrange.as_mut() {
                    if let Some(layout) = action.reset {
                        state.layout = layout;
                        state.reset_layout();
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label("View Zoom");
                        if ui.button("−").clicked() {
                            state.view_zoom = (state.view_zoom / 1.25).clamp(0.1, 4.0);
                        }
                        ui.add(
                            egui::Slider::new(&mut state.view_zoom, 0.1..=4.0)
                                .logarithmic(true)
                                .show_value(false),
                        );
                        if ui.button("+").clicked() {
                            state.view_zoom = (state.view_zoom * 1.25).clamp(0.1, 4.0);
                        }
                        if ui.button("Fit").clicked() {
                            state.view_zoom = 1.0;
                        }
                    });
                    if arrange_frame_controls(ui, state) {
                        state.rebuild_scene();
                    }
                    ui.separator();
                    draw_arrange(ui, state);
                }
            });
        self.arrange_open = open && !action.confirm;
        if action.confirm {
            self.apply_arrangement(ctx);
        } else if !self.arrange_open {
            self.arrange = None;
        }
    }

    fn tone_controls(&mut self, ui: &mut egui::Ui, edits: &mut EditSettings) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.level_channel, LevelChannel::Red, "R");
            ui.selectable_value(&mut self.level_channel, LevelChannel::Green, "G");
            ui.selectable_value(&mut self.level_channel, LevelChannel::Blue, "B");
            ui.selectable_value(&mut self.level_channel, LevelChannel::Gray, "Gray");
        });

        let levels = match self.level_channel {
            LevelChannel::Red => &mut edits.levels.red,
            LevelChannel::Green => &mut edits.levels.green,
            LevelChannel::Blue => &mut edits.levels.blue,
            LevelChannel::Gray => &mut edits.levels.gray,
        };
        changed |= ui
            .add(
                egui::Slider::new(&mut levels.black, 0.0..=0.9)
                    .text("Black")
                    .fixed_decimals(3)
                    .step_by(LEVEL_STEP)
                    .drag_value_speed(LEVEL_STEP),
            )
            .on_hover_text("Arrow keys move 0.001. Drag or type the value for fine control.")
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut levels.white, 0.1..=1.0)
                    .text("White")
                    .fixed_decimals(3)
                    .step_by(LEVEL_STEP)
                    .drag_value_speed(LEVEL_STEP),
            )
            .on_hover_text("Arrow keys move 0.001. Drag or type the value for fine control.")
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut levels.gamma, 0.1..=4.0)
                    .text("Gamma")
                    .fixed_decimals(3)
                    .step_by(GAMMA_STEP)
                    .drag_value_speed(GAMMA_STEP),
            )
            .on_hover_text("Arrow keys move 0.001. Drag or type the value for fine control.")
            .changed();

        let curve = match self.level_channel {
            LevelChannel::Red => &mut edits.curves.red,
            LevelChannel::Green => &mut edits.curves.green,
            LevelChannel::Blue => &mut edits.curves.blue,
            LevelChannel::Gray => &mut edits.curves.gray,
        };
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Tone curve");
            if ui.button("Reset Curve").clicked() {
                curve.reset();
                changed = true;
            }
        });
        let color = match self.level_channel {
            LevelChannel::Red => egui::Color32::from_rgb(230, 90, 90),
            LevelChannel::Green => egui::Color32::from_rgb(90, 220, 120),
            LevelChannel::Blue => egui::Color32::from_rgb(100, 150, 240),
            LevelChannel::Gray => egui::Color32::from_gray(210),
        };
        changed |= curve_editor(ui, curve, &mut self.curve_drag, color);
        ui.weak("Click adds a point. Drag moves it. Right-click removes an inner point.");
        changed
    }

    fn preview_area(&mut self, ui: &mut egui::Ui) {
        let crop_preview = if self.crop_mode {
            self.workbench.crop_preview()
        } else {
            None
        };
        let preview = if self.crop_mode {
            crop_preview.as_ref().map(|preview| preview.info())
        } else {
            self.workbench.preview()
        };
        let Some(preview) = preview else {
            ui.centered_and_justified(|ui| {
                ui.weak(if cfg!(target_os = "macos") {
                    "Drag scans here, or choose File ▸ Add Images."
                } else {
                    "Drag scans here, or click Add Images in the toolbar."
                });
            });
            return;
        };

        let image_size = egui::vec2(preview.image.width() as f32, preview.image.height() as f32);
        let key = (
            self.workbench.preview_target(),
            preview.image.width(),
            preview.image.height(),
        );
        if self.preview.key != Some(key) {
            let target_changed = self.preview.key.map(|previous| previous.0) != Some(key.0);
            self.preview.key = Some(key);
            self.preview.zoom = 1.0;
            self.preview.pan = egui::Vec2::ZERO;
            if self.crop_mode && target_changed {
                self.crop_draft = crop_preview.as_ref().and_then(|preview| {
                    self.workbench.current_edits().crop.map(|crop| {
                        crop_to_normalized(crop, preview.source_width, preview.source_height)
                    })
                });
                self.crop_drag = None;
            }
        }

        let available = ui.available_size();
        let (response, painter) = ui.allocate_painter(available, egui::Sense::click_and_drag());
        let viewport = response.rect;

        let fit = (viewport.width() / image_size.x)
            .min(viewport.height() / image_size.y)
            .max(0.0001);
        let scale = fit * self.preview.zoom;
        let display = image_size * scale;
        let center = viewport.center() + self.preview.pan;
        let image_rect = egui::Rect::from_center_size(center, display);

        let visible = image_rect.intersect(viewport);
        if visible.is_positive() {
            let ndc_rect = rect_in_ndc(image_rect, visible);
            painter.add(egui_wgpu::Callback::new_paint_callback(
                visible,
                PreviewCallback {
                    image: Some(preview.image.clone()),
                    revision: preview.revision ^ u64::from(self.crop_mode) << 62,
                    ndc_rect,
                },
            ));
        }

        if self.crop_mode {
            let straighten_rect = egui::Rect::from_center_size(
                egui::pos2(viewport.center().x, viewport.bottom() - 84.0),
                egui::vec2(viewport.width().min(380.0), 40.0),
            );
            let pointer = ui
                .input(|input| input.pointer.latest_pos())
                .filter(|position| !straighten_rect.contains(*position));
            if let Some(draft) = self.crop_draft {
                if let Some(position) = pointer {
                    let screen = normalized_rect_to_screen(draft, image_rect);
                    let cursor = crop_hit(screen, position)
                        .map(crop_cursor)
                        .unwrap_or(egui::CursorIcon::Crosshair);
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(cursor);
                    }
                }
                let rect = normalized_rect_to_screen(draft, image_rect);
                if self.straightening {
                    draw_crop_grid(&painter, rect, 9);
                } else if self.crop_drag.is_some() {
                    draw_crop_grid(&painter, rect, 3);
                }
                draw_crop_rect(&painter, rect, true);
            } else if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }

            let pressed = response.hovered() && ui.input(|input| input.pointer.primary_pressed());
            if pressed {
                if let Some(position) = pointer.filter(|position| image_rect.contains(*position)) {
                    let handle = self
                        .crop_draft
                        .map(|draft| normalized_rect_to_screen(draft, image_rect))
                        .and_then(|screen| crop_hit(screen, position))
                        .unwrap_or(CropHandle::New);
                    let anchor = screen_to_normalized(position, image_rect);
                    self.crop_drag = Some(CropDrag {
                        handle,
                        origin: self
                            .crop_draft
                            .unwrap_or_else(|| egui::Rect::from_min_size(anchor, egui::Vec2::ZERO)),
                        anchor,
                    });
                    if handle == CropHandle::New {
                        self.crop_draft = Some(egui::Rect::from_min_size(anchor, egui::Vec2::ZERO));
                    }
                }
            }
            if let Some(drag) = self.crop_drag {
                if ui.input(|input| input.pointer.primary_down()) {
                    if let Some(position) = pointer {
                        self.crop_draft = Some(update_crop_draft(drag, position, image_rect));
                    }
                } else {
                    self.crop_drag = None;
                }
            }
            self.straighten_bar(ui, straighten_rect);
        } else if response.dragged() {
            self.preview.pan += response.drag_delta();
        }
        if response.hovered() {
            let gesture = ViewGesture::read(ui);
            let anchor = gesture.pointer.unwrap_or(viewport.center());
            let mut zoom = self.preview.zoom * gesture.zoom;
            if response.double_clicked() && !self.crop_mode && self.picker.is_none() {
                // Like Photos and Preview: double-click toggles between the
                // fitted view and actual pixels around the clicked point.
                let actual = (1.0 / fit).max(1.0);
                zoom = if self.preview.zoom < actual * 0.99 {
                    actual
                } else {
                    1.0
                };
            }
            zoom = zoom.clamp(MIN_PREVIEW_ZOOM, (8.0 / fit).max(MAX_PREVIEW_ZOOM));
            if zoom != self.preview.zoom {
                let ratio = zoom / self.preview.zoom;
                let image_center = viewport.center() + self.preview.pan;
                let center = anchor - (anchor - image_center) * ratio;
                self.preview.pan = center - viewport.center();
                self.preview.zoom = zoom;
            }
            self.preview.pan += gesture.pan;
            if zoom <= 1.0 && gesture.zoom < 1.0 {
                // Zooming out past the fitted view recentres the photo.
                self.preview.pan *= 0.8;
            }
        }
        // Keep part of the photo in view, however far it is dragged.
        let display = image_size * fit * self.preview.zoom;
        let limit = (display + viewport.size()) * 0.5 - egui::vec2(48.0, 48.0);
        self.preview.pan = self
            .preview
            .pan
            .clamp(-limit.max(egui::Vec2::ZERO), limit.max(egui::Vec2::ZERO));

        if self.picker.is_some() && !self.crop_mode && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if let Some(picker) = self
            .picker
            .filter(|_| !self.crop_mode && response.clicked())
        {
            if let Some(position) = response.interact_pointer_pos() {
                if image_rect.contains(position) {
                    let x = (position.x - image_rect.left()) / image_rect.width();
                    let y = (position.y - image_rect.top()) / image_rect.height();
                    let picked = match picker {
                        Picker::FilmBase => self.workbench.pick_film_base(x, y),
                        Picker::Tone(point) => self.workbench.pick_tone_point(point, x, y),
                    };
                    if picked {
                        self.picker = None;
                    }
                }
            }
        }
        let photo_size = egui::vec2(preview.size.0 as f32, preview.size.1 as f32);
        self.canvas_overlays(ui, viewport, &preview.label, photo_size);
    }

    /// A chip naming the photo and a HUD with the zoom controls, floating
    /// over the canvas.
    fn canvas_overlays(
        &mut self,
        ui: &mut egui::Ui,
        viewport: egui::Rect,
        label: &str,
        size: egui::Vec2,
    ) {
        let palette = style::palette(ui.visuals());
        let overlay = |radius: u8, margin: egui::Margin| {
            egui::Frame::new()
                .fill(palette.hud)
                .stroke(egui::Stroke::new(1.0, palette.separator))
                .corner_radius(radius)
                .inner_margin(margin)
        };

        let chip = egui::RichText::new(format!("{label} · {} × {}", size.x, size.y))
            .size(11.0)
            .color(palette.secondary);
        let chip_rect = egui::Rect::from_min_size(
            viewport.min + egui::vec2(14.0, 14.0),
            egui::vec2(viewport.width() - 28.0, 22.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(chip_rect), |ui| {
            overlay(6, egui::Margin::symmetric(8, 3))
                .show(ui, |ui| ui.add(egui::Label::new(chip).truncate()));
        });

        let hud_rect = egui::Rect::from_center_size(
            egui::pos2(viewport.center().x, viewport.bottom() - 36.0),
            egui::vec2(156.0, 36.0),
        );
        let mut command = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(hud_rect), |ui| {
            overlay(12, egui::Margin::same(4))
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 20,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(64),
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if icons::toolbar_button(
                            ui,
                            Icon::ZoomOut,
                            false,
                            true,
                            &self.tooltip(Command::ZoomOut),
                        )
                        .clicked()
                        {
                            command = Some(Command::ZoomOut);
                        }
                        ui.add_sized(
                            [44.0, 28.0],
                            egui::Label::new(
                                egui::RichText::new(format!("{:.0}%", self.preview.zoom * 100.0))
                                    .size(12.0)
                                    .color(palette.secondary),
                            ),
                        );
                        for (icon, zoom) in [
                            (Icon::ZoomIn, Command::ZoomIn),
                            (Icon::Fit, Command::ZoomToFit),
                        ] {
                            if icons::toolbar_button(ui, icon, false, true, &self.tooltip(zoom))
                                .clicked()
                            {
                                command = Some(zoom);
                            }
                        }
                    });
                });
        });
        if let Some(command) = command {
            let ctx = ui.ctx().clone();
            self.run_command(&ctx, command);
        }
    }
}

impl ScanToImgApp {
    /// Gives the freed decode buffers back to the system when an import, a
    /// stitch or a batch stitch ends.
    fn release_memory_when_idle(&mut self) {
        let busy = self.workbench.is_busy()
            || self.worker.is_some()
            || self.import.is_some()
            || self.batch.is_some();
        if self.was_busy && !busy {
            stitch_imaging::release_free_memory();
        }
        self.was_busy = busy;
    }
}

impl eframe::App for ScanToImgApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.follow_full_screen(&ctx);
        self.poll_worker(&ctx);
        self.poll_import();
        self.poll_preview_decode();
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        // Files dropped during a stitch wait until the worker finishes, so a
        // panorama always belongs to the frames it was computed from.
        self.pending_paths.extend(dropped);
        if !self.pending_paths.is_empty() && !self.workbench.is_busy() {
            let paths = std::mem::take(&mut self.pending_paths);
            self.add_paths(paths);
        }

        for command in self.pending_commands(&ctx) {
            self.run_command(&ctx, command);
        }
        #[cfg(target_os = "macos")]
        if let Some(mut menu) = self.menu.take() {
            menu.update(
                |command| self.can_run(command),
                |command| self.menu_title(command),
            );
            self.menu = Some(menu);
        }

        if let Some(outcome) = self.dialog.show(&ctx) {
            self.handle_dialog_outcome(outcome);
        }
        self.arrange_window(&ctx);
        self.settings_window(&ctx);
        self.error_alert(&ctx);

        let roll_name = self.workbench.roll_name().to_owned();
        let folder_name = self.workbench.roll_folder_name();
        let workbench = &self.workbench;
        let action = self
            .export_sheet
            .show(&ctx, &roll_name, &folder_name, &|extension| {
                workbench.export_plan(extension)
            });
        match action {
            Some(ExportSheetAction::ChooseFolder) => self.request_file(DialogMode::SaveFolder),
            Some(ExportSheetAction::Export {
                folder,
                format,
                quality,
            }) => self.begin_roll_export(PendingExport {
                folder,
                format,
                quality,
            }),
            None => {}
        }
        if let Some((mut alert, export)) = self.replace_alert.take() {
            match alert.show(&ctx) {
                Some(true) => self.export_roll(export),
                Some(false) => self.export_sheet.open(),
                None => self.replace_alert = Some((alert, export)),
            }
        }

        let toolbar_height = if cfg!(target_os = "macos") {
            MACOS_TITLE_BAR_HEIGHT
        } else {
            44.0
        };
        let palette = style::palette(&ctx.global_style().visuals);
        egui::Panel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(palette.toolbar)
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 10,
                        top: 0,
                        bottom: 0,
                    }),
            )
            .exact_size(toolbar_height)
            .resizable(false)
            .show(ui, |ui| {
                self.toolbar(&ctx, ui);
            });
        if self.show_sidebar {
            egui::Panel::left("sidebar")
                .frame(egui::Frame::new().fill(palette.sidebar))
                .resizable(true)
                .default_size(256.0)
                .size_range(220.0..=380.0)
                .show(ui, |ui| {
                    let view = self.workbench.roll_view();
                    let active = self.workbench.active_panorama();
                    let shown = match self.workbench.preview_target() {
                        PreviewTarget::Image(id) => Some(id),
                        PreviewTarget::Stitched => None,
                    };
                    let busy = self.workbench.is_busy();
                    let mut thumbnails = std::mem::take(&mut self.thumbnails);
                    let roll = self.workbench.roll();
                    let mut thumbnail = |id: ImageId| {
                        if let Some(texture) = thumbnails.get(&id) {
                            return Some(texture.clone());
                        }
                        let image = roll.get(id)?;
                        let texture = load_thumbnail(&ctx, image);
                        thumbnails.insert(id, texture.clone());
                        Some(texture)
                    };
                    let actions = self
                        .sidebar
                        .show(ui, &view, active, shown, busy, &mut thumbnail);
                    self.thumbnails = thumbnails;
                    self.handle_sidebar(&ctx, actions);
                });
        }
        if self.show_inspector {
            egui::Panel::right("inspector")
                .frame(egui::Frame::new().fill(palette.inspector))
                .resizable(true)
                .default_size(300.0)
                .size_range(260.0..=420.0)
                .show(ui, |ui| self.inspector(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.canvas))
            .show(ui, |ui| {
                if self.stage(&ctx, ui) {
                    return;
                }
                if self.gpu_available {
                    self.preview_area(ui);
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.colored_label(
                            egui::Color32::from_rgb(230, 110, 110),
                            "GPU preview unavailable. Start the app with a wgpu-capable backend.",
                        );
                    });
                }
            });
        self.release_memory_when_idle();
    }
}

fn load_thumbnail(ctx: &egui::Context, image: &SourceImage) -> egui::TextureHandle {
    let thumbnail = image.thumbnail.as_ref();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [thumbnail.width() as usize, thumbnail.height() as usize],
        thumbnail.pixels(),
    );
    ctx.load_texture(
        format!("thumbnail-{}", image.id.0),
        color,
        egui::TextureOptions::LINEAR,
    )
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

fn shortcut_text(ctx: &egui::Context, command: Command) -> String {
    command
        .shortcut()
        .map(|(modifiers, key)| {
            ctx.format_shortcut(&egui::KeyboardShortcut::new(
                modifiers | egui::Modifiers::COMMAND,
                key,
            ))
        })
        .unwrap_or_default()
}

fn prominent(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(egui::Color32::WHITE))
        .fill(style::ACCENT)
        .corner_radius(7)
        .min_size(egui::vec2(0.0, 28.0))
}

/// A separator across the whole panel, `inset` being the margin of the
/// content it sits in.
fn rule(ui: &mut egui::Ui, inset: f32) {
    let rect = ui.available_rect_before_wrap();
    let stroke = egui::Stroke::new(1.0, style::palette(ui.visuals()).separator);
    ui.painter().hline(
        (rect.left() - inset)..=(rect.right() + inset),
        rect.top(),
        stroke,
    );
    ui.add_space(1.0);
}

/// A segmented control: one choice of a few, drawn as joined buttons.
fn segmented<T: Copy + PartialEq>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let palette = style::palette(ui.visuals());
    let mut changed = false;
    egui::Frame::new()
        .fill(palette.control)
        .corner_radius(7)
        .inner_margin(2.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (option, label) in options {
                    let selected = *value == *option;
                    let button = egui::Button::new(egui::RichText::new(*label).size(12.0))
                        .fill(if selected {
                            palette.segment
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .corner_radius(5)
                        .min_size(egui::vec2(52.0, 20.0));
                    if ui.add(button).clicked() && !selected {
                        *value = *option;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// A row of the inspector: a right-aligned label column, then the controls.
fn form_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(egui::vec2(FORM_LABEL_WIDTH, 28.0), layout, |ui| {
            ui.set_min_width(FORM_LABEL_WIDTH);
            ui.label(egui::RichText::new(label).size(12.0).weak());
        });
        add(ui);
    });
}

const FORM_LABEL_WIDTH: f32 = 84.0;

/// A labelled slider as in the mockup: the name and value on one line, the
/// slider across the full width below.
fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    step: f64,
) -> bool {
    let mut changed = false;
    ui.add_space(6.0);
    egui::Sides::new().height(20.0).show(
        ui,
        |ui| {
            ui.label(egui::RichText::new(label).size(12.0));
        },
        |ui| {
            changed |= ui
                .add(
                    egui::DragValue::new(value)
                        .range(range.clone())
                        .fixed_decimals(decimals)
                        .speed(step),
                )
                .changed();
        },
    );
    ui.spacing_mut().slider_width = ui.available_width();
    ui.visuals_mut().selection.bg_fill = style::ACCENT;
    changed |= ui
        .add(
            egui::Slider::new(value, range)
                .show_value(false)
                .step_by(step),
        )
        .on_hover_text("Arrow keys move one step. Type the value for fine control.")
        .changed();
    changed
}

/// Centers content of unknown width, using its width from the last frame.
fn centered(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let id = ui.scope_id().with("centered-width");
    let width: f32 = ui.data(|data| data.get_temp(id)).unwrap_or(0.0);
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - width) * 0.5).max(0.0));
        let start = ui.cursor().left();
        add(ui);
        let measured = ui.min_rect().right() - start;
        if (measured - width).abs() > 0.5 {
            ui.data_mut(|data| data.insert_temp(id, measured));
            ui.ctx().request_repaint();
        }
    });
}

/// A disclosure group with a bold title, as inspectors use.
fn disclosure(ui: &mut egui::Ui, title: &str, open: bool, add: impl FnOnce(&mut egui::Ui)) {
    rule(ui, 14.0);
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .id_salt(title)
        .default_open(open)
        .show(ui, add);
}

const MIN_PREVIEW_ZOOM: f32 = 0.1;
const MAX_PREVIEW_ZOOM: f32 = 20.0;

/// Trackpad and mouse input for a zoomable view, following macOS conventions:
/// two-finger scrolling pans (with system momentum), pinching or
/// Command-scrolling zooms, and a mouse wheel without a modifier zooms too,
/// since a wheel has no other use in a photo viewer.
struct ViewGesture {
    pan: egui::Vec2,
    zoom: f32,
    pointer: Option<egui::Pos2>,
}

impl ViewGesture {
    fn read(ui: &egui::Ui) -> Self {
        ui.input(|input| {
            let mut pan = egui::Vec2::ZERO;
            let mut zoom = input.zoom_delta();
            for event in &input.events {
                let egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                if modifiers.command || modifiers.ctrl {
                    // egui already turned this into zoom_delta.
                    continue;
                }
                match unit {
                    egui::MouseWheelUnit::Point => pan += *delta,
                    egui::MouseWheelUnit::Line => zoom *= (delta.y * 0.12).exp(),
                    egui::MouseWheelUnit::Page => zoom *= (delta.y * 0.5).exp(),
                }
            }
            Self {
                pan,
                zoom,
                pointer: input.pointer.hover_pos(),
            }
        })
    }
}

/// Width kept free for the close, minimize and zoom buttons when the toolbar
/// shares the macOS title bar.
const MACOS_WINDOW_CONTROLS_WIDTH: f32 = 78.0;
/// Height of the standard macOS title bar, which the toolbar fills.
const MACOS_TITLE_BAR_HEIGHT: f32 = 52.0;

fn metadata_field(ui: &mut egui::Ui, label: &str, hint: &str, value: &mut String) -> bool {
    let mut changed = false;
    form_row(ui, label, |ui| {
        changed = ui
            .add(
                egui::TextEdit::singleline(value)
                    .desired_width(f32::INFINITY)
                    .hint_text(hint),
            )
            .changed();
    });
    changed
}

fn decompose_placement(
    placement: Homography,
    source_size: egui::Vec2,
) -> Option<(egui::Vec2, f32, f32)> {
    let width = f64::from(source_size.x);
    let height = f64::from(source_size.y);
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let corner = |x, y| placement.transform(stitch_domain::Point::new(x, y));
    let origin = corner(0.0, 0.0)?;
    let right = corner(width, 0.0)?;
    let bottom = corner(0.0, height)?;
    let opposite = corner(width, height)?;
    let dx = right.x - origin.x;
    let dy = right.y - origin.y;
    let length = (dx * dx + dy * dy).sqrt();
    if !length.is_finite() || length <= 1e-9 {
        return None;
    }
    let zoom = length / width;
    let rotation = normalized_rotation(dy.atan2(dx).to_degrees() as f32);
    let min_x = origin.x.min(right.x).min(bottom.x).min(opposite.x);
    let min_y = origin.y.min(right.y).min(bottom.y).min(opposite.y);
    if !zoom.is_finite() || !min_x.is_finite() || !min_y.is_finite() {
        return None;
    }
    Some((
        egui::vec2(min_x as f32, min_y as f32),
        rotation,
        zoom as f32,
    ))
}

fn texture_from_rgba(ctx: &egui::Context, name: String, image: &RgbaImage) -> egui::TextureHandle {
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.pixels(),
    );
    ctx.load_texture(name, color, egui::TextureOptions::LINEAR)
}

fn arrange_corners(item: &ArrangeItem, origin: egui::Pos2, scale: f32) -> [egui::Pos2; 4] {
    let placement = item.homography();
    let width = f64::from(item.source_size.x);
    let height = f64::from(item.source_size.y);
    [(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)].map(|(x, y)| {
        let point = placement
            .transform(stitch_domain::Point::new(x, y))
            .unwrap_or_default();
        origin + egui::vec2(point.x as f32, point.y as f32) * scale
    })
}

fn arrange_frame_controls(ui: &mut egui::Ui, state: &mut ArrangeState) -> bool {
    let Some(index) = state.selected else {
        ui.weak("Click a frame to rotate or scale it.");
        return false;
    };
    if index >= state.items.len() {
        state.selected = None;
        return false;
    }
    let reference = index == 0;
    let item = &mut state.items[index];
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Frame {} · {}", index + 1, item.name));
        ui.add_enabled_ui(!reference, |ui| {
            if ui
                .button("Left 90°")
                .on_hover_text("Rotate counter-clockwise")
                .clicked()
            {
                item.rotation = normalized_rotation(item.rotation - 90.0);
                changed = true;
            }
            if ui
                .button("Right 90°")
                .on_hover_text("Rotate clockwise")
                .clicked()
            {
                item.rotation = normalized_rotation(item.rotation + 90.0);
                changed = true;
            }
            changed |= ui
                .add(
                    egui::DragValue::new(&mut item.rotation)
                        .speed(0.5)
                        .suffix("°"),
                )
                .changed();
            changed |= ui
                .add(
                    egui::Slider::new(&mut item.zoom, 0.1..=4.0)
                        .logarithmic(true)
                        .text("Scale"),
                )
                .changed();
            if ui.button("Reset Frame").clicked() {
                item.rotation = 0.0;
                item.zoom = 1.0;
                changed = true;
            }
        });
        if reference {
            ui.weak("The reference frame stays fixed.");
        }
    });
    item.rotation = normalized_rotation(item.rotation);
    changed
}

fn draw_arrange(ui: &mut egui::Ui, state: &mut ArrangeState) {
    let viewport = ui.available_size();
    let viewport_rect = egui::Rect::from_min_size(ui.cursor().min, viewport);
    let scale = state.scale * state.view_zoom;
    let scene = state.scene;
    let desired = egui::vec2(
        (scene.width() * scale).max(viewport.x.max(320.0)),
        (scene.height() * scale).max(viewport.y.max(320.0)),
    );
    let mut area = egui::ScrollArea::both().auto_shrink([false, false]);
    if let Some(offset) = state.scroll_to.take() {
        area = area.scroll_offset(offset);
    }
    let output = area.show(ui, |ui| {
        let (response, painter) = ui.allocate_painter(desired, egui::Sense::hover());
        let canvas = response.rect;
        painter.rect_filled(canvas, 0.0, egui::Color32::from_gray(22));
        let scene_px = scene.size() * scale;
        let origin = canvas.min + ((canvas.size() - scene_px) * 0.5) - scene.min.to_vec2() * scale;

        for index in 0..state.items.len() {
            let (id, corners) = {
                let item = &state.items[index];
                (item.id, arrange_corners(item, origin, scale))
            };
            let bounds = egui::Rect::from_points(&corners);
            let sense = if index == 0 {
                egui::Sense::click()
            } else {
                egui::Sense::click_and_drag()
            };
            let interaction =
                ui.interact(bounds, ui.scope_id().with(("arrange-frame", id.0)), sense);
            if interaction.clicked() {
                state.selected = Some(index);
            }
            if index > 0 {
                if interaction.drag_started() {
                    state.drag = Some(index);
                    state.selected = Some(index);
                }
                if interaction.dragged() && state.drag == Some(index) {
                    state.items[index].position += interaction.drag_delta() / scale;
                }
                if interaction.drag_stopped() && state.drag == Some(index) {
                    state.drag = None;
                }
                if interaction.hovered() {
                    ui.ctx().set_cursor_icon(if interaction.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
            }

            let item = &state.items[index];
            let corners = arrange_corners(item, origin, scale);
            let mut mesh = egui::Mesh::with_texture(item.texture.id());
            let uvs = [
                egui::pos2(0.0, 0.0),
                egui::pos2(1.0, 0.0),
                egui::pos2(1.0, 1.0),
                egui::pos2(0.0, 1.0),
            ];
            for (position, uv) in corners.into_iter().zip(uvs) {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: position,
                    uv,
                    color: egui::Color32::WHITE,
                });
            }
            mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
            painter.add(egui::Shape::mesh(mesh));

            let stroke = if state.drag == Some(index) || state.selected == Some(index) {
                egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(255, 200, 60))
            } else if index == 0 {
                egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(90, 170, 240))
            } else {
                egui::Stroke::new(1.0_f32, egui::Color32::from_gray(120))
            };
            painter.add(egui::Shape::closed_line(corners.to_vec(), stroke));
            let caption = if index == 0 {
                format!("1 · {} · reference", item.name)
            } else {
                format!("{} · {}", index + 1, item.name)
            };
            painter.text(
                egui::Rect::from_points(&corners).left_top() + egui::vec2(5.0, 4.0),
                egui::Align2::LEFT_TOP,
                caption,
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
        }
    });

    // Two-finger scrolling pans through the scroll area; a pinch zooms the
    // layout around the pointer.
    let pointer = ui.input(|input| input.pointer.hover_pos());
    let zoom = ui.input(|input| input.zoom_delta());
    if let Some(pointer) = pointer.filter(|pointer| viewport_rect.contains(*pointer)) {
        let view_zoom = (state.view_zoom * zoom).clamp(0.1, 4.0);
        if view_zoom != state.view_zoom {
            let ratio = view_zoom / state.view_zoom;
            let local = pointer - viewport_rect.min;
            let offset = (output.state.clamped_offset() + local) * ratio - local;
            state.view_zoom = view_zoom;
            state.scroll_to = Some(offset.max(egui::Vec2::ZERO));
        }
    }
}

fn curve_to_screen(point: CurvePoint, rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        rect.left() + point.x * rect.width(),
        rect.bottom() - point.y * rect.height(),
    )
}

fn screen_to_curve(position: egui::Pos2, rect: egui::Rect) -> CurvePoint {
    CurvePoint {
        x: ((position.x - rect.left()) / rect.width()).clamp(0.0, 1.0),
        y: ((rect.bottom() - position.y) / rect.height()).clamp(0.0, 1.0),
    }
}

fn nearest_curve_point(
    points: &[CurvePoint],
    position: egui::Pos2,
    rect: egui::Rect,
) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .map(|(index, point)| (index, curve_to_screen(*point, rect).distance(position)))
        .filter(|(_, distance)| *distance <= 12.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

/// A square tone-curve editor with add, drag and remove interactions.
fn curve_editor(
    ui: &mut egui::Ui,
    curve: &mut ToneCurve,
    drag: &mut Option<usize>,
    color: egui::Color32,
) -> bool {
    let side = ui.available_width().clamp(160.0, 280.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, egui::Color32::from_gray(18));

    for step in 0..=4 {
        let t = step as f32 / 4.0;
        let x = rect.left() + t * rect.width();
        let y = rect.bottom() - t * rect.height();
        let stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_gray(38));
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            stroke,
        );
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            stroke,
        );
    }
    painter.line_segment(
        [
            curve_to_screen(CurvePoint { x: 0.0, y: 0.0 }, rect),
            curve_to_screen(CurvePoint { x: 1.0, y: 1.0 }, rect),
        ],
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(70)),
    );

    let mut points = curve.points().to_vec();
    let mut changed = false;

    if response.drag_started() {
        if let Some(position) = response.interact_pointer_pos() {
            match nearest_curve_point(&points, position, rect) {
                Some(index) => *drag = Some(index),
                None => {
                    let point = screen_to_curve(position, rect);
                    points.push(point);
                    points.sort_by(|a, b| a.x.total_cmp(&b.x));
                    *drag = points
                        .iter()
                        .position(|candidate| (candidate.x - point.x).abs() < 1e-6);
                }
            }
            changed = true;
        }
    }

    if response.dragged() {
        if let (Some(index), Some(position)) = (*drag, response.interact_pointer_pos()) {
            let mut updated = screen_to_curve(position, rect);
            if index == 0 {
                updated.x = 0.0;
            } else if index + 1 == points.len() {
                updated.x = 1.0;
            } else {
                let low = points[index - 1].x + 0.004;
                let high = points[index + 1].x - 0.004;
                updated.x = updated.x.clamp(low, high.max(low));
            }
            if let Some(point) = points.get_mut(index) {
                *point = updated;
                changed = true;
            }
        }
    }
    if response.drag_stopped() {
        *drag = None;
    }

    if response.clicked() {
        if let Some(position) = response.interact_pointer_pos() {
            if nearest_curve_point(&points, position, rect).is_none() {
                points.push(screen_to_curve(position, rect));
                changed = true;
            }
        }
    }
    if response.secondary_clicked() {
        if let Some(position) = response.interact_pointer_pos() {
            if let Some(index) = nearest_curve_point(&points, position, rect) {
                if index > 0 && index + 1 < points.len() {
                    points.remove(index);
                    *drag = None;
                    changed = true;
                }
            }
        }
    }

    if changed {
        curve.set_points(points);
    }

    let samples: Vec<egui::Pos2> = (0..=128)
        .map(|step| {
            let x = step as f32 / 128.0;
            curve_to_screen(
                CurvePoint {
                    x,
                    y: curve.evaluate(x),
                },
                rect,
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        samples,
        egui::Stroke::new(1.5_f32, color),
    ));

    for (index, point) in curve.points().iter().enumerate() {
        let position = curve_to_screen(*point, rect);
        let radius = if *drag == Some(index) { 6.0 } else { 4.5 };
        painter.circle_filled(position, radius, color);
        painter.circle_stroke(
            position,
            radius,
            egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
        );
    }

    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    changed
}

fn full_crop() -> CropDraft {
    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
}

/// Moves a selection with the photo when it turns from `before` to `after`
/// degrees clockwise, as the viewer sees it. The selection keeps its size in
/// photo pixels and shrinks only to stay inside the turned photo, so it has
/// no empty corners. No selection starts from the whole photo.
fn turned_crop_draft(
    draft: Option<CropDraft>,
    (photo_width, photo_height): (u32, u32),
    before: f32,
    after: f32,
) -> CropDraft {
    let draft = draft.unwrap_or_else(full_crop);
    let canvas = |degrees: f32| {
        let (width, height) = RgbaImage::rotated_dimensions(photo_width, photo_height, degrees);
        egui::vec2(width as f32, height as f32)
    };
    let (old_canvas, new_canvas) = (canvas(before), canvas(after));
    let delta = (after - before).to_radians();
    let (sin, cos) = delta.sin_cos();
    let offset = (draft.center() - egui::pos2(0.5, 0.5)) * old_canvas;
    let mut center = egui::vec2(
        offset.x * cos - offset.y * sin,
        offset.x * sin + offset.y * cos,
    );
    let mut size = draft.size() * old_canvas;
    if ((after - before) / 90.0).round().rem_euclid(2.0) == 1.0 {
        size = egui::vec2(size.y, size.x);
    }

    let (sin, cos) = after.to_radians().sin_cos();
    let half_photo =
        egui::vec2(photo_width as f32, photo_height as f32) / 2.0 + egui::Vec2::splat(0.5);
    let inside = |point: egui::Vec2| {
        let across = point.x * cos + point.y * sin;
        let down = -point.x * sin + point.y * cos;
        across.abs() <= half_photo.x && down.abs() <= half_photo.y
    };
    let corners_inside = |center: egui::Vec2, size: egui::Vec2| {
        let half = size / 2.0;
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .into_iter()
            .all(|(x, y)| inside(center + egui::vec2(x * half.x, y * half.y)))
    };
    // The turned photo is convex and holds the canvas centre, so a binary
    // search finds the largest fitting step.
    let largest = |fits: &dyn Fn(f32) -> bool| {
        if fits(1.0) {
            return 1.0;
        }
        let (mut low, mut high) = (0.0_f32, 1.0_f32);
        for _ in 0..24 {
            let middle = (low + high) / 2.0;
            if fits(middle) {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    };
    center *= largest(&|step| inside(center * step));
    size *= largest(&|step| corners_inside(center, size * step));

    let min = egui::pos2(0.5, 0.5) + (center - size / 2.0) / new_canvas;
    let max = egui::pos2(0.5, 0.5) + (center + size / 2.0) / new_canvas;
    egui::Rect::from_min_max(
        egui::pos2(min.x.clamp(0.0, 1.0), min.y.clamp(0.0, 1.0)),
        egui::pos2(max.x.clamp(0.0, 1.0), max.y.clamp(0.0, 1.0)),
    )
}

/// Thin guide lines that split the selection into `divisions` columns and
/// rows: thirds while it moves, a fine grid while the photo turns.
fn draw_crop_grid(painter: &egui::Painter, rect: egui::Rect, divisions: u32) {
    let stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_white_alpha(90));
    for step in 1..divisions {
        let fraction = step as f32 / divisions as f32;
        let x = rect.left() + rect.width() * fraction;
        let y = rect.top() + rect.height() * fraction;
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            stroke,
        );
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            stroke,
        );
    }
}

fn crop_to_normalized(
    crop: stitch_domain::CropRect,
    source_width: u32,
    source_height: u32,
) -> CropDraft {
    let width = source_width.max(1) as f32;
    let height = source_height.max(1) as f32;
    egui::Rect::from_min_max(
        egui::pos2(crop.x as f32 / width, crop.y as f32 / height),
        egui::pos2(
            (crop.x + crop.width) as f32 / width,
            (crop.y + crop.height) as f32 / height,
        ),
    )
}

fn crop_from_normalized(
    draft: CropDraft,
    source_width: u32,
    source_height: u32,
) -> Option<stitch_domain::CropRect> {
    let width = source_width.max(1) as f32;
    let height = source_height.max(1) as f32;
    let left = (draft.min.x.clamp(0.0, 1.0) * width).round() as u32;
    let top = (draft.min.y.clamp(0.0, 1.0) * height).round() as u32;
    let right = (draft.max.x.clamp(0.0, 1.0) * width).round() as u32;
    let bottom = (draft.max.y.clamp(0.0, 1.0) * height).round() as u32;
    let x = left.min(source_width.saturating_sub(1));
    let y = top.min(source_height.saturating_sub(1));
    let width = right.saturating_sub(x).min(source_width - x);
    let height = bottom.saturating_sub(y).min(source_height - y);
    (width >= 8 && height >= 8).then_some(stitch_domain::CropRect {
        x,
        y,
        width,
        height,
    })
}

fn normalized_rect_to_screen(rect: CropDraft, image_rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(
            image_rect.left() + rect.min.x * image_rect.width(),
            image_rect.top() + rect.min.y * image_rect.height(),
        ),
        egui::pos2(
            image_rect.left() + rect.max.x * image_rect.width(),
            image_rect.top() + rect.max.y * image_rect.height(),
        ),
    )
}

fn screen_to_normalized(position: egui::Pos2, image_rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        ((position.x - image_rect.left()) / image_rect.width().max(1.0)).clamp(0.0, 1.0),
        ((position.y - image_rect.top()) / image_rect.height().max(1.0)).clamp(0.0, 1.0),
    )
}

fn crop_handle_position(handle: CropHandle, rect: egui::Rect) -> egui::Pos2 {
    let center = rect.center();
    match handle {
        CropHandle::NorthWest => rect.left_top(),
        CropHandle::North => egui::pos2(center.x, rect.top()),
        CropHandle::NorthEast => rect.right_top(),
        CropHandle::East => egui::pos2(rect.right(), center.y),
        CropHandle::SouthEast => rect.right_bottom(),
        CropHandle::South => egui::pos2(center.x, rect.bottom()),
        CropHandle::SouthWest => rect.left_bottom(),
        CropHandle::West => egui::pos2(rect.left(), center.y),
        CropHandle::Move | CropHandle::New => center,
    }
}

fn crop_hit(rect: egui::Rect, position: egui::Pos2) -> Option<CropHandle> {
    for handle in [
        CropHandle::NorthWest,
        CropHandle::North,
        CropHandle::NorthEast,
        CropHandle::East,
        CropHandle::SouthEast,
        CropHandle::South,
        CropHandle::SouthWest,
        CropHandle::West,
    ] {
        if crop_handle_position(handle, rect).distance(position) <= CROP_HANDLE_RADIUS {
            return Some(handle);
        }
    }
    rect.contains(position).then_some(CropHandle::Move)
}

fn crop_cursor(handle: CropHandle) -> egui::CursorIcon {
    match handle {
        CropHandle::New => egui::CursorIcon::Crosshair,
        CropHandle::Move => egui::CursorIcon::Grab,
        CropHandle::NorthWest | CropHandle::SouthEast => egui::CursorIcon::ResizeNwSe,
        CropHandle::NorthEast | CropHandle::SouthWest => egui::CursorIcon::ResizeNeSw,
        CropHandle::North | CropHandle::South => egui::CursorIcon::ResizeVertical,
        CropHandle::East | CropHandle::West => egui::CursorIcon::ResizeHorizontal,
    }
}

fn update_crop_draft(drag: CropDrag, pointer: egui::Pos2, image_rect: egui::Rect) -> CropDraft {
    let pointer = screen_to_normalized(pointer, image_rect);
    let min_width = (CROP_MIN_SIZE / image_rect.width().max(1.0)).min(0.5);
    let min_height = (CROP_MIN_SIZE / image_rect.height().max(1.0)).min(0.5);
    let rect = match drag.handle {
        CropHandle::New => egui::Rect::from_two_pos(drag.anchor, pointer),
        CropHandle::Move => {
            let delta = pointer - drag.anchor;
            let dx = delta.x.clamp(-drag.origin.min.x, 1.0 - drag.origin.max.x);
            let dy = delta.y.clamp(-drag.origin.min.y, 1.0 - drag.origin.max.y);
            drag.origin.translate(egui::vec2(dx, dy))
        }
        handle => {
            let mut min = drag.origin.min;
            let mut max = drag.origin.max;
            if matches!(
                handle,
                CropHandle::NorthWest | CropHandle::West | CropHandle::SouthWest
            ) {
                min.x = pointer.x;
            }
            if matches!(
                handle,
                CropHandle::NorthEast | CropHandle::East | CropHandle::SouthEast
            ) {
                max.x = pointer.x;
            }
            if matches!(
                handle,
                CropHandle::NorthWest | CropHandle::North | CropHandle::NorthEast
            ) {
                min.y = pointer.y;
            }
            if matches!(
                handle,
                CropHandle::SouthWest | CropHandle::South | CropHandle::SouthEast
            ) {
                max.y = pointer.y;
            }
            egui::Rect::from_two_pos(min, max)
        }
    };
    let rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x.clamp(0.0, 1.0), rect.min.y.clamp(0.0, 1.0)),
        egui::pos2(rect.max.x.clamp(0.0, 1.0), rect.max.y.clamp(0.0, 1.0)),
    );
    let width = rect.width().max(min_width);
    let height = rect.height().max(min_height);
    let min_x = rect.min.x.min(1.0 - width);
    let min_y = rect.min.y.min(1.0 - height);
    egui::Rect::from_min_size(egui::pos2(min_x, min_y), egui::vec2(width, height))
}

/// Projects the visible part of the image into the callback viewport.
fn rect_in_ndc(image_rect: egui::Rect, viewport: egui::Rect) -> [f32; 4] {
    let width = viewport.width().max(1.0);
    let height = viewport.height().max(1.0);
    [
        (image_rect.left() - viewport.left()) / width * 2.0 - 1.0,
        1.0 - (image_rect.top() - viewport.top()) / height * 2.0,
        (image_rect.right() - viewport.left()) / width * 2.0 - 1.0,
        1.0 - (image_rect.bottom() - viewport.top()) / height * 2.0,
    ]
}

fn draw_crop_rect(painter: &egui::Painter, rect: egui::Rect, active: bool) {
    if !rect.is_positive() {
        return;
    }
    painter.rect_filled(rect, 0.0, egui::Color32::from_white_alpha(14));
    let color = if active {
        egui::Color32::from_rgb(255, 200, 60)
    } else {
        egui::Color32::from_rgb(230, 160, 40)
    };
    painter.rect_stroke(
        rect,
        0.0,
        egui::Stroke::new(1.0_f32, color),
        egui::StrokeKind::Inside,
    );
    if active {
        for handle in [
            CropHandle::NorthWest,
            CropHandle::North,
            CropHandle::NorthEast,
            CropHandle::East,
            CropHandle::SouthEast,
            CropHandle::South,
            CropHandle::SouthWest,
            CropHandle::West,
        ] {
            let position = crop_handle_position(handle, rect);
            painter.rect_filled(
                egui::Rect::from_center_size(
                    position,
                    egui::vec2(CROP_HANDLE_SIZE, CROP_HANDLE_SIZE),
                ),
                1.0,
                color,
            );
        }
    }
}

fn draw_swatch(ui: &mut egui::Ui, color: [u8; 3]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        2.0,
        egui::Color32::from_rgb(color[0], color[1], color[2]),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(140)),
        egui::StrokeKind::Inside,
    );
    ui.label(format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2]));
}

fn fit_size(texture: egui::Vec2, bounds: egui::Vec2) -> egui::Vec2 {
    if texture.x <= 0.0 || texture.y <= 0.0 {
        return bounds;
    }
    let scale = (bounds.x / texture.x).min(bounds.y / texture.y);
    texture * scale
}

fn draw_histogram(ui: &mut egui::Ui, histogram: &Histogram) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 110.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(18));
    let peak = histogram.peak();
    let to_screen = |bin: usize, value: f32| {
        egui::pos2(
            rect.left() + rect.width() * bin as f32 / 255.0,
            rect.bottom() - rect.height() * (value / peak).sqrt(),
        )
    };
    let channels = [
        (&histogram.red, egui::Color32::from_rgb(230, 90, 90)),
        (&histogram.green, egui::Color32::from_rgb(90, 220, 120)),
        (&histogram.blue, egui::Color32::from_rgb(100, 150, 240)),
    ];
    for (values, color) in channels {
        let points: Vec<egui::Pos2> = (0..256).map(|bin| to_screen(bin, values[bin])).collect();
        painter.add(egui::Shape::line(points, egui::Stroke::new(1.0_f32, color)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rect_near(actual: CropDraft, expected: CropDraft) {
        assert!(
            (actual.min - expected.min).length() < 1e-3
                && (actual.max - expected.max).length() < 1e-3,
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn a_quarter_turn_moves_the_selection_with_the_photo() {
        let left_half = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(0.5, 1.0));
        let turned = turned_crop_draft(Some(left_half), (200, 100), 0.0, 90.0);
        let top_half = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 0.5));
        assert_rect_near(turned, top_half);
        assert_rect_near(
            turned_crop_draft(None, (200, 100), 90.0, 180.0),
            full_crop(),
        );
    }

    #[test]
    fn straightening_keeps_the_selection_inside_the_photo() {
        let (width, height) = (300_u32, 200_u32);
        for angle in [2.5_f32, 357.0, 30.0, 92.0] {
            let draft = turned_crop_draft(None, (width, height), 0.0, angle);
            let canvas = RgbaImage::rotated_dimensions(width, height, angle);
            let canvas = egui::vec2(canvas.0 as f32, canvas.1 as f32);
            assert!(
                draft.width() > 0.3 && draft.height() > 0.3,
                "{angle}: {draft:?}"
            );
            assert!(draft.width() < 1.0, "{angle}: {draft:?}");
            let (sin, cos) = angle.to_radians().sin_cos();
            for corner in [
                draft.left_top(),
                draft.right_top(),
                draft.right_bottom(),
                draft.left_bottom(),
            ] {
                let point = (corner - egui::pos2(0.5, 0.5)) * canvas;
                let across = point.x * cos + point.y * sin;
                let down = -point.x * sin + point.y * cos;
                assert!(
                    across.abs() <= width as f32 / 2.0 + 1.0,
                    "{angle}: {corner:?}"
                );
                assert!(
                    down.abs() <= height as f32 / 2.0 + 1.0,
                    "{angle}: {corner:?}"
                );
            }
        }
    }

    #[test]
    fn a_small_turn_keeps_a_small_selection_in_place() {
        let draft = egui::Rect::from_center_size(egui::pos2(0.5, 0.5), egui::vec2(0.2, 0.2));
        let turned = turned_crop_draft(Some(draft), (400, 400), 0.0, 1.0);
        assert!((turned.center() - draft.center()).length() < 1e-3);
        let pixels = turned.width() * RgbaImage::rotated_dimensions(400, 400, 1.0).0 as f32;
        assert!((pixels - 80.0).abs() < 0.5, "{pixels}");
    }

    fn developed(settings: EditSettings) -> RgbaImage {
        let image = RgbaImage::from_fn(256, 1, |x, _| [x as u8, x as u8, x as u8, 255]);
        settings.develop(&image)
    }

    fn worst_channel_change(first: &RgbaImage, second: &RgbaImage) -> u8 {
        first
            .pixels()
            .iter()
            .zip(second.pixels())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn exposure_slider_steps_are_visually_small() {
        let before = developed(EditSettings::default());
        let after = developed(EditSettings {
            exposure: EXPOSURE_STEP as f32,
            ..EditSettings::default()
        });
        assert!(
            worst_channel_change(&before, &after) <= 2,
            "one exposure step moves a channel too far"
        );
    }

    #[test]
    fn contrast_slider_steps_are_visually_small_at_the_extremes() {
        let before = developed(EditSettings {
            contrast: 1.0,
            ..EditSettings::default()
        });
        let after = developed(EditSettings {
            contrast: 1.0 - CONTRAST_STEP as f32,
            ..EditSettings::default()
        });
        assert!(
            worst_channel_change(&before, &after) <= 8,
            "one contrast step moves a channel too far"
        );
    }

    #[test]
    fn levels_and_gamma_slider_steps_are_sub_level() {
        let before = developed(EditSettings {
            levels: stitch_domain::Levels {
                red: stitch_domain::ChannelLevels {
                    black: 0.2,
                    white: 0.8,
                    gamma: 1.0,
                },
                ..stitch_domain::Levels::default()
            },
            ..EditSettings::default()
        });
        let after = developed(EditSettings {
            levels: stitch_domain::Levels {
                red: stitch_domain::ChannelLevels {
                    black: 0.2 + LEVEL_STEP as f32,
                    white: 0.8,
                    gamma: 1.0 + GAMMA_STEP as f32,
                },
                ..stitch_domain::Levels::default()
            },
            ..EditSettings::default()
        });
        assert!(
            worst_channel_change(&before, &after) <= 2,
            "one levels or gamma step moves a channel too far"
        );
    }

    #[test]
    fn crop_normalization_round_trips() {
        let crop = stitch_domain::CropRect {
            x: 100,
            y: 50,
            width: 400,
            height: 300,
        };
        let draft = crop_to_normalized(crop, 1000, 600);
        assert_eq!(crop_from_normalized(draft, 1000, 600), Some(crop));
    }

    #[test]
    fn crop_drag_stays_inside_the_image() {
        let image_rect =
            egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let origin = egui::Rect::from_min_max(egui::pos2(0.2, 0.2), egui::pos2(0.6, 0.6));
        let drag = CropDrag {
            handle: CropHandle::Move,
            origin,
            anchor: egui::pos2(0.4, 0.4),
        };
        let moved = update_crop_draft(drag, egui::pos2(1000.0, -500.0), image_rect);
        assert!(moved.min.x >= 0.0 && moved.min.y >= 0.0);
        assert!(moved.max.x <= 1.0 && moved.max.y <= 1.0);
        assert!((moved.width() - origin.width()).abs() <= f32::EPSILON);
        assert!((moved.height() - origin.height()).abs() <= f32::EPSILON);
    }

    #[test]
    fn crop_drag_can_start_from_a_click() {
        let image_rect =
            egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let anchor = screen_to_normalized(egui::pos2(60.0, 50.0), image_rect);
        let drag = CropDrag {
            handle: CropHandle::New,
            origin: egui::Rect::from_min_size(anchor, egui::Vec2::ZERO),
            anchor,
        };
        let draft = update_crop_draft(drag, egui::pos2(500.0, 500.0), image_rect);
        assert!(draft.width() > 0.0 && draft.height() > 0.0);
        assert!(draft.max.x <= 1.0 && draft.max.y <= 1.0);
    }
}
