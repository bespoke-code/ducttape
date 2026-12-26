//! Infrastructure: everything ducttape reads from and writes to this
//! computer, apart from the image formats in `stitch-imaging`.

mod agent_socket;
mod agent_tools;
mod config_file;
mod log_file;
mod panorama_files;
mod system_fonts;
mod system_name;
mod web_page;

pub use agent_socket::{AgentSocket, OpenSocket};
pub use agent_tools::{this_program, ClaudeCode, OpenCode};
pub use config_file::ConfigFile;
pub use log_file::LogFile;
pub use panorama_files::PanoramaFiles;
pub use system_fonts::SystemFonts;
pub use system_name::system_name;
pub use web_page::open_page;
