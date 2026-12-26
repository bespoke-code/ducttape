//! Application use cases.
//!
//! This layer knows *what* has to happen (load, register, plan canvas,
//! composite, export) and in which order. It never knows *how* a feature is
//! detected, how a file is decoded or how a pixel reaches the GPU. Those are
//! ports implemented by adapters.

pub mod agent_setup;
pub mod bundle;
pub mod canvas;
pub mod color;
pub mod config;
pub mod features;
pub mod files;
pub mod film;
pub mod frames;
pub mod import;
pub mod library;
pub mod orientation;
pub mod registration;
pub mod roll_api;
pub mod stitch_service;
pub mod terminal_command;

pub use agent_setup::{
    check_registration, ensure_registered, AgentRegistry, Registration, ServerCommand,
};
pub use bundle::PairLink;
pub use canvas::CanvasPlan;
pub use config::{
    AgentConfig, AppConfig, ConfigStore, MemoryConfig, MemoryLimit, MemoryLimits, ScanConfig,
    StitchingConfig,
};
pub use features::FeatureService;
pub use files::{path_name, sort_entries, Choosable, FileService, FolderEntry, SortColumn};
pub use film::FilmService;
pub use frames::StitchFrame;
pub use import::{is_raw_scan, is_supported_scan, ImportPlan, RAW_EXTENSIONS, SCAN_EXTENSIONS};
pub use library::{FrameLoad, RollService};
pub use orientation::Turn;
pub use registration::RegistrationService;
pub use roll_api::{
    Adjusted, ContactSheet, FrameState, PanoramaState, PhotoEdits, PhotoRef, PhotoView, Picture,
    Refusal, Rendition, RollApi, RollReply, RollRequest, RollState, StitchState, ViewRequest, Work,
};
pub use stitch_service::{StitchService, SystemClock};
pub use terminal_command::{possible_change, CommandChange, CommandService};
