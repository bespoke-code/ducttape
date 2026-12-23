//! Infrastructure: everything ducttape reads from and writes to this
//! computer, apart from the image formats in `stitch-imaging`.

mod agent_socket;
mod agent_tools;
mod command_link;
mod config_file;
mod local_files;
mod panorama_files;
mod system_fonts;

pub use agent_socket::{AgentSocket, OpenSocket};
pub use agent_tools::{ClaudeCode, OpenCode};
pub use command_link::{this_program, CommandLink};
pub use config_file::ConfigFile;
pub use local_files::LocalFileRepository;
pub use panorama_files::PanoramaFiles;
pub use system_fonts::SystemFonts;
