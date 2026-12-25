//! UI-agnostic presentation state.
//!
//! A UI adapter (egui today, Slint/Qt tomorrow) renders this state and calls the
//! methods below. No egui, windowing or GPU type appears in this crate, which is
//! what makes swapping the UI framework feasible.
//!
//! The workbench presents one film roll. The domain [`Roll`] owns frames,
//! panoramas, numbering and file names; the workbench adds what only matters
//! while the user works: edits, stitch results, selection and previews.

// Tests may use the disk in temporary folders.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod agent;
mod agent_door;
mod agent_setup;
mod command_setup;
mod commands;
mod config_saver;
mod drag_and_drop;
mod edits;
mod export;
mod file_panel;
mod history;
mod import;
mod jobs;
mod metadata;
mod previews;
mod stitching;
mod view;
mod workbench;

#[cfg(test)]
mod fixtures;

pub use agent::{agent_channel, Activity, Agent, AgentNews, Question};
pub use agent_door::AgentDoor;
pub use agent_setup::{AgentSetup, AgentStatus, FindAgents, SetupState};
pub use command_setup::{CommandSetup, CommandState};
pub use config_saver::ConfigSaver;
pub use drag_and_drop::{Dragged, DropEffect, DropTarget};
pub use export::ExportJob;
pub use file_panel::{FileChoice, FilePanel, FilePanelMode, Highlight};
pub use jobs::{Jobs, Polled, Wake};
pub use stitch_domain::{PanoramaId, RollItem};
pub use stitching::{StitchJob, StitchedPanorama};
pub use view::{
    CropPreview, ExportEntry, FrameRow, PanoramaRow, PreviewInfo, PreviewTarget, RollView,
    StitchState, WorkbenchStatus,
};
pub use workbench::Workbench;
