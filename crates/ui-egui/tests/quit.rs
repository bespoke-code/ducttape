//! Quits a real AppKit app in every way that macOS has. Each case runs in a
//! process of its own, because AppKit ends it. No window shows up, and the
//! apps do not come to the front or into the Dock.

// Each case starts this program again.
#![allow(clippy::disallowed_types)]

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
#[path = "../src/native.rs"]
#[allow(dead_code)]
mod native;

#[cfg(target_os = "macos")]
fn main() {
    match std::env::var(macos::CASE) {
        Ok(case) => macos::run(&case),
        Err(_) => macos::run_all(),
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use objc2_app_kit::NSRunningApplication;
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    use winit::window::{Window, WindowId};

    use crate::native::{ask_before_quit, guard_termination, take_quit_request};

    pub const CASE: &str = "DUCTTAPE_QUIT_CASE";
    /// The exit code of an app that saw all it expected and then ended as
    /// winit ends one, so ducttape finishes its exports.
    const ENDED_WELL: i32 = 42;
    const PATIENCE: Duration = Duration::from_secs(10);

    /// What an app does, one step after the other.
    #[derive(Clone, Copy, Debug)]
    enum Step {
        Ask(bool),
        /// The quit event that the Dock, a log out and a shut down send. It
        /// arrives later.
        Quit,
        /// Waits until the app was woken.
        Woken,
        /// The quit was held back, and the app was woken once.
        HeldBack,
        /// Nothing was held back.
        NotAsked,
        /// The app has to end before this step.
        Unreachable,
    }
    use Step::*;

    struct Case {
        name: &'static str,
        /// How often the app installs the guard.
        guards: usize,
        window: bool,
        steps: &'static [Step],
    }

    const fn case(name: &'static str, steps: &'static [Step]) -> Case {
        Case {
            name,
            guards: 1,
            window: true,
            steps,
        }
    }

    const ASKS_THEN_QUITS: &[Step] = &[
        Ask(true),
        Quit,
        Woken,
        HeldBack,
        Ask(false),
        Quit,
        Unreachable,
    ];

    const CASES: &[Case] = &[
        case("asks, then quits", ASKS_THEN_QUITS),
        case("nothing to ask", &[Ask(false), Quit, Unreachable]),
        case("quit before the first frame", &[Quit, Unreachable]),
        case(
            "each new quit asks again",
            &[
                Ask(true),
                Quit,
                Woken,
                HeldBack,
                NotAsked,
                Quit,
                Woken,
                HeldBack,
                Ask(false),
                Quit,
                Unreachable,
            ],
        ),
        case(
            "nothing to ask any more",
            &[Ask(true), Ask(false), NotAsked, Quit, Unreachable],
        ),
        case(
            "the question is over before the app looks",
            &[
                Ask(true),
                Quit,
                Woken,
                Ask(false),
                HeldBack,
                Quit,
                Unreachable,
            ],
        ),
        Case {
            window: false,
            ..case("no window", ASKS_THEN_QUITS)
        },
        Case {
            guards: 2,
            ..case("guarded twice", ASKS_THEN_QUITS)
        },
        // Fails when winit answers itself one day: then the guard can go.
        Case {
            guards: 0,
            ..case("without the guard", &[Ask(true), Quit, Unreachable])
        },
    ];

    /// Cases that need no running app.
    const WITHOUT_AN_APP: &str = "no delegate and no main thread";

    pub fn run_all() {
        let program = std::env::current_exe().unwrap();
        let names = CASES.iter().map(|case| case.name).chain([WITHOUT_AN_APP]);
        let apps: Vec<_> = names
            .map(|name| {
                let app = Command::new(&program).env(CASE, name).spawn().unwrap();
                (name, app)
            })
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

    pub fn run(name: &str) {
        // A case that hangs fails, also when AppKit blocks the main thread.
        std::thread::spawn(|| {
            std::thread::sleep(PATIENCE);
            eprintln!("the app did not end");
            std::process::exit(1);
        });
        if name == WITHOUT_AN_APP {
            guard_termination(Arc::new(|| {}));
            std::thread::spawn(|| guard_termination(Arc::new(|| {})))
                .join()
                .unwrap();
            ask_before_quit(true);
            assert!(!take_quit_request());
            std::process::exit(ENDED_WELL);
        }
        let case = CASES.iter().find(|case| case.name == name).unwrap();
        let event_loop = EventLoop::builder()
            .with_activation_policy(ActivationPolicy::Prohibited)
            .with_activate_ignoring_other_apps(false)
            .with_default_menu(false)
            .build()
            .unwrap();
        let mut app = App {
            case,
            next: 0,
            wakes: Arc::default(),
            seen: 0,
            window: None,
            since: Instant::now(),
        };
        event_loop.run_app(&mut app).unwrap();
    }

    struct App {
        case: &'static Case,
        next: usize,
        wakes: Arc<AtomicUsize>,
        seen: usize,
        window: Option<Window>,
        since: Instant,
    }

    impl App {
        /// Returns false when the step has to wait.
        fn take(&mut self, step: Step) -> bool {
            let wakes = self.wakes.load(Ordering::Relaxed);
            match step {
                Ask(ask) => ask_before_quit(ask),
                Quit => {
                    NSRunningApplication::currentApplication().terminate();
                }
                Woken if wakes == self.seen => return false,
                Woken => {}
                HeldBack => {
                    self.seen += 1;
                    assert_eq!(wakes, self.seen, "one wake for each quit");
                    assert!(take_quit_request());
                    assert!(!take_quit_request(), "a quit is taken once");
                }
                NotAsked => {
                    assert_eq!(wakes, self.seen);
                    assert!(!take_quit_request());
                }
                // The event of the Dock can still be on its way.
                Unreachable => {
                    assert!(self.since.elapsed() < PATIENCE / 2, "the app still runs");
                    return false;
                }
            }
            true
        }
    }

    impl ApplicationHandler for App {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            event_loop.set_control_flow(ControlFlow::Poll);
            if self.case.window {
                let hidden = Window::default_attributes().with_visible(false);
                self.window = Some(event_loop.create_window(hidden).unwrap());
            }
            for _ in 0..self.case.guards {
                let wakes = self.wakes.clone();
                guard_termination(Arc::new(move || {
                    wakes.fetch_add(1, Ordering::Relaxed);
                }));
            }
        }

        fn about_to_wait(&mut self, _: &ActiveEventLoop) {
            let step = self.case.steps[self.next];
            // Before the step, because the app can end inside of it.
            self.next += 1;
            if !self.take(step) {
                self.next -= 1;
            }
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        /// ducttape finishes its exports and saves its settings here.
        fn exiting(&mut self, _: &ActiveEventLoop) {
            let last = self.case.steps.len() - 1;
            assert_eq!(self.next, last, "the app ended too early");
            std::process::exit(ENDED_WELL);
        }
    }
}
