//! The sidebar: a source list of the roll with its panoramas and single
//! photos in one list. Drag and drop orders the list and groups frames; a
//! context menu groups them too.
//! The sidebar only reports intents; the caller applies them to the roll.

use std::collections::HashSet;

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use stitch_domain::{ImageId, RollItem};
use stitch_ui_core::{
    Dragged, DropEffect, DropTarget, FrameRow, PanoramaId, PanoramaRow, RollView, StitchState,
};

const FRAME_ROW_HEIGHT: f32 = 44.0;
const PANORAMA_ROW_HEIGHT: f32 = 46.0;
const HEADER_HEIGHT: f32 = 32.0;
const ROW_SPACING: f32 = 1.0;
/// How close to the edge of a list entry frames drop next to it, not on it.
const GAP_REACH: f32 = 11.0;
/// Free space below the list, where a drop goes to its end.
const LIST_END_HEIGHT: f32 = 24.0;
/// How close to the edge of the sidebar a drag scrolls the list.
const SCROLL_REACH: f32 = 36.0;
/// Points per second.
const SCROLL_SPEED: f32 = 480.0;
const CHILD_INDENT: f32 = 22.0;
const DISCLOSURE_WIDTH: f32 = 20.0;
const STATUS_WIDTH: f32 = 22.0;
const TILT: f32 = 6.0 * std::f32::consts::PI / 180.0;
const FULL_UV: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));

/// What the user asked the sidebar to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SidebarAction {
    SelectFrame(ImageId),
    SelectPanorama(PanoramaId),
    Group(Vec<ImageId>),
    AddToPanorama(Vec<ImageId>, PanoramaId),
    MakeSingle(Vec<ImageId>),
    Ungroup(PanoramaId),
    Rename(PanoramaId, String),
    Stitch(PanoramaId),
    StitchAll,
    RoughArrange(PanoramaId),
    SetMonochrome(Vec<ImageId>, bool),
    Remove(Vec<ImageId>),
    /// A drop on a target; the workbench decides what that does.
    Drop(DropTarget, Dragged),
}

pub(crate) struct Sidebar {
    /// Frames selected with a click, Command-click or Shift-click.
    pub(crate) selection: Vec<ImageId>,
    anchor: Option<ImageId>,
    last_shown: Option<RollItem>,
    expanded: HashSet<PanoramaId>,
    seen: HashSet<PanoramaId>,
    renaming: Option<Rename>,
}

struct Rename {
    id: PanoramaId,
    text: String,
    original: String,
    focus: bool,
}

/// Read-only state shared by all rows of one pass.
#[derive(Clone, Copy)]
struct Pass<'a> {
    view: &'a RollView,
    dragged: Option<&'a Dragged>,
    released: bool,
    busy: bool,
    shown: Option<RollItem>,
}

type Thumbnail<'a> = dyn FnMut(ImageId) -> Option<egui::TextureHandle> + 'a;

impl Sidebar {
    pub(crate) fn new() -> Self {
        Self {
            selection: Vec::new(),
            anchor: None,
            last_shown: None,
            expanded: HashSet::new(),
            seen: HashSet::new(),
            renaming: None,
        }
    }

    /// Selects one frame, or none so that the shown panorama is marked.
    pub(crate) fn select(&mut self, frame: Option<ImageId>) {
        self.selection.clear();
        self.selection.extend(frame);
        self.anchor = frame;
    }

    /// Starts the inline rename of a panorama. `current` is the user-given
    /// name, or empty for a panorama that still has its default name.
    pub(crate) fn rename(&mut self, id: PanoramaId, current: &str) {
        self.renaming = Some(Rename {
            id,
            text: current.to_owned(),
            original: current.to_owned(),
            focus: true,
        });
    }

