//! The question before the app quits with photos that are not exported.

use eframe::egui;

#[cfg(target_os = "macos")]
use crate::native;
use crate::sheet;
use crate::widgets::plural;

/// `unexported` is always the number of photos that a quit would lose.
#[derive(Default)]
pub(crate) struct QuitQuestion {
    open: bool,
    /// The user agreed to lose them.
    agreed: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum QuitStep {
    Nothing,
    Ask,
    Close,
}

/// What to do when the window is about to close, or when macOS wanted to quit
/// the app and was `held_back`. macOS does not try again, so the app closes
/// the window when the last photo was exported meanwhile.
fn quit_step(must_ask: bool, held_back: bool) -> QuitStep {
    match (must_ask, held_back) {
        (true, _) => QuitStep::Ask,
        (false, true) => QuitStep::Close,
        (false, false) => QuitStep::Nothing,
    }
}

impl QuitQuestion {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    fn must_ask(&self, unexported: usize) -> bool {
        !self.agreed && unexported > 0
    }

    /// Keeps the window open when it would close with work that is not
    /// exported, and asks first.
    pub(crate) fn guard(&mut self, ctx: &egui::Context, unexported: usize) {
        self.tell_system(unexported);
        #[cfg(target_os = "macos")]
        let held_back = native::take_quit_request();
        #[cfg(not(target_os = "macos"))]
        let held_back = false;
        let closes = ctx.input(|input| input.viewport().close_requested());
        if !closes && !held_back {
            return;
        }
        match quit_step(self.must_ask(unexported), held_back) {
            QuitStep::Nothing => {}
            QuitStep::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            QuitStep::Ask => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.open = true;
            }
        }
    }

    /// macOS decides about a quit from the Dock between two frames.
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables, clippy::unused_self))]
    pub(crate) fn tell_system(&self, unexported: usize) {
        #[cfg(target_os = "macos")]
        native::ask_before_quit(self.must_ask(unexported));
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context, unexported: usize) {
        if !self.open {
            return;
        }
        if unexported == 0 {
            // An export ended meanwhile.
            self.open = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let text = format!(
            "You lose the changes to {unexported} photo{}.",
            plural(unexported)
        );
        let answer = sheet::destructive_alert(ctx, "Quit without Exporting?", &text, "Quit");
        if let Some(agreed) = answer {
            self.open = false;
            self.agreed = agreed;
            if agreed {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quitting_asks_only_when_there_is_something_to_lose() {
        for held_back in [false, true] {
            assert_eq!(quit_step(true, held_back), QuitStep::Ask);
        }
        assert_eq!(quit_step(false, false), QuitStep::Nothing);
        assert_eq!(quit_step(false, true), QuitStep::Close);
    }
}
