//! The unified title bar on macOS.

/// Gives the window an empty unified toolbar, so the title bar is as tall as
/// the egui toolbar drawn under it and the window controls sit centered.
pub(crate) fn unify_title_bar() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSToolbar, NSWindowTitleVisibility, NSWindowToolbarStyle};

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
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let windows = NSApplication::sharedApplication(mtm).windows();
    if let Some(toolbar) = windows.firstObject().and_then(|window| window.toolbar()) {
        toolbar.setVisible(visible);
    }
}