    /// `shown` is the photo on the canvas. A change of it from outside the
    /// sidebar (menu, keyboard, agent) replaces the frame selection.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        view: &RollView,
        shown: Option<RollItem>,
        busy: bool,
        thumbnail: &mut Thumbnail<'_>,
    ) -> Vec<SidebarAction> {
        let mut actions = Vec::new();
        self.sync(view, shown);
        let payload = if busy {
            None
        } else {
            egui::DragAndDrop::payload::<Dragged>(ui.ctx())
        };
        let released = payload.is_some() && ui.input(|i| i.pointer.any_released());
        let pass = Pass {
            view,
            dragged: payload.as_deref(),
            released,
            busy,
            shown,
        };

        egui::ScrollArea::vertical()
            .id_salt("sidebar")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 0))
                    .show(ui, |ui| self.list(ui, view, &pass, thumbnail, &mut actions));
            });
        actions
    }

    fn list(
        &mut self,
        ui: &mut egui::Ui,
        view: &RollView,
        pass: &Pass,
        thumbnail: &mut Thumbnail<'_>,
        actions: &mut Vec<SidebarAction>,
    ) {
        ui.spacing_mut().item_spacing.y = ROW_SPACING;
        let items = view.list.items();
        if items.is_empty() {
            return;
        }
        if pass.dragged.is_some() {
            scroll_at_edges(ui);
        }
        self.header(ui, pass, actions);
        let mut insertion = None;
        for (index, item) in items.iter().enumerate() {
            let height = self.item_height(view, *item) + ROW_SPACING;
            let rect =
                Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), height));
            let next = items.get(index + 1).copied();
            let gap = pointed_gap(ui, pass, rect, *item, next);
            if let Some((before, y)) = gap {
                insertion = drop_in_gap(ui, pass, before, actions).then_some((rect, y));
            }
            // In a gap, the rows are no targets.
            let pass = &Pass {
                dragged: pass.dragged.filter(|_| gap.is_none()),
                ..*pass
            };
            match item {
                RollItem::Panorama(id) => {
                    let Some(row) = view.panorama(*id) else {
                        continue;
                    };
                    self.panorama_row(ui, pass, row, thumbnail, actions);
                    if self.expanded.contains(id) {
                        for frame in &row.frames {
                            self.frame_row(ui, pass, frame, Some(*id), thumbnail, actions);
                        }
                    }
                }
                RollItem::Single(id) => {
                    if let Some(frame) = view.frame(*id) {
                        self.frame_row(ui, pass, frame, None, thumbnail, actions);
                    }
                }
            }
        }
        let height = ui.available_height().max(LIST_END_HEIGHT);
        let (_, end) = ui.allocate_space(egui::vec2(ui.available_width(), height));
        if ui.rect_contains_pointer(end) && drop_in_gap(ui, pass, None, actions) {
            insertion = Some((end, end.top()));
        }
        if let Some((rect, y)) = insertion {
            paint_insertion(ui, rect, y);
        }
    }

    fn sync(&mut self, view: &RollView, shown: Option<RollItem>) {
        if shown != self.last_shown {
            self.last_shown = shown;
            match shown {
                Some(RollItem::Single(id)) if self.selection.contains(&id) => {}
                Some(RollItem::Single(id)) => self.select(Some(id)),
                // A stitch that ends does not take away what the user picks.
                Some(RollItem::Panorama(_)) if self.selection.len() > 1 => {}
                _ => self.select(None),
            }
        }
        if !self.selection.is_empty() {
            self.selection.retain(|id| view.frame(*id).is_some());
        }
        if self
            .renaming
            .as_ref()
            .is_some_and(|rename| view.panorama(rename.id).is_none())
        {
            self.renaming = None;
        }
        for row in &view.panoramas {
            if self.seen.insert(row.id) {
                self.expanded.insert(row.id);
            }
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, pass: &Pass, actions: &mut Vec<SidebarAction>) {
        ui.horizontal(|ui| {
            ui.set_min_height(HEADER_HEIGHT);
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Photos").size(11.0).strong().weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                let stitchable = pass.view.panoramas.iter().any(|row| {
                    matches!(row.state, StitchState::NotStitched | StitchState::Failed(_))
                });
                if ui
                    .add_enabled(
                        !pass.busy && stitchable,
                        egui::Button::new(
                            egui::RichText::new("Stitch All")
                                .size(11.0)
                                .strong()
                                .color(crate::style::ACCENT),
                        )
                        .frame_when_inactive(false),
                    )
                    .clicked()
                {
                    actions.push(SidebarAction::StitchAll);
                }
                let button = egui::Button::new("+")
                    .frame_when_inactive(false)
                    .min_size(egui::vec2(22.0, 20.0));
                if ui
                    .add_enabled(!pass.busy && self.selection.len() >= 2, button)
                    .on_hover_text("New Panorama from Selection")
                    .on_disabled_hover_text("New Panorama from Selection")
                    .clicked()
                {
                    actions.push(SidebarAction::Group(self.selection.clone()));
                }
            });
        });
    }

    /// Height of a list entry with the frames it shows.
    fn item_height(&self, view: &RollView, item: RollItem) -> f32 {
        match item {
            RollItem::Single(_) => FRAME_ROW_HEIGHT,
            RollItem::Panorama(id) => {
                let frames = view
                    .panorama(id)
                    .filter(|_| self.expanded.contains(&id))
                    .map_or(0, |row| row.frames.len());
                PANORAMA_ROW_HEIGHT + frames as f32 * (FRAME_ROW_HEIGHT + ROW_SPACING)
            }
        }
    }

    fn panorama_row(
        &mut self,
        ui: &mut egui::Ui,
        pass: &Pass,
        row: &PanoramaRow,
        thumbnail: &mut Thumbnail<'_>,
        actions: &mut Vec<SidebarAction>,
    ) {
        let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), PANORAMA_ROW_HEIGHT));
        let response = ui.interact(
            rect,
            ui.make_persistent_id(("sidebar-panorama", row.id.0)),
            row_sense(pass),
        );
        if response.drag_started() {
            egui::DragAndDrop::set_payload(ui.ctx(), Dragged::Panorama(row.id));
        }
        let disclosure = Rect::from_min_max(
            rect.min,
            egui::pos2(rect.left() + DISCLOSURE_WIDTH, rect.bottom()),
        );
        let on_disclosure = response
            .interact_pointer_pos()
            .is_some_and(|pos| disclosure.contains(pos));

        if response.clicked() {
            if on_disclosure {
                if !self.expanded.remove(&row.id) {
                    self.expanded.insert(row.id);
                }
            } else {
                self.select_panorama(row.id, actions);
            }
        }
        if response.double_clicked() && !on_disclosure {
            self.rename(row.id, if row.named { &row.name } else { "" });
        }
        if response.secondary_clicked()
            && (pass.shown != Some(row.id.into()) || !self.selection.is_empty())
        {
            self.select_panorama(row.id, actions);
        }
        let hint = self.drop_feedback(ui, pass, rect, DropTarget::Panorama(row.id), actions);

        let selected = pass.shown == Some(row.id.into()) && self.selection.is_empty();
        let text_left = rect.left() + DISCLOSURE_WIDTH + 58.0;
        let name_rect = Rect::from_min_max(
            egui::pos2(text_left, rect.top() + 4.0),
            egui::pos2(rect.right() - STATUS_WIDTH, rect.center().y + 1.0),
        );
        if ui.is_rect_visible(rect) {
            let visuals = ui.visuals();
            let (primary, secondary) = row_colors(visuals, selected);
            paint_row_background(ui, rect, selected, response.hovered());
            let painter = ui.painter();
            let expanded = self.expanded.contains(&row.id);
            let triangle = Rect::from_center_size(
                egui::pos2(rect.left() + DISCLOSURE_WIDTH / 2.0, rect.center().y),
                egui::vec2(8.0, 7.0),
            );
            let rotation = if expanded {
                0.0
            } else {
                -std::f32::consts::FRAC_PI_2
            };
            painter.add(egui::Shape::rotated_triangle(triangle, rotation, secondary));

            let stack = Rect::from_min_size(
                egui::pos2(rect.left() + DISCLOSURE_WIDTH, rect.center().y - 17.0),
                egui::vec2(52.0, 34.0),
            );
            let placeholder = visuals.widgets.inactive.bg_fill;
            for (index, angle) in [(0, -TILT), (2, TILT), (1, 0.0)] {
                let Some(frame) = row.frames.get(index) else {
                    continue;
                };
                let bounds = Rect::from_min_size(
                    stack.min + egui::vec2(13.0 * index as f32, 4.0),
                    egui::vec2(26.0, 26.0),
                );
                paint_thumbnail(
                    painter,
                    thumbnail(frame.id).as_ref(),
                    bounds,
                    angle,
                    placeholder,
                );
            }

            let text_painter = ui.painter_at(Rect::from_min_max(
                egui::pos2(text_left, rect.top()),
                egui::pos2(rect.right() - STATUS_WIDTH, rect.bottom()),
            ));
            if !self
                .renaming
                .as_ref()
                .is_some_and(|rename| rename.id == row.id)
            {
                text_painter.text(
                    egui::pos2(text_left, rect.center().y - 8.0),
                    egui::Align2::LEFT_CENTER,
                    &row.name,
                    FontId::proportional(13.0),
                    primary,
                );
            }
            text_painter.text(
                egui::pos2(text_left, rect.center().y + 9.0),
                egui::Align2::LEFT_CENTER,
                status_line(row),
                FontId::proportional(11.0),
                secondary,
            );
            let icon = Rect::from_center_size(
                egui::pos2(rect.right() - STATUS_WIDTH / 2.0, rect.center().y),
                egui::vec2(14.0, 14.0),
            );
            paint_status_icon(ui, icon, &row.state, selected);
        }
        self.rename_field(ui, row, name_rect, actions);
        if let Some(label) = hint {
            paint_drop_hint(ui, rect, label);
        }

        egui::Popup::context_menu(&response)
            .style(crate::style::menu)
            .show(|ui| {
                let running = matches!(row.state, StitchState::Queued | StitchState::Stitching);
                if !running
                    && ui
                        .add_enabled(!pass.busy, egui::Button::new("Stitch Panorama"))
                        .clicked()
                {
                    actions.push(SidebarAction::Stitch(row.id));
                    ui.close();
                }
                if ui
                    .add_enabled(!pass.busy && !running, egui::Button::new("Rough Arrange…"))
                    .clicked()
                {
                    actions.push(SidebarAction::RoughArrange(row.id));
                    ui.close();
                }
                ui.separator();
                if ui.button("Rename").clicked() {
                    self.rename(row.id, if row.named { &row.name } else { "" });
                    ui.close();
                }
                if ui
                    .add_enabled(!pass.busy, egui::Button::new("Ungroup"))
                    .clicked()
                {
                    actions.push(SidebarAction::Ungroup(row.id));
                    ui.close();
                }
            });
    }

    fn rename_field(
        &mut self,
        ui: &mut egui::Ui,
        row: &PanoramaRow,
        rect: Rect,
        actions: &mut Vec<SidebarAction>,
    ) {
        let Some(rename) = self.renaming.as_mut().filter(|rename| rename.id == row.id) else {
            return;
        };
        let edit = egui::TextEdit::singleline(&mut rename.text)
            .hint_text(row.name.clone())
            .desired_width(rect.width())
            .font(egui::TextStyle::Body);
        let response = ui.put(rect, edit);
        if rename.focus {
            response.request_focus();
            rename.focus = false;
        }
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if escape && (response.has_focus() || response.lost_focus()) {
            self.renaming = None;
        } else if response.lost_focus() {
            let name = rename.text.trim();
            if name != rename.original.trim() {
                actions.push(SidebarAction::Rename(row.id, name.to_owned()));
            }
            self.renaming = None;
        }
    }

    fn frame_row(
        &mut self,
        ui: &mut egui::Ui,
        pass: &Pass,
        frame: &FrameRow,
        home: Option<PanoramaId>,
        thumbnail: &mut Thumbnail<'_>,
        actions: &mut Vec<SidebarAction>,
    ) {
        let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), FRAME_ROW_HEIGHT));
        let response = ui.interact(
            rect,
            ui.make_persistent_id(("sidebar-frame", frame.id.0)),
            row_sense(pass),
        );

        if response.drag_started() {
            let frames = if self.selection.contains(&frame.id) {
                self.selection.clone()
            } else {
                vec![frame.id]
            };
            egui::DragAndDrop::set_payload(ui.ctx(), Dragged::Frames(frames));
        }
        if response.clicked() {
            let modifiers = ui.input(|i| i.modifiers);
            let click = if modifiers.shift {
                Click::Extend
            } else if modifiers.command {
                Click::Toggle
            } else {
                Click::Replace
            };
            let order = if click == Click::Extend {
                visible_order(pass.view, &self.expanded)
            } else {
                Vec::new()
            };
            self.anchor = apply_click(&mut self.selection, self.anchor, frame.id, click, &order);
            if self.selection.contains(&frame.id) {
                actions.push(SidebarAction::SelectFrame(frame.id));
            }
        }
        if response.secondary_clicked() && !self.selection.contains(&frame.id) {
            self.anchor = apply_click(
                &mut self.selection,
                self.anchor,
                frame.id,
                Click::Replace,
                &[],
            );
            actions.push(SidebarAction::SelectFrame(frame.id));
        }
        let target = match home {
            Some(panorama) => DropTarget::FrameIn(frame.id, panorama),
            None => DropTarget::Single(frame.id),
        };
        let hint = self.drop_feedback(ui, pass, rect, target, actions);

        if ui.is_rect_visible(rect) {
            let selected = self.selection.contains(&frame.id);
            let visuals = ui.visuals();
            let (primary, secondary) = row_colors(visuals, selected);
            let placeholder = visuals.widgets.inactive.bg_fill;
            let indent = if home.is_some() {
                DISCLOSURE_WIDTH + CHILD_INDENT
            } else {
                0.0
            };
            let row = Rect::from_min_max(egui::pos2(rect.left() + indent, rect.top()), rect.max);
            paint_row_background(ui, row, selected, response.hovered());
            let thumb = Rect::from_min_size(
                egui::pos2(row.left() + 6.0, row.center().y - 16.0),
                egui::vec2(44.0, 32.0),
            );
            paint_thumbnail(
                ui.painter(),
                thumbnail(frame.id).as_ref(),
                thumb,
                0.0,
                placeholder,
            );

            let mut text_right = row.right() - 6.0;
            if frame.monochrome {
                text_right = paint_badge(
                    ui.painter(),
                    egui::pos2(text_right, row.center().y),
                    "B&W",
                    secondary,
                ) - 6.0;
            }
            let text_left = thumb.right() + 8.0;
            let painter = ui.painter_at(Rect::from_min_max(
                egui::pos2(text_left, row.top()),
                egui::pos2(text_right, row.bottom()),
            ));
            painter.text(
                egui::pos2(text_left, row.center().y - 8.0),
                egui::Align2::LEFT_CENTER,
                format!("Frame {}", frame.number),
                FontId::proportional(13.0),
                primary,
            );
            painter.text(
                egui::pos2(text_left, row.center().y + 9.0),
                egui::Align2::LEFT_CENTER,
                &frame.file_name,
                FontId::proportional(11.0),
                secondary,
            );
        }
        if let Some(label) = hint {
            paint_drop_hint(ui, rect, label);
        }

        egui::Popup::context_menu(&response)
            .style(crate::style::menu)
            .show(|ui| self.frame_menu(ui, pass, actions));
    }

    fn frame_menu(&mut self, ui: &mut egui::Ui, pass: &Pass, actions: &mut Vec<SidebarAction>) {
        let view = pass.view;
        let frames = &self.selection;
        let in_panoramas: Vec<ImageId> = frames
            .iter()
            .copied()
            .filter(|id| view.panorama_of(*id).is_some())
            .collect();
        let destinations = view
            .panoramas
            .iter()
            .filter(|row| !row.contains_all(frames))
            .count();
        let mut expand = None;
        ui.add_enabled_ui(!pass.busy, |ui| {
            if frames.len() >= 2 && ui.button("New Panorama from Selection").clicked() {
                actions.push(SidebarAction::Group(frames.clone()));
                ui.close();
            }
            if destinations > 0 || !in_panoramas.is_empty() {
                ui.menu_button("Move to", |ui| {
                    for row in view
                        .panoramas
                        .iter()
                        .filter(|row| !row.contains_all(frames))
                    {
                        if ui.button(row.name.as_str()).clicked() {
                            actions.push(SidebarAction::AddToPanorama(frames.clone(), row.id));
                            expand = Some(row.id);
                            ui.close();
                        }
                    }
                    if !in_panoramas.is_empty() {
                        if destinations > 0 {
                            ui.separator();
                        }
                        if ui.button("Single Photos").clicked() {
                            actions.push(SidebarAction::MakeSingle(in_panoramas.clone()));
                            ui.close();
                        }
                    }
                });
            }
        });
        let monochrome = !frames.is_empty()
            && frames
                .iter()
                .all(|id| view.frame(*id).is_some_and(|frame| frame.monochrome));
        let label = if monochrome {
            "Mark as Color"
        } else {
            "Mark as Monochrome"
        };
        if ui.button(label).clicked() {
            actions.push(SidebarAction::SetMonochrome(frames.clone(), !monochrome));
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(!pass.busy, egui::Button::new("Remove from Roll"))
            .clicked()
        {
            actions.push(SidebarAction::Remove(frames.clone()));
            ui.close();
        }
        if let Some(id) = expand {
            self.expanded.insert(id);
        }
    }

    fn select_panorama(&mut self, id: PanoramaId, actions: &mut Vec<SidebarAction>) {
        self.selection.clear();
        self.anchor = None;
        actions.push(SidebarAction::SelectPanorama(id));
    }

    /// Returns the label to show while a valid drop hovers `rect`; on release
    /// it emits the action instead.
    fn drop_feedback(
        &mut self,
        ui: &egui::Ui,
        pass: &Pass,
        rect: Rect,
        target: DropTarget,
        actions: &mut Vec<SidebarAction>,
    ) -> Option<String> {
        let dragged = pass.dragged?;
        if !ui.rect_contains_pointer(rect) {
            return None;
        }
        let effect = pass.view.drop_effect(target, dragged)?;
        if pass.released {
            egui::DragAndDrop::clear_payload(ui.ctx());
            if let DropEffect::AddToPanorama(_, id) = &effect {
                self.expanded.insert(*id);
            }
            actions.push(SidebarAction::Drop(target, dragged.clone()));
            None
        } else {
            drop_label(pass.view, &effect)
        }
    }
}

