//! Infrastructure: everything ducttape reads from and writes to this
//! computer, apart from the image formats in `stitch-imaging`.

mod agent_socket;
mod agent_tools;
mod config_file;
mod panorama_files;
mod system_fonts;

pub use agent_socket::{AgentSocket, OpenSocket};
pub use agent_tools::{this_program, ClaudeCode, OpenCode};
pub use config_file::ConfigFile;
pub use panorama_files::PanoramaFiles;
pub use system_fonts::SystemFonts;
