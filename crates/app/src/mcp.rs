//! `ducttape mcp`: the server that an agent starts, and its set-up.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use stitch_application::{
    check_registration, ensure_registered, AgentRegistry, Registration, ServerCommand,
};
use stitch_storage::{AgentSocket, ClaudeCode, OpenCode};

const HELP: &str = "\
Lets agents work on the roll in the open ducttape window.

Usage:
  ducttape mcp                                      Run the MCP server. Agents start this.
  ducttape mcp setup [claude] [opencode] [--check]  Add ducttape to the agents, or update it.

Without a name, setup includes each agent that is installed. With --check it
changes nothing, and exits with 1 if an agent needs set-up.";

/// The usual exit code for arguments that a program does not know.
const WRONG_USAGE: u8 = 2;

pub(crate) fn run(arguments: &[OsString], socket: Option<AgentSocket>) -> ExitCode {
    let words: Vec<_> = arguments
        .iter()
        .map(|word| word.to_string_lossy())
        .collect();
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    match words.as_slice() {
        [] => serve(socket),
        ["setup", options @ ..] => match Setup::parse(options) {
            Some(setup) => setup.run(),
            None => usage(),
        },
        ["--help" | "-h" | "help"] => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        _ => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!("{HELP}");
    ExitCode::from(WRONG_USAGE)
}

/// Serves an agent on standard input and output until it leaves.
fn serve(socket: Option<AgentSocket>) -> ExitCode {
    let connect = move || {
        socket
            .as_ref()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?
            .connect()
    };
    if let Err(error) =
        stitch_agent::run_bridge(std::io::stdin().lock(), std::io::stdout(), connect)
    {
        log::warn!("the agent left: {error}");
    }
    ExitCode::SUCCESS
}

/// This program. The installers link to it, so the window and the link must
/// give the same path.
pub(crate) fn program() -> Result<PathBuf, String> {
    std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|error| format!("ducttape does not know its own path: {error}"))
}

/// The command that starts the MCP server of this program.
pub(crate) fn server_command() -> Result<ServerCommand, String> {
    program().map(|program| vec![program.to_string_lossy().into_owned(), "mcp".to_owned()])
}

/// Claude Code, then OpenCode, installed or not.
pub(crate) fn find_agents() -> Vec<Box<dyn AgentRegistry>> {
    vec![Box::new(ClaudeCode::locate()), Box::new(OpenCode::locate())]
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Setup {
    claude: bool,
    opencode: bool,
    check: bool,
}

impl Setup {
    fn parse(options: &[&str]) -> Option<Self> {
        let mut setup = Self::default();
        for option in options {
            match *option {
                "claude" => setup.claude = true,
                "opencode" => setup.opencode = true,
                "--check" => setup.check = true,
                _ => return None,
            }
        }
        Some(setup)
    }

    fn run(&self) -> ExitCode {
        let command = match server_command() {
            Ok(command) => command,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };
        let all = !self.claude && !self.opencode;
        let named = [self.claude, self.opencode];
        let mut done = true;
        let mut found = false;
        for (named, agent) in named.into_iter().zip(find_agents()) {
            if !named && !(all && agent.is_installed()) {
                continue;
            }
            found = true;
            done &= self.set_up(agent.as_ref(), &command);
        }
        if !found {
            eprintln!("Found neither Claude Code nor OpenCode.");
        }
        if done && found {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }

    /// True when the agent has the right entry at the end.
    fn set_up(&self, agent: &dyn AgentRegistry, command: &ServerCommand) -> bool {
        let name = agent.name();
        let result = if self.check {
            check_registration(agent, command)
        } else {
            ensure_registered(agent, command)
        };
        let new = command.join(" ");
        let done = match result {
            Err(error) => {
                eprintln!("{name}: {error}");
                return false;
            }
            Ok(Registration::NotInstalled) => {
                eprintln!("{name}: not found");
                return false;
            }
            Ok(Registration::UpToDate) => {
                println!("{name}: up to date");
                true
            }
            Ok(Registration::Missing) if self.check => {
                println!("{name}: not set up");
                false
            }
            Ok(Registration::Missing) => {
                println!("{name}: added {new}");
                true
            }
            Ok(Registration::Outdated(old)) => {
                let verb = if self.check {
                    "needs an update"
                } else {
                    "updated"
                };
                println!("{name}: {verb}\n  from {}\n  to   {new}", old.join(" "));
                !self.check
            }
        };
        for (folder, entry) in agent.project_entries().unwrap_or_default() {
            if entry != *command {
                println!(
                    "  {folder} has its own entry, which wins there: {}\n  \
                     To remove it, run in that folder: claude mcp remove --scope local ducttape",
                    entry.join(" ")
                );
            }
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_takes_agents_and_check_in_any_order() {
        assert_eq!(Setup::parse(&[]), Some(Setup::default()));
        assert_eq!(
            Setup::parse(&["--check", "opencode"]),
            Some(Setup {
                opencode: true,
                check: true,
                ..Setup::default()
            })
        );
        assert_eq!(Setup::parse(&["cursor"]), None);
    }
}