fn row_sense(pass: &Pass) -> Sense {
    if pass.busy {
        Sense::click()
    } else {
        Sense::click_and_drag()
    }
}

/// The list entry that a drop at the pointer goes before, and the height of
/// that gap, while the pointer is in a gap next to the entry in `rect`.
fn pointed_gap(
    ui: &egui::Ui,
    pass: &Pass,
    rect: Rect,
    item: RollItem,
    next: Option<RollItem>,
) -> Option<(Option<RollItem>, f32)> {
    let reach = match pass.dragged? {
        Dragged::Frames(_) => GAP_REACH,
        // A panorama only moves, so all of the entry belongs to its gaps.
        Dragged::Panorama(_) => rect.height() / 2.0,
    };
    let pointer = ui
        .ctx()
        .pointer_interact_pos()
        .filter(|_| ui.rect_contains_pointer(rect))?;
    if pointer.y < rect.top() + reach {
        Some((Some(item), rect.top()))
    } else if pointer.y >= rect.bottom() - reach {
        Some((next, rect.bottom()))
    } else {
        None
    }
}

/// Emits the move on release. Returns true while the gap shows as a target.
fn drop_in_gap(
    ui: &egui::Ui,
    pass: &Pass,
    before: Option<RollItem>,
    actions: &mut Vec<SidebarAction>,
) -> bool {
    let target = DropTarget::Before(before);
    let Some(dragged) = pass
        .dragged
        .filter(|dragged| pass.view.drop_effect(target, dragged).is_some())
    else {
        return false;
    };
    if pass.released {
        egui::DragAndDrop::clear_payload(ui.ctx());
        actions.push(SidebarAction::Drop(target, dragged.clone()));
    }
    !pass.released
}

