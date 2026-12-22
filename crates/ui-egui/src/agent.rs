//! What the user sees of agents: a toolbar button with their last actions
//! and Pause, and the alerts for what the user decides.

use eframe::egui;
use egui::{Align, Button, Id, Key, Layout, Modal, Modifiers, RichText};
use stitch_ui_core::{AgentNews, Polled, PreviewTarget, Question};

use crate::app::DucttapeApp;
use crate::export_sheet::{ReplaceAlert, ALERT_WIDTH, BUTTON_SIZE};
use crate::icons::{self, Icon};
use crate::sidebar::Sidebar;

/// Width of the list of actions.
const ACTIVITY_WIDTH: f32 = 220.0;

impl DucttapeApp {
    /// Answers agents. The canvas follows them unless the user is in the
    /// middle of something.
    pub(crate) fn serve_agents(&mut self, ctx: &egui::Context, polled: &mut Polled) {
        self.agent.set_allowed(self.settings.config.agents.allowed);
        self.agent.take_news(&self.workbench, &self.jobs, polled);
        let user_works = self.crop_mode
            || self.arrange_open
            || self.picker.is_some()
            || self.export_sheet.is_open()
            || self.replace_alert.is_some()
            || self.dialog.is_open()
            || ctx.input(|input| input.pointer.any_down())
            || ctx.egui_wants_keyboard_input();
        let shown = self.workbench.preview_target();
        let news = self
            .agent
            .serve(&mut self.workbench, &mut self.jobs, !user_works);
        let now = self.workbench.preview_target();
        if now != shown && now == PreviewTarget::Stitched {
            // The sidebar marks the panorama only without selected frames.
            self.sidebar.selection.clear();
        }
        self.follow_news(news);
    }

    /// Drops what the window holds of frames that moved or left.
    fn follow_news(&mut self, news: AgentNews) {
        if !news.new_roll && !news.frames_moved {
            return;
        }
        if news.new_roll {
            self.sidebar = Sidebar::new();
        }
        let roll = self.workbench.roll();
        self.thumbnails.retain(|id, _| roll.get(*id).is_some());
        self.sidebar.selection.retain(|id| roll.get(*id).is_some());
        self.close_arrange();
        if self.crop_mode && !self.workbench.can_edit() {
            self.toggle_crop();
        }
    }

    /// The alert for the question of an agent, if there is one.
    pub(crate) fn agent_alert(&mut self, ctx: &egui::Context) {
        let answer = match self.agent.question() {
            Some(Question::NewRoll) => new_roll_alert(ctx),
            Some(Question::Replace(files)) => {
                ReplaceAlert::new(self.workbench.roll_folder_name(), files.clone()).show(ctx)
            }
            None => None,
        };
        if let Some(agreed) = answer {
            let news = self
                .agent
                .answer(agreed, &mut self.workbench, &mut self.jobs);
            self.follow_news(news);
        }
    }

    /// Shown while an agent works, and while agents are paused.
    pub(crate) fn agent_button(&mut self, ui: &mut egui::Ui) {
        let paused = self.agent.is_paused();
        match self.agent.active_for() {
            Some(rest) => ui.ctx().request_repaint_after(rest),
            None if !paused => return,
            None => {}
        }
        let tooltip = if paused {
            "Agent Paused"
        } else {
            "Agent Activity"
        };
        let response = icons::toolbar_button(ui, Icon::Agent, !paused, true, tooltip);
        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(ACTIVITY_WIDTH);
                ui.strong(tooltip);
                for action in self.agent.actions() {
                    ui.add(egui::Label::new(RichText::new(action).small().weak()).truncate());
                }
                ui.separator();
                let label = if paused { "Resume" } else { "Pause" };
                if ui.button(label).clicked() {
                    self.agent.set_paused(!paused);
                }
            });
    }
}

/// `Some(true)` starts the new roll, `Some(false)` keeps the open one.
fn new_roll_alert(ctx: &egui::Context) -> Option<bool> {
    let response = Modal::new(Id::unique("agent-new-roll")).show(ctx, |ui| {
        ui.set_width(ALERT_WIDTH);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Start a New Roll?").strong());
        });
        ui.add_space(6.0);
        ui.label(
            "An agent wants to start a new roll. You lose the panoramas and edits of the open \
             roll. The scans stay on disk.",
        );
        ui.add_space(12.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let start = ui
                .add(Button::new("New Roll").min_size(BUTTON_SIZE))
                .clicked();
            let cancel = ui
                .add(Button::new("Cancel").min_size(BUTTON_SIZE))
                .clicked();
            (start, cancel)
        })
        .inner
    });
    let (start, mut cancel) = response.inner;
    if response.is_top_modal {
        cancel |= ctx.input_mut(|input| {
            input.consume_key(Modifiers::NONE, Key::Escape)
                || input.consume_key(Modifiers::NONE, Key::Enter)
        });
    }
    if start {
        Some(true)
    } else {
        cancel.then_some(false)
    }
}
