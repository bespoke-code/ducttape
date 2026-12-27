//! The unified title bar and the question before quitting on macOS.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{ffi, sel, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationTerminateReply, NSToolbar, NSWindowTitleVisibility,
    NSWindowToolbarStyle,
};
use stitch_ui_core::Wake;

/// Gives the window an empty unified toolbar, so the title bar is as tall as
/// the egui toolbar drawn under it and the window controls sit centered.
pub(crate) fn unify_title_bar() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let windows = NSApplication::sharedApplication(mtm).windows();
    let Some(window) = windows.firstObject() else {
        return;
    };
    let toolbar = NSToolbar::new(mtm);
    window.setToolbar(Some(&toolbar));
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
}

/// Shows or hides the empty title bar toolbar.
pub(crate) fn show_title_bar_toolbar(visible: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let windows = NSApplication::sharedApplication(mtm).windows();
    if let Some(toolbar) = windows.firstObject().and_then(|window| window.toolbar()) {
        toolbar.setVisible(visible);
    }
}

/// Lets the title bar move the window. AppKit moves it before egui sees a
/// drag, so a text field in the title bar cannot select text meanwhile.
pub(crate) fn let_title_bar_move_window(movable: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let windows = NSApplication::sharedApplication(mtm).windows();
    if let Some(window) = windows.firstObject() {
        if window.isMovable() != movable {
            window.setMovable(movable);
        }
    }
}

type ShouldTerminate =
    extern "C-unwind" fn(&AnyObject, Sel, &NSApplication) -> NSApplicationTerminateReply;

/// What the application delegate needs to know. AppKit calls it without any
/// state of ours, so there is one for the process.
struct QuitGuard {
    ask: AtomicBool,
    asked: AtomicBool,
    wake: Wake,
}

static QUIT_GUARD: OnceLock<QuitGuard> = OnceLock::new();

/// Sets if the user has something to lose, so that the app asks before it
/// quits.
pub(crate) fn ask_before_quit(ask: bool) {
    if let Some(guard) = QUIT_GUARD.get() {
        guard.ask.store(ask, Ordering::Relaxed);
    }
}

/// True once after the system wanted to quit the app and was held back.
pub(crate) fn take_quit_request() -> bool {
    QUIT_GUARD
        .get()
        .is_some_and(|guard| guard.asked.swap(false, Ordering::Relaxed))
}

/// Holds back a quit from the Dock, a log out and a shut down while the app
/// has to ask, and calls `wake` then. AppKit asks only the application
/// delegate about these, and the one of winit does not answer.
pub(crate) fn guard_termination(wake: Wake) {
    let delegate =
        MainThreadMarker::new().and_then(|mtm| NSApplication::sharedApplication(mtm).delegate());
    let Some(delegate) = delegate else {
        log::error!("no application delegate: quitting from the Dock does not ask");
        return;
    };
    let guard = QuitGuard {
        ask: AtomicBool::new(false),
        asked: AtomicBool::new(false),
        wake,
    };
    if QUIT_GUARD.set(guard).is_err() {
        return;
    }
    let delegate: &AnyObject = (*delegate).as_ref();
    let class = std::ptr::from_ref(delegate.class()).cast_mut();
    // SAFETY: the function has the signature of `applicationShouldTerminate:`,
    // which the type string repeats: it returns an unsigned integer and takes
    // the object, the selector and an object. The class lives as long as the
    // process, and a method that it has already stays.
    #[allow(unsafe_code)]
    let added = unsafe {
        ffi::class_addMethod(
            class,
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<ShouldTerminate, Imp>(should_terminate),
            c"Q@:@".as_ptr(),
        )
    };
    if !added.as_bool() {
        log::error!("the delegate decides itself: quitting from the Dock does not ask");
    }
}

extern "C-unwind" fn should_terminate(
    _delegate: &AnyObject,
    _selector: Sel,
    app: &NSApplication,
) -> NSApplicationTerminateReply {
    // An open panel runs inside of a frame, and winit aborts the process when
    // the app ends inside of a frame. After the panel, the app closes itself.
    let in_a_frame = app.modalWindow().is_some();
    match QUIT_GUARD.get() {
        Some(guard) if in_a_frame || guard.ask.load(Ordering::Relaxed) => {
            guard.asked.store(true, Ordering::Relaxed);
            // The question comes to the front only in an active app that is
            // not hidden.
            app.unhide(None);
            #[allow(deprecated)] // The new one needs macOS 14.
            app.activateIgnoringOtherApps(true);
            (guard.wake)();
            NSApplicationTerminateReply::TerminateCancel
        }
        _ => NSApplicationTerminateReply::TerminateNow,
    }
}
