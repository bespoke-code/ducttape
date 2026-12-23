//! Use case: install and uninstall the `ducttape` command for terminals.

use std::sync::Arc;

use stitch_domain::{CommandStatus, CoreError, CoreResult, TerminalCommand};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandChange {
    Install,
    Uninstall,
}

/// Application service around the command.
#[derive(Clone)]
pub struct CommandService {
    command: Arc<dyn TerminalCommand>,
}

impl CommandService {
    pub fn new(command: Arc<dyn TerminalCommand>) -> Self {
        Self { command }
    }

    pub fn status(&self) -> CoreResult<CommandStatus> {
        self.command.status()
    }

    /// Makes the change if it is necessary, and returns the status after it.
    pub fn change(&self, change: CommandChange) -> CoreResult<CommandStatus> {
        match change {
            CommandChange::Install => self.install()?,
            CommandChange::Uninstall => self.uninstall()?,
        }
        self.status()
    }

    fn install(&self) -> CoreResult<()> {
        match self.status()? {
            CommandStatus::Linked | CommandStatus::Packaged => Ok(()),
            CommandStatus::Occupied(path) => Err(CoreError::InvalidValue(format!(
                "{} already exists",
                path.display()
            ))),
            CommandStatus::Missing if !self.command.program_stays() => Err(
                CoreError::InvalidValue("Move ducttape to Applications and open it there".into()),
            ),
            CommandStatus::Missing => self.command.link(),
        }
    }

    fn uninstall(&self) -> CoreResult<()> {
        match self.status()? {
            CommandStatus::Linked => self.command.unlink(),
            CommandStatus::Packaged => Err(CoreError::InvalidValue(
                "The command belongs to a package. Remove the package instead.".into(),
            )),
            CommandStatus::Missing | CommandStatus::Occupied(_) => Ok(()),
        }
    }
}

/// The change that the user can make. Only the package manager can remove the
/// command of a package.
pub fn possible_change(status: &CommandStatus) -> Option<CommandChange> {
    match status {
        CommandStatus::Missing | CommandStatus::Occupied(_) => Some(CommandChange::Install),
        CommandStatus::Linked => Some(CommandChange::Uninstall),
        CommandStatus::Packaged => None,
    }
}

#[cfg(test)]
mod tests {
    use stitch_testkit::InMemoryTerminalCommand;

    use super::*;

    fn service(command: InMemoryTerminalCommand) -> CommandService {
        CommandService::new(Arc::new(command))
    }

    #[test]
    fn a_change_is_made_only_when_it_is_necessary_and_allowed() {
        use CommandChange::{Install, Uninstall};
        use CommandStatus::{Linked, Missing, Occupied, Packaged};
        let other = Occupied("/other".into());
        for (before, change, after) in [
            (Missing, Install, Some(Linked)),
            (Linked, Install, Some(Linked)),
            (Packaged, Install, Some(Packaged)),
            (other.clone(), Install, None),
            (Missing, Uninstall, Some(Missing)),
            (Linked, Uninstall, Some(Missing)),
            (Packaged, Uninstall, None),
            (other.clone(), Uninstall, Some(other)),
        ] {
            let service = service(InMemoryTerminalCommand::new(before.clone()));
            let result = service.change(change);
            assert_eq!(result.ok(), after, "{change:?} from {before:?}");
            assert_eq!(service.status().unwrap(), after.unwrap_or(before));
        }
    }

    #[test]
    fn a_program_that_will_move_gets_no_command() {
        let command = InMemoryTerminalCommand::new(CommandStatus::Missing);
        let service = service(command.with_moving_program());
        assert!(service.change(CommandChange::Install).is_err());
        assert_eq!(service.status(), Ok(CommandStatus::Missing));
    }

    #[test]
    fn a_canceled_change_is_no_failure() {
        for status in [CommandStatus::Missing, CommandStatus::Linked] {
            let service = service(InMemoryTerminalCommand::new(status.clone()).with_cancel());
            let change = possible_change(&status).unwrap();
            assert_eq!(service.change(change), Ok(status));
        }
    }

    #[test]
    fn the_command_of_a_package_cannot_change() {
        assert_eq!(possible_change(&CommandStatus::Packaged), None);
    }
}