/// Scrolls the list while a drag is near its top or bottom edge.
fn scroll_at_edges(ui: &egui::Ui) {
    let shown = ui.clip_rect();
    let Some(pointer) = ui
        .ctx()
        .pointer_interact_pos()
        .filter(|pointer| shown.x_range().contains(pointer.x))
    else {
        return;
    };
    let direction = if pointer.y < shown.top() + SCROLL_REACH {
        1.0
    } else if pointer.y > shown.bottom() - SCROLL_REACH {
        -1.0
    } else {
        return;
    };
    let step = direction * SCROLL_SPEED * ui.input(|i| i.stable_dt.min(0.1));
    ui.scroll_with_delta_animation(egui::vec2(0.0, step), egui::style::ScrollAnimation::none());
    ui.ctx().request_repaint();
}

/// The line that shows where a dragged list entry goes.
fn paint_insertion(ui: &egui::Ui, rect: Rect, y: f32) {
    let stroke = Stroke::new(2.0, crate::style::ACCENT);
    let left = egui::pos2(rect.left() + 4.0, y);
    ui.painter().circle_stroke(left, 3.0, stroke);
    ui.painter().hline(left.x + 3.0..=rect.right(), y, stroke);
}

fn drop_label(view: &RollView, effect: &DropEffect) -> Option<String> {
    match effect {
        DropEffect::NewPanorama(_) => Some("New Panorama".to_owned()),
        DropEffect::AddToPanorama(_, id) => {
            view.panorama(*id).map(|row| format!("Add to {}", row.name))
        }
        DropEffect::Move(..) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Click {
    Replace,
    Toggle,
    Extend,
}

/// Updates the selection for a click and returns the new anchor. `order` is
/// the visible frame order, needed only for [`Click::Extend`].
fn apply_click(
    selection: &mut Vec<ImageId>,
    anchor: Option<ImageId>,
    clicked: ImageId,
    click: Click,
    order: &[ImageId],
) -> Option<ImageId> {
    match click {
        Click::Replace => {
            selection.clear();
            selection.push(clicked);
        }
        Click::Toggle => {
            if let Some(index) = selection.iter().position(|id| *id == clicked) {
                selection.remove(index);
            } else {
                selection.push(clicked);
            }
        }
        Click::Extend => {
            let from = anchor.and_then(|anchor| order.iter().position(|id| *id == anchor));
            let to = order.iter().position(|id| *id == clicked);
            match (from, to) {
                (Some(from), Some(to)) => {
                    for id in &order[from.min(to)..=from.max(to)] {
                        if !selection.contains(id) {
                            selection.push(*id);
                        }
                    }
                }
                _ => {
                    if !selection.contains(&clicked) {
                        selection.push(clicked);
                    }
                }
            }
            return anchor.or(Some(clicked));
        }
    }
    Some(clicked)
}

fn visible_order(view: &RollView, expanded: &HashSet<PanoramaId>) -> Vec<ImageId> {
    let mut order = Vec::new();
    for item in view.list.items() {
        match item {
            RollItem::Single(id) => order.push(id),
            RollItem::Panorama(id) if expanded.contains(&id) => order.extend(
                view.panorama(id)
                    .into_iter()
                    .flat_map(|row| row.frames.iter().map(|frame| frame.id)),
            ),
            RollItem::Panorama(_) => {}
        }
    }
    order
}

fn status_line(row: &PanoramaRow) -> String {
    let state = match row.state {
        StitchState::NotStitched => "Not stitched",
        StitchState::Queued => "Waiting…",
        StitchState::Stitching => "Stitching",
        StitchState::Stitched => "Stitched",
        StitchState::Failed(_) => "Needs arranging",
    };
    format!("{} frames · {state}", row.frames.len())
}

fn row_colors(visuals: &egui::Visuals, selected: bool) -> (Color32, Color32) {
    if selected {
        (Color32::WHITE, Color32::from_white_alpha(200))
    } else {
        (visuals.strong_text_color(), visuals.weak_text_color())
    }
}

fn paint_row_background(ui: &egui::Ui, rect: Rect, selected: bool, hovered: bool) {
    let visuals = ui.visuals();
    if selected {
        ui.painter()
            .rect_filled(rect, 7.0, visuals.selection.bg_fill);
    } else if hovered {
        ui.painter()
            .rect_filled(rect, 7.0, visuals.widgets.hovered.weak_bg_fill);
    }
}

fn paint_thumbnail(
    painter: &egui::Painter,
    texture: Option<&egui::TextureHandle>,
    bounds: Rect,
    angle: f32,
    placeholder: Color32,
) {
    let Some(texture) = texture else {
        painter.rect_filled(bounds.shrink(2.0), 2.0, placeholder);
        return;
    };
    let rect = Rect::from_center_size(
        bounds.center(),
        fit_size(texture.size_vec2(), bounds.size()),
    );
    let mut mesh = egui::Mesh::with_texture(texture.id());
    mesh.add_rect_with_uv(rect, FULL_UV, Color32::WHITE);
    if angle != 0.0 {
        mesh.rotate(egui::emath::Rot2::from_angle(angle), rect.center());
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn fit_size(texture: Vec2, bounds: Vec2) -> Vec2 {
    if texture.x <= 0.0 || texture.y <= 0.0 {
        return bounds;
    }
    texture * (bounds.x / texture.x).min(bounds.y / texture.y)
}

/// Paints a small outlined badge ending at `right` and returns its left edge.
fn paint_badge(painter: &egui::Painter, right_center: Pos2, text: &str, color: Color32) -> f32 {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(10.0), color);
    let size = galley.size() + egui::vec2(8.0, 2.0);
    let rect = Rect::from_min_size(
        egui::pos2(right_center.x - size.x, right_center.y - size.y / 2.0),
        size,
    );
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0, color), egui::StrokeKind::Inside);
    painter.galley(rect.min + egui::vec2(4.0, 1.0), galley, color);
    rect.left()
}

fn paint_status_icon(ui: &egui::Ui, rect: Rect, state: &StitchState, selected: bool) {
    let dark = ui.visuals().dark_mode;
    match state {
        StitchState::Stitching => {
            let color = if selected {
                Color32::WHITE
            } else {
                ui.visuals().selection.bg_fill
            };
            egui::Spinner::new()
                .size(rect.height())
                .color(color)
                .paint_at(ui, rect);
        }
        StitchState::Stitched => {
            let color = if selected {
                Color32::WHITE
            } else if dark {
                Color32::from_rgb(48, 209, 88)
            } else {
                Color32::from_rgb(40, 167, 69)
            };
            crate::icons::paint(ui.painter(), rect, crate::icons::Icon::Check, color);
        }
        StitchState::Failed(_) => {
            let color = if selected {
                Color32::WHITE
            } else if dark {
                Color32::from_rgb(255, 214, 10)
            } else {
                Color32::from_rgb(179, 134, 0)
            };
            crate::icons::paint(ui.painter(), rect, crate::icons::Icon::Warning, color);
        }
        StitchState::NotStitched | StitchState::Queued => {}
    }
}

/// Outlines a drop target in the accent color with a label naming the result.
fn paint_drop_hint(ui: &egui::Ui, rect: Rect, label: String) {
    let accent = ui.visuals().selection.bg_fill;
    let painter = ui.painter();
    painter.rect_stroke(
        rect.shrink(1.0),
        6.0,
        Stroke::new(2.0, accent),
        egui::StrokeKind::Inside,
    );
    let galley = painter.layout_no_wrap(label, FontId::proportional(10.0), Color32::WHITE);
    let size = galley.size() + egui::vec2(12.0, 2.0);
    let pill = Rect::from_min_size(
        egui::pos2(rect.right() - 4.0 - size.x, rect.top() + 4.0),
        size,
    );
    painter.rect_filled(pill, size.y / 2.0, accent);
    painter.galley(pill.min + egui::vec2(6.0, 1.0), galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use stitch_domain::RollList;

    use super::*;

    fn frame(id: u64) -> FrameRow {
        FrameRow {
            id: ImageId(id),
            number: id as usize,
            file_name: format!("scan_{id}.tif"),
            monochrome: false,
        }
    }

    fn view() -> RollView {
        let mut list = RollList::new(ids(&[3, 1, 2, 4]));
        list.group(&ids(&[1, 2])).unwrap();
        RollView {
            name: "Roll 12".to_owned(),
            list,
            panoramas: vec![PanoramaRow {
                id: PanoramaId(1),
                name: "FSC_001".to_owned(),
                named: false,
                frames: vec![frame(1), frame(2)],
                state: StitchState::NotStitched,
            }],
            singles: vec![frame(3), frame(4)],
        }
    }

    fn ids(values: &[u64]) -> Vec<ImageId> {
        values.iter().map(|v| ImageId(*v)).collect()
    }

    #[test]
    fn click_replaces_and_command_click_toggles() {
        let mut selection = ids(&[1, 2]);
        let anchor = apply_click(&mut selection, None, ImageId(3), Click::Replace, &[]);
        assert_eq!(selection, ids(&[3]));
        assert_eq!(anchor, Some(ImageId(3)));

        apply_click(&mut selection, anchor, ImageId(4), Click::Toggle, &[]);
        assert_eq!(selection, ids(&[3, 4]));
        apply_click(&mut selection, anchor, ImageId(3), Click::Toggle, &[]);
        assert_eq!(selection, ids(&[4]));
    }

    #[test]
    fn the_selection_follows_the_canvas() {
        let mut sidebar = Sidebar::new();
        let view = view();
        let panorama = Some(RollItem::Panorama(PanoramaId(1)));
        sidebar.sync(&view, Some(ImageId(3).into()));
        assert_eq!(sidebar.selection, ids(&[3]));
        sidebar.sync(&view, panorama);
        assert_eq!(sidebar.selection, ids(&[]));

        // A stitch ends while the user picks frames.
        sidebar.sync(&view, Some(ImageId(1).into()));
        sidebar.selection = ids(&[1, 2]);
        sidebar.sync(&view, panorama);
        assert_eq!(sidebar.selection, ids(&[1, 2]));
        sidebar.sync(&view, Some(ImageId(4).into()));
        assert_eq!(sidebar.selection, ids(&[4]));
    }

    #[test]
    fn shift_click_extends_from_anchor_in_visible_order() {
        let order = ids(&[1, 2, 3, 4]);
        let mut selection = ids(&[2]);
        let anchor = apply_click(
            &mut selection,
            Some(ImageId(2)),
            ImageId(4),
            Click::Extend,
            &order,
        );
        assert_eq!(selection, ids(&[2, 3, 4]));
        assert_eq!(anchor, Some(ImageId(2)));

        apply_click(&mut selection, anchor, ImageId(1), Click::Extend, &order);
        assert_eq!(selection, ids(&[2, 3, 4, 1]));
    }

    #[test]
    fn visible_order_skips_collapsed_panoramas() {
        let view = view();
        assert_eq!(visible_order(&view, &HashSet::new()), ids(&[3, 4]));
        let expanded = HashSet::from([PanoramaId(1)]);
        assert_eq!(visible_order(&view, &expanded), ids(&[3, 1, 2, 4]));
    }

    #[test]
    fn status_line_hides_technical_detail() {
        let mut row = view().panoramas.remove(0);
        assert_eq!(status_line(&row), "2 frames · Not stitched");
        row.state = StitchState::Failed("rejected: 6 inliers".to_owned());
        assert_eq!(status_line(&row), "2 frames · Needs arranging");
    }
}
