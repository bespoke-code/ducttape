//! Quits ducttape in every way that macOS has, with the real app in a real
//! AppKit process. Each case runs in a process of its own, because AppKit ends
//! it. No window shows up, and the apps do not come to the front. One case
//! checks the title bar on the way.

// Each case starts this program again.
#![allow(clippy::disallowed_types)]

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use eframe::egui::{self, Key, ViewportCommand, ViewportEvent, ViewportId};
    use eframe::App as _;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSApplication, NSApplicationDelegate, NSEventModifierFlags, NSRunningApplication,
    };
    use stitch_application::{
        AppConfig, FeatureService, FilmService, PhotoRef, RegistrationService, RollApi,
        RollRequest, RollService, StitchService, SystemClock,
    };
    use stitch_domain::{
        CoreResult, CropChange, EditChange, ImageLocator, ImageRepository, LoadedImage,
        PhotoEncoder, PhotoMetadata, RgbaImage, SaveFormat, SaveOptions,
    };
    use stitch_testkit::{
        InMemoryCompositor, InMemoryFeatureExtractor, InMemoryHomographyEstimator,
        InMemoryImageRepository, InMemoryMatcher, InMemoryOverlapAligner,
    };
    use stitch_ui_core::{agent_channel, AgentDoor, AgentSetup, Wake};
    use stitch_ui_egui::{DucttapeApp, Fonts, Services, Settings};
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    use winit::window::{Window, WindowId};

    /// The case that this process runs.
    const CASE: &str = "DUCTTAPE_QUIT_CASE";
    /// The process that this process quits, as the Dock does.
    const QUIT: &str = "DUCTTAPE_QUIT_PROCESS";
    /// The exit code of an app that saw all it expected and then ended as
    /// winit ends one, so ducttape finishes its exports.
    const ENDED_WELL: i32 = 42;
    const PATIENCE: Duration = Duration::from_secs(20);

    /// What the user and the system do, and what has to come of it.
    #[derive(Clone, Copy, Debug)]
    enum Step {
        /// Opens a scan and changes it.
        Edit,
        /// Changes the photo back while the app draws a frame, the last one.
        Undo,
        /// Opens and leaves the field for the roll name, which is in the title
        /// bar. The window must not move while the user selects text there.
        RenameRoll,
        /// Starts a new roll while that field is open.
        NewRollDuringRename,
        /// Starts an export that ends with `EndExport`.
        Export,
        EndExport,
        /// The quit event that the Dock, a log out and a shut down send.
        Quit,
        /// The same event before the app draws its next frame, in which the
        /// export has ended.
        QuitWhileTheExportEnds,
        /// The same event while an open panel of the system waits.
        QuitDuringAPanel,
        /// The close button of the window.
        CloseWindow,
        /// The app asks and stays open.
        Asks,
        Cancel,
        Agree,
        /// The app closes its window.
        Closes,
        /// AppKit ends the app before this step.
        Ends,
    }
    use Step::*;

    struct Case {
        name: &'static str,
        ducttape: bool,
        window: bool,
        steps: &'static [Step],
    }

    const fn case(name: &'static str, steps: &'static [Step]) -> Case {
        Case {
            name,
            ducttape: true,
            window: true,
            steps,
        }
    }

    const CASES: &[Case] = &[
        case("quit before the first frame", &[Quit, Ends]),
        case(
            "the roll name",
            &[Edit, RenameRoll, NewRollDuringRename, Quit, Ends],
        ),
        case(
            "nothing to lose after an export",
            &[Edit, Export, EndExport, Quit, Ends],
        ),
        case(
            "a change in the last frame",
            &[Edit, Export, EndExport, Undo, Quit, Asks, Agree, Closes],
        ),
        case("asks, then closes", &[Edit, Quit, Asks, Agree, Closes]),
        case(
            "agreed, then quit again",
            &[Edit, Quit, Asks, Agree, Quit, Ends],
        ),
        case(
            "each new quit asks again",
            &[
                Edit,
                Quit,
                Asks,
                Cancel,
                Quit,
                Asks,
                Cancel,
                CloseWindow,
                Asks,
                Agree,
                Closes,
            ],
        ),
        case(
            "a second quit during the question",
            &[Edit, Quit, Asks, Quit, Asks, Agree, Closes],
        ),
        case(
            "quit during an export",
            &[Edit, Export, Quit, Asks, EndExport, Closes],
        ),
        case(
            "the export ends before the app can ask",
            &[Edit, Export, QuitWhileTheExportEnds, Closes],
        ),
        case("a panel, nothing to lose", &[QuitDuringAPanel, Closes]),
        case(
            "a panel, something to lose",
            &[Edit, QuitDuringAPanel, Asks, Agree, Closes],
        ),
        Case {
            window: false,
            ..case("no window", &[Edit, Quit, Asks, Agree, Closes])
        },
        // Fails when winit answers itself one day: then the guard can go.
        Case {
            ducttape: false,
            ..case("without ducttape", &[Quit, Ends])
        },
    ];

    /// Where the toolbar shows the roll name.
    const ROLL_NAME: egui::Pos2 = egui::pos2(140.0, 18.0);
    /// The app starts without the delegate that it needs.
    const NO_DELEGATE: &str = "no delegate";

    pub fn main() {
        if let Ok(process) = std::env::var(QUIT) {
            quit_process(process.parse().unwrap());
        } else if let Ok(name) = std::env::var(CASE) {
            run(&name);
        } else {
            run_all();
        }
    }

    /// Quits an app as the Dock does. The Dock shows only apps that the system
    /// knows, which takes a moment after the start of one.
    fn quit_process(process: i32) {
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            let app = NSRunningApplication::runningApplicationWithProcessIdentifier(process);
            if let Some(app) = app {
                assert!(app.terminate());
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the system does not know the app");
    }

    fn this_program() -> Command {
        Command::new(std::env::current_exe().unwrap())
    }

    fn run_all() {
        let names = CASES.iter().map(|case| case.name).chain([NO_DELEGATE]);
        let apps: Vec<_> = names
            .map(|name| (name, this_program().env(CASE, name).spawn().unwrap()))
            .collect();
        let mut failed = Vec::new();
        for (name, mut app) in apps {
            let status = app.wait().unwrap();
            let ok = status.code() == Some(ENDED_WELL);
            println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
            if !ok {
                failed.push((name, status));
            }
        }
        assert!(failed.is_empty(), "{failed:?}");
    }

    fn run(name: &str) {
        // A case that hangs fails, also when AppKit blocks the main thread.
        std::thread::spawn(|| {
            std::thread::sleep(PATIENCE);
            eprintln!("the app did not end");
            std::process::exit(1);
        });
        if name == NO_DELEGATE {
            Ducttape::new().draw(Vec::new());
            std::process::exit(ENDED_WELL);
        }
        let case = CASES.iter().find(|case| case.name == name).unwrap();
        let event_loop = EventLoop::builder()
            .with_activation_policy(ActivationPolicy::Prohibited)
            .with_activate_ignoring_other_apps(false)
            .with_default_menu(false)
            .build()
            .unwrap();
        let mut app = Process {
            case,
            next: 0,
            ducttape: None,
            window: None,
            quit_at: Instant::now(),
        };
        event_loop.run_app(&mut app).unwrap();
    }

    /// A repository whose saves wait for the test.
    #[derive(Default)]
    struct SlowDisk {
        images: InMemoryImageRepository,
        saves: AtomicBool,
        may_save: AtomicBool,
    }

    impl ImageRepository for SlowDisk {
        fn load(&self, locator: &ImageLocator) -> CoreResult<LoadedImage> {
            self.images.load(locator)
        }

        fn save(
            &self,
            locator: &ImageLocator,
            image: &RgbaImage,
            metadata: Option<&PhotoMetadata>,
            options: &SaveOptions,
        ) -> CoreResult<()> {
            self.saves.store(true, Ordering::Release);
            while !self.may_save.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.images.save(locator, image, metadata, options)
        }
    }

    struct NoPictures;

    impl PhotoEncoder for NoPictures {
        fn encode(&self, _: &RgbaImage, _: u8) -> CoreResult<Vec<u8>> {
            Ok(Vec::new())
        }
    }

    /// The app with everything but its window and the GPU.
    struct Ducttape {
        app: DucttapeApp,
        ctx: egui::Context,
        door: Arc<AgentDoor>,
        disk: Arc<SlowDisk>,
        /// How often the app asked for a new frame.
        wakes: Arc<AtomicUsize>,
        commands: Vec<ViewportCommand>,
    }

    impl Ducttape {
        fn new() -> Self {
            let ctx = egui::Context::default();
            let wakes = Arc::new(AtomicUsize::new(0));
            let counted = wakes.clone();
            ctx.set_request_repaint_callback(move |_| {
                counted.fetch_add(1, Ordering::Release);
                // The guard wakes the app inside of the panel, which then
                // closes. Other threads wake it too.
                if let Some(mtm) = MainThreadMarker::new() {
                    let app = NSApplication::sharedApplication(mtm);
                    if app.modalWindow().is_some() {
                        app.stopModal();
                    }
                }
            });
            let disk = Arc::new(SlowDisk::default());
            let scan = RgbaImage::from_fn(40, 30, |_, _| [90, 60, 30, 255]);
            disk.images.insert("/roll/scan.png", scan);
            let mut config = AppConfig::default();
            config.agents.allowed = true;
            let wake: Wake = Arc::new(|| {});
            let (agent, door) = agent_channel(config.agents, wake.clone(), Arc::new(NoPictures));
            let features = FeatureService::new(
                Arc::new(InMemoryFeatureExtractor),
                Arc::new(InMemoryMatcher),
                Arc::new(InMemoryHomographyEstimator),
            );
            let film = FilmService::new(Arc::new(InMemoryOverlapAligner));
            let services = Services {
                roll: RollService::new(disk.clone()),
                stitch: StitchService::new(
                    RegistrationService::new(features, film),
                    Arc::new(InMemoryCompositor),
                    Arc::new(SystemClock),
                ),
                home: None,
                report_problem: wake.clone(),
                release_memory: wake.clone(),
                agent,
                agent_setup: AgentSetup::new(Arc::new(Vec::new), Err(String::new()), wake),
            };
            let app = DucttapeApp::new(
                &eframe::CreationContext::_new_kittest(ctx.clone()),
                services,
                Settings::new(config, None, None),
                Fonts::default(),
                Vec::new(),
            );
            Self {
                app,
                ctx,
                door: Arc::new(door),
                disk,
                wakes,
                commands: Vec::new(),
            }
        }

        /// Draws one frame as eframe does.
        fn draw(&mut self, events: Vec<egui::Event>) {
            self.draw_with(events, Vec::new());
        }

        fn draw_with(&mut self, events: Vec<egui::Event>, window: Vec<ViewportEvent>) {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440.0, 900.0),
                )),
                events,
                ..egui::RawInput::default()
            };
            input.viewports.entry(ViewportId::ROOT).or_default().events = window;
            let mut frame = eframe::Frame::_new_kittest();
            let app = &mut self.app;
            let mut output = self.ctx.run_ui(input, |ui| {
                app.logic(&ui.ctx().clone(), &mut frame);
                app.ui(ui, &mut frame);
            });
            // There is no GPU that takes them.
            output.textures_delta.clear();
            for viewport in output.viewport_output.into_values() {
                self.commands.extend(viewport.commands);
            }
        }

        fn press(&mut self, key: Key) {
            for pressed in [true, false] {
                self.draw(vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
        }

        fn click(&mut self, pos: egui::Pos2) {
            self.draw(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.draw(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
        }

        /// Lets an agent do something, drawing frames until it is done.
        fn call(&mut self, request: RollRequest) {
            let door = self.door.clone();
            let call = std::thread::spawn(move || door.call(request).map(drop));
            while !call.is_finished() {
                self.draw(Vec::new());
            }
            call.join().unwrap().unwrap();
        }

        fn asks(&self) -> bool {
            self.ctx.memory(|memory| memory.top_modal_layer()).is_some()
        }

        fn sent(&self, command: &ViewportCommand) -> bool {
            self.commands.contains(command)
        }

        fn wakes(&self) -> usize {
            self.wakes.load(Ordering::Acquire)
        }
    }

    struct Process {
        case: &'static Case,
        next: usize,
        ducttape: Option<Ducttape>,
        window: Option<Window>,
        quit_at: Instant,
    }

    /// Returns at once. The event arrives when the app handles events again.
    fn quit() {
        NSRunningApplication::currentApplication().terminate();
    }

    /// Chooses the item in the menu bar with the Command key and `key`.
    fn choose(key: &str) {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        for item in app.mainMenu().unwrap().itemArray() {
            let menu = item.submenu().unwrap();
            for (index, item) in menu.itemArray().iter().enumerate() {
                let shift = NSEventModifierFlags::Shift;
                if item.keyEquivalent().to_string() == key
                    && !item.keyEquivalentModifierMask().contains(shift)
                {
                    assert!(item.isEnabled());
                    return menu.performActionForItemAtIndex(index.try_into().unwrap());
                }
            }
        }
        panic!("the menu bar has no {key}");
    }

    impl Process {
        /// Returns false when the step has to wait.
        fn take(&mut self, step: Step) -> bool {
            if matches!(step, Quit) {
                self.quit_at = Instant::now();
                quit();
                return true;
            }
            if matches!(step, Ends) {
                assert!(self.quit_at.elapsed() < PATIENCE / 2, "the app still runs");
                if let Some(ducttape) = &mut self.ducttape {
                    ducttape.draw(Vec::new());
                    assert!(!ducttape.asks());
                }
                return false;
            }
            let ducttape = self.ducttape.as_mut().unwrap();
            match step {
                Edit => {
                    ducttape.call(RollRequest::Import {
                        paths: vec!["/roll/scan.png".into()],
                        roll_name: None,
                    });
                    ducttape.call(RollRequest::Adjust {
                        photos: vec![PhotoRef::Frame(1)],
                        change: EditChange {
                            invert: Some(true),
                            ..EditChange::default()
                        },
                        straightening: None,
                        crop: CropChange::Keep,
                    });
                }
                Undo => {
                    choose("z");
                    ducttape.draw(Vec::new());
                }
                RenameRoll => {
                    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                    let window = app.windows().firstObject().unwrap();
                    // The buttons have their final place in the second frame.
                    ducttape.draw(Vec::new());
                    ducttape.draw(Vec::new());
                    assert!(window.isMovable());
                    ducttape.click(ROLL_NAME);
                    assert!(!window.isMovable());
                    ducttape.press(Key::Escape);
                    assert!(window.isMovable());
                    ducttape.click(ROLL_NAME);
                    assert!(!window.isMovable());
                    let canvas = egui::pos2(720.0, 700.0);
                    ducttape.click(canvas);
                    ducttape.draw(Vec::new());
                    assert!(window.isMovable());
                }
                NewRollDuringRename => {
                    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                    let window = app.windows().firstObject().unwrap();
                    ducttape.click(ROLL_NAME);
                    assert!(!window.isMovable());
                    choose("n");
                    ducttape.draw(Vec::new());
                    assert!(window.isMovable(), "the field is closed");
                }
                Export => {
                    let door = ducttape.door.clone();
                    std::thread::spawn(move || {
                        let _ = door.call(RollRequest::Export {
                            parent: Some("/prints".into()),
                            format: SaveFormat::Png,
                            jpeg_quality: None,
                        });
                    });
                    while !ducttape.disk.saves.load(Ordering::Acquire) {
                        ducttape.draw(Vec::new());
                    }
                }
                EndExport => {
                    ducttape.disk.may_save.store(true, Ordering::Release);
                    ducttape.call(RollRequest::State { wait: true });
                }
                QuitWhileTheExportEnds => {
                    // AppKit calls the guard while no frame is drawn.
                    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                    let delegate = app.delegate().unwrap();
                    let answer = delegate.applicationShouldTerminate(&app);
                    assert_eq!(answer.0, 0, "the quit is held back");
                    ducttape.disk.may_save.store(true, Ordering::Release);
                    // Nothing tells that it ended without drawing a frame.
                    std::thread::sleep(Duration::from_secs(1));
                    ducttape.draw(Vec::new());
                    assert!(!ducttape.asks());
                }
                QuitDuringAPanel => {
                    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                    let panel = app.windows().firstObject().unwrap();
                    panel.setAlphaValue(0.0);
                    // As the open panel of the system.
                    panel.setPreventsApplicationTerminationWhenModal(false);
                    let mut dock = this_program()
                        .env(QUIT, std::process::id().to_string())
                        .spawn()
                        .unwrap();
                    let wakes = ducttape.wakes();
                    app.runModalForWindow(&panel);
                    assert!(ducttape.wakes() > wakes);
                    assert!(dock.wait().unwrap().success());
                }
                CloseWindow => {
                    ducttape.draw_with(Vec::new(), vec![ViewportEvent::Close]);
                    assert!(ducttape.sent(&ViewportCommand::CancelClose));
                }
                Asks => {
                    ducttape.draw(Vec::new());
                    if !ducttape.asks() || !ducttape.sent(&ViewportCommand::Focus) {
                        return false;
                    }
                    assert!(ducttape.sent(&ViewportCommand::Minimized(false)));
                    assert!(!ducttape.sent(&ViewportCommand::Close));
                    ducttape.commands.clear();
                }
                Cancel => {
                    ducttape.press(Key::Escape);
                    ducttape.draw(Vec::new());
                    assert!(!ducttape.asks());
                    assert!(!ducttape.sent(&ViewportCommand::Close));
                }
                Agree => {
                    // The first button that the keyboard reaches.
                    ducttape.press(Key::Tab);
                    ducttape.press(Key::Space);
                    assert!(ducttape.sent(&ViewportCommand::Close));
                }
                Closes => {
                    ducttape.draw(Vec::new());
                    if ducttape.sent(&ViewportCommand::Close) {
                        assert!(!ducttape.asks());
                        std::process::exit(ENDED_WELL);
                    }
                    return false;
                }
                Quit | Ends => {}
            }
            true
        }
    }

    impl ApplicationHandler for Process {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            event_loop.set_control_flow(ControlFlow::Poll);
            if self.case.window {
                let hidden = Window::default_attributes().with_visible(false);
                self.window = Some(event_loop.create_window(hidden).unwrap());
            }
            if self.case.ducttape {
                self.ducttape = Some(Ducttape::new());
            }
        }

        fn about_to_wait(&mut self, _: &ActiveEventLoop) {
            let step = self.case.steps[self.next];
            if self.take(step) {
                self.next += 1;
            }
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        /// ducttape finishes its exports and saves its settings here.
        fn exiting(&mut self, _: &ActiveEventLoop) {
            let step = self.case.steps[self.next];
            assert!(matches!(step, Ends), "the app ended before {step:?}");
            std::process::exit(ENDED_WELL);
        }
    }
}
