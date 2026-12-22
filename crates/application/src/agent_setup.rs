//! Tells the agents on this computer how to start ducttape's MCP server.

/// The program and its arguments.
pub type ServerCommand = Vec<String>;

/// The settings of one agent, such as Claude Code.
pub trait AgentRegistry {
    /// The name that the user knows.
    fn name(&self) -> &'static str;

    fn is_installed(&self) -> bool;

    /// The command that the agent has for ducttape.
    fn registered(&self) -> Result<Option<ServerCommand>, String>;

    /// Registers `command` in place of `old`.
    fn register(&self, command: &ServerCommand, old: Option<&ServerCommand>) -> Result<(), String>;

    /// Entries of single projects that win over the one of the user.
    fn project_entries(&self) -> Result<Vec<(String, ServerCommand)>, String> {
        Ok(Vec::new())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Registration {
    NotInstalled,
    UpToDate,
    Missing,
    /// The agent starts another command.
    Outdated(ServerCommand),
}

/// Compares what the agent has with `command`.
pub fn check_registration(
    agent: &dyn AgentRegistry,
    command: &ServerCommand,
) -> Result<Registration, String> {
    if !agent.is_installed() {
        return Ok(Registration::NotInstalled);
    }
    Ok(match agent.registered()? {
        None => Registration::Missing,
        Some(current) if current == *command => Registration::UpToDate,
        Some(old) => Registration::Outdated(old),
    })
}

/// Adds or updates the entry if that is necessary, and returns how it was
/// before.
pub fn ensure_registered(
    agent: &dyn AgentRegistry,
    command: &ServerCommand,
) -> Result<Registration, String> {
    let before = check_registration(agent, command)?;
    let old = match &before {
        Registration::NotInstalled | Registration::UpToDate => return Ok(before),
        Registration::Missing => None,
        Registration::Outdated(old) => Some(old),
    };
    agent.register(command, old)?;
    if agent.registered()?.as_ref() != Some(command) {
        return Err(format!("{} did not save the entry", agent.name()));
    }
    Ok(before)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    struct Fake {
        installed: bool,
        saves: bool,
        entry: RefCell<Option<ServerCommand>>,
        writes: RefCell<usize>,
    }

    fn fake(entry: Option<&str>) -> Fake {
        Fake {
            installed: true,
            saves: true,
            entry: RefCell::new(entry.map(command)),
            writes: RefCell::new(0),
        }
    }

    fn command(program: &str) -> ServerCommand {
        vec![program.to_owned(), "mcp".to_owned()]
    }

    impl AgentRegistry for Fake {
        fn name(&self) -> &'static str {
            "Fake"
        }

        fn is_installed(&self) -> bool {
            self.installed
        }

        fn registered(&self) -> Result<Option<ServerCommand>, String> {
            Ok(self.entry.borrow().clone())
        }

        fn register(
            &self,
            command: &ServerCommand,
            old: Option<&ServerCommand>,
        ) -> Result<(), String> {
            assert_eq!(self.entry.borrow().as_ref(), old);
            *self.writes.borrow_mut() += 1;
            if self.saves {
                *self.entry.borrow_mut() = Some(command.clone());
            }
            Ok(())
        }
    }

    #[test]
    fn an_entry_is_written_only_when_it_is_missing_or_different() {
        let new = command("/new");
        for (entry, before, writes) in [
            (None, Registration::Missing, 1),
            (Some("/old"), Registration::Outdated(command("/old")), 1),
            (Some("/new"), Registration::UpToDate, 0),
        ] {
            let agent = fake(entry);
            assert_eq!(check_registration(&agent, &new), Ok(before.clone()));
            assert_eq!(*agent.writes.borrow(), 0);
            assert_eq!(ensure_registered(&agent, &new), Ok(before));
            assert_eq!(*agent.writes.borrow(), writes);
            assert_eq!(*agent.entry.borrow(), Some(new.clone()));
        }
    }

    #[test]
    fn an_agent_that_is_not_there_stays_untouched() {
        let agent = Fake {
            installed: false,
            ..fake(None)
        };
        let result = ensure_registered(&agent, &command("/new"));
        assert_eq!(result, Ok(Registration::NotInstalled));
        assert_eq!(*agent.writes.borrow(), 0);
    }

    #[test]
    fn an_entry_that_was_not_saved_is_an_error() {
        let agent = Fake {
            saves: false,
            ..fake(None)
        };
        assert!(ensure_registered(&agent, &command("/new")).is_err());
    }
}
