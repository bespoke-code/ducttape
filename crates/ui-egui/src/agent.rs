//! What the user sees of agents: a toolbar button with their last actions,
//! their set-up and Pause, and the alerts for what the user decides.

use eframe::egui;
use egui::{Align, Key, Layout, Modifiers, RichText};
use stitch_domain::ImageId;
use stitch_ui_core::{AgentNews, AgentSetup, Polled, PreviewTarget, Question};

use crate::app::DucttapeApp;
use crate::export_sheet::ReplaceAlert;
use crate::icons::{self, Icon};
use crate::settings::{allow_checkbox, follow_checkbox};
use crate::sheet;
use crate::sidebar::Sidebar;
use crate::style;

/// Width of the list of actions.
const ACTIVITY_WIDTH: f32 = 220.0;
const WIDE_BUTTON: egui::Vec2 = egui::vec2(ACTIVITY_WIDTH, 28.0);

impl DucttapeApp {
    /// Answers agents. Even if the canvas follows them, it stays while the
    /// user is in the middle of something.
    pub(crate) fn serve_agents(&mut self, ctx: &egui::Context, polled: &mut Polled) {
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
        let arranged = self.arranged();
        let news = self
            .agent
            .serve(&mut self.workbench, &mut self.jobs, user_works);
        let now = self.workbench.preview_target();
        if now != shown && now == PreviewTarget::Stitched {
            // The sidebar marks the panorama only without selected frames.
            self.sidebar.selection.clear();
        }
        self.follow_news(news, &arranged);
    }

    pub(crate) fn apply_agent_settings(&mut self) {
        self.agent.configure(self.settings.config.agents);
        self.settings.save();
    }

    /// The frames in Rough Arrange while it is open.
    fn arranged(&self) -> Vec<ImageId> {
        if self.arrange_open {
            self.workbench.arrange_frames()
        } else {
            Vec::new()
        }
    }

    /// Drops what the window holds of frames that moved or left.
    fn follow_news(&mut self, news: AgentNews, arranged: &[ImageId]) {
        if !news.new_roll && !news.frames_moved {
            return;
        }
        if news.new_roll {
            self.sidebar = Sidebar::new();
        }
        let roll = self.workbench.roll();
        self.thumbnails.retain(|id, _| roll.get(*id).is_some());
        self.sidebar.selection.retain(|id| roll.get(*id).is_some());
        if self.arranged() != arranged {
            self.close_arrange();
        }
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
            let arranged = self.arranged();
            let news = self
                .agent
                .answer(agreed, &mut self.workbench, &mut self.jobs);
            self.follow_news(news, &arranged);
        }
    }

    /// Filled while an agent works.
    pub(crate) fn agent_button(&mut self, ui: &mut egui::Ui) {
        self.agent_setup.poll();
        let paused = self.agent.is_paused();
        let active = self.agent.active_for();
        if let Some(rest) = active {
            ui.ctx().request_repaint_after(rest);
        }
        let tooltip = match active {
            _ if paused => "Agents Paused",
            Some(_) => "Agent Activity",
            None => "Agents",
        };
        let works = active.is_some() && !paused;
        let response = icons::toolbar_button(ui, Icon::Agent, works, true, tooltip);
        if response.clicked() {
            self.choosing_agent = false;
            self.agent_setup.check();
        }
        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            // Menus draw buttons without a frame, like plain text.
            .style(egui::style::StyleModifier::default())
            .show(|ui| {
                ui.set_width(ACTIVITY_WIDTH);
                ui.strong(tooltip);
                self.agent_menu(ui, paused);
            });
    }

    fn agent_menu(&mut self, ui: &mut egui::Ui, paused: bool) {
        let agents = &mut self.settings.config.agents;
        if !agents.allowed {
            if allow_checkbox(ui, &mut agents.allowed).changed() {
                self.apply_agent_settings();
            }
            return;
        }
        for action in self.agent.actions() {
            ui.add(egui::Label::new(RichText::new(action).small().weak()).truncate());
        }
        ui.separator();
        setup_section(ui, &mut self.agent_setup, &mut self.choosing_agent);
        ui.separator();
        if follow_checkbox(ui, &mut self.settings.config.agents.follow).changed() {
            self.apply_agent_settings();
        }
        let label = if paused { "Resume" } else { "Pause" };
        if wide_button(ui, label).clicked() {
            self.agent.set_paused(!paused);
        }
    }
}

/// A button as wide as the menu, in the accent color under the pointer.
fn wide_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [&mut widgets.hovered, &mut widgets.active] {
            state.weak_bg_fill = style::ACCENT;
            state.fg_stroke.color = egui::Color32::WHITE;
        }
        ui.add(sheet::button(text).min_size(WIDE_BUTTON))
    })
    .inner
}

/// The agents that are ready, and one button for those that are not. It asks
/// which one if there are several.
fn setup_section(ui: &mut egui::Ui, setup: &mut AgentSetup, choosing: &mut bool) {
    let busy = setup.is_busy();
    for agent in setup.agents() {
        if agent.is_ready() {
            ui.weak(format!("{} is ready", agent.name))
                .on_hover_text("New sessions of this agent can work on the open roll");
        } else if let Err(error) = &agent.registration {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("{}: {error}", agent.name),
            );
        }
    }
    let waiting = setup.waiting();
    if waiting.is_empty() {
        if busy {
            ui.spinner();
        } else if setup.agents().is_empty() {
            ui.weak("No agents found")
                .on_hover_text("Install Claude Code or OpenCode");
        }
        return;
    }
    let mut chosen = None;
    ui.add_enabled_ui(!busy, |ui| {
        if *choosing && waiting.len() > 1 {
            for &name in &waiting {
                if wide_button(ui, name).clicked() {
                    chosen = Some(vec![name]);
                }
            }
            if wide_button(ui, "All").clicked() {
                chosen = Some(waiting);
            }
        } else if wide_button(ui, "Set Up")
            .on_hover_text(waiting.join(", "))
            .clicked()
        {
            if waiting.len() > 1 {
                *choosing = true;
            } else {
                chosen = Some(waiting);
            }
        }
    });
    if busy {
        ui.spinner();
    }
    if let Some(names) = chosen {
        *choosing = false;
        setup.set_up(names);
    }
}

/// `Some(true)` starts the new roll, `Some(false)` keeps the open one.
fn new_roll_alert(ctx: &egui::Context) -> Option<bool> {
    let response = sheet::sheet(ctx, "agent-new-roll", sheet::ALERT_WIDTH, |ui| {
        sheet::title(ui, "Start a New Roll?");
        ui.label(
            "An agent wants to start a new roll. You lose the panoramas and edits of the open \
             roll. The scans stay on disk.",
        );
        ui.add_space(12.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let start = ui.add(sheet::destructive_button("New Roll")).clicked();
            let cancel = ui.add(sheet::button("Cancel")).clicked();
            (start, cancel)
        })
        .inner
    });
    let (start, mut cancel) = response.inner;
    if response.is_top_modal {
        cancel |= ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    }
    if start {
        Some(true)
    } else {
        cancel.then_some(false)
    }
}
