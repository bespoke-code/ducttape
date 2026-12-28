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
mod background;
mod canvas;
mod commands;
mod config_saver;
mod crop;
mod crop_mode;
mod document;
mod drag_and_drop;
mod edits;
mod export;
mod history;
mod import;
mod jobs;
mod metadata;
mod photo;
mod previews;
mod running;
mod stitching;
mod view;
mod workbench;

#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod random_actions;

pub use agent::{agent_channel, Activity, Agent, AgentNews, Question};
pub use agent_door::AgentDoor;
pub use agent_setup::{AgentSetup, AgentStatus, FindAgents, SetupState};
pub use background::{Background, News, Wake};
pub use config_saver::ConfigSaver;
pub use drag_and_drop::{Dragged, DropEffect, DropTarget};
pub use export::ExportJob;
pub use jobs::{Jobs, Polled};
pub use photo::StitchedPanorama;
pub use running::Running;
pub use stitch_domain::{PanoramaId, RollItem};
pub use stitching::StitchJob;
pub use view::{
    CropPreview, ExportEntry, FrameRow, PanoramaRow, PreviewInfo, RollView, StitchState,
    WorkbenchStatus,
};
pub use workbench::Workbench;
