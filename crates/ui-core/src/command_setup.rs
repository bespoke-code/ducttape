//! What the window shows of the `ducttape` command for terminals.
//!
//! A change can wait for a password, so it runs on a worker thread. The UI
//! calls [`CommandSetup::poll`] once per frame.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use stitch_application::{possible_change, CommandChange, CommandService};
use stitch_domain::CommandStatus;

use crate::jobs::Wake;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandState {
    /// Nobody looked yet.
    Unknown,
    Installed,
    Missing,
    Failed(String),
}

pub struct CommandSetup {
    service: CommandService,
    wake: Wake,
    view: View,
    work: Option<Receiver<View>>,
}

struct View {
    state: CommandState,
    offer: Option<CommandChange>,
}

impl CommandSetup {
    pub fn new(service: CommandService, wake: Wake) -> Self {
        Self {
            service,
            wake,
            view: View {
                state: CommandState::Unknown,
                offer: None,
            },
            work: None,
        }
    }

    /// The command, as the last work found it.
    pub fn state(&self) -> &CommandState {
        &self.view.state
    }

    /// The change that the user can make now, or try again.
    pub fn offer(&self) -> Option<CommandChange> {
        self.view.offer
    }

    pub fn is_busy(&self) -> bool {
        self.work.is_some()
    }

    /// Looks for the command. Changes nothing.
    pub fn check(&mut self) {
        self.start(None);
    }

    /// Makes the offered change.
    pub fn accept(&mut self) {
        if let Some(change) = self.view.offer {
            self.start(Some(change));
        }
    }

    /// Takes the result of work that ended.
    pub fn poll(&mut self) {
        let Some(work) = &self.work else { return };
        match work.try_recv() {
            Ok(view) => self.view = view,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => log::error!("the work on the command stopped"),
        }
        self.work = None;
    }

    fn start(&mut self, change: Option<CommandChange>) {
        if self.is_busy() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let (service, wake) = (self.service.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = sender.send(work(&service, change));
            wake();
        });
        self.work = Some(receiver);
    }
}

fn work(service: &CommandService, change: Option<CommandChange>) -> View {
    let result = match change {
        Some(change) => service.change(change),
        None => service.status(),
    };
    match result {
        Ok(status) => View {
            offer: possible_change(&status),
            state: match status {
                CommandStatus::Linked | CommandStatus::Packaged => CommandState::Installed,
                CommandStatus::Missing | CommandStatus::Occupied(_) => CommandState::Missing,
            },
        },
        Err(error) => {
            log::warn!("the ducttape command: {error}");
            View {
                state: CommandState::Failed(error.to_string()),
                offer: change,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use stitch_testkit::InMemoryTerminalCommand;

    use super::*;

    fn setup(command: InMemoryTerminalCommand) -> CommandSetup {
        CommandSetup::new(CommandService::new(Arc::new(command)), Arc::new(|| {}))
    }

    /// What the window shows when the work ended.
    fn shown(setup: &mut CommandSetup) -> (CommandState, Option<CommandChange>) {
        let start = Instant::now();
        while setup.is_busy() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
            setup.poll();
        }
        (setup.state().clone(), setup.offer())
    }

    #[test]
    fn the_offer_changes_the_command_and_then_changes_it_back() {
        let missing = (CommandState::Missing, Some(CommandChange::Install));
        let installed = (CommandState::Installed, Some(CommandChange::Uninstall));
        let mut setup = setup(InMemoryTerminalCommand::new(CommandStatus::Missing));
        setup.accept();
        assert_eq!(shown(&mut setup), (CommandState::Unknown, None));
        setup.check();
        assert_eq!(shown(&mut setup), missing);
        setup.accept();
        assert_eq!(shown(&mut setup), installed);
        setup.accept();
        assert_eq!(shown(&mut setup), missing);
    }

    #[test]
    fn the_command_of_a_package_has_no_offer() {
        let mut setup = setup(InMemoryTerminalCommand::new(CommandStatus::Packaged));
        setup.check();
        assert_eq!(shown(&mut setup), (CommandState::Installed, None));
    }

    #[test]
    fn a_failed_change_can_run_again() {
        let occupied = CommandStatus::Occupied("/other".into());
        let mut setup = setup(InMemoryTerminalCommand::new(occupied));
        setup.check();
        shown(&mut setup);
        for _ in 0..2 {
            setup.accept();
            let (state, offer) = shown(&mut setup);
            assert!(matches!(state, CommandState::Failed(_)));
            assert_eq!(offer, Some(CommandChange::Install));
        }
    }
}
