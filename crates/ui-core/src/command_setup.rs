//! Whether terminals have the `ducttape` command, and its installation from
//! the window.
//!
//! The installation can wait for a password, so it runs on a worker thread.
//! The UI calls [`CommandSetup::poll`] once per frame.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use stitch_application::CommandInstaller;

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
    installer: Arc<dyn CommandInstaller>,
    wake: Wake,
    state: CommandState,
    work: Option<Receiver<CommandState>>,
}

impl CommandSetup {
    pub fn new(installer: Arc<dyn CommandInstaller>, wake: Wake) -> Self {
        Self {
            installer,
            wake,
            state: CommandState::Unknown,
            work: None,
        }
    }

    /// The command, as the last work found it.
    pub fn state(&self) -> &CommandState {
        &self.state
    }

    pub fn is_busy(&self) -> bool {
        self.work.is_some()
    }

    /// Looks for the command. Changes nothing.
    pub fn check(&mut self) {
        self.start(|_| Ok(()));
    }

    pub fn install(&mut self) {
        self.start(|installer| {
            installer
                .install()
                .inspect_err(|error| log::warn!("cannot install the command: {error}"))
        });
    }

    /// Takes the result of work that ended.
    pub fn poll(&mut self) {
        let Some(work) = &self.work else { return };
        match work.try_recv() {
            Ok(state) => self.state = state,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                log::error!("the installation of the command stopped");
            }
        }
        self.work = None;
    }

    fn start(&mut self, work: fn(&dyn CommandInstaller) -> Result<(), String>) {
        if self.is_busy() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let (installer, wake) = (self.installer.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let state = match work(installer.as_ref()) {
                Err(error) => CommandState::Failed(error),
                Ok(()) if installer.is_installed() => CommandState::Installed,
                Ok(()) => CommandState::Missing,
            };
            let _ = sender.send(state);
            wake();
        });
        self.work = Some(receiver);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::*;

    /// Installs nothing when the user cancels.
    struct Fake {
        installed: Mutex<bool>,
        answer: Result<bool, String>,
    }

    impl CommandInstaller for Fake {
        fn is_installed(&self) -> bool {
            *self.installed.lock().unwrap()
        }

        fn install(&self) -> Result<(), String> {
            *self.installed.lock().unwrap() = self.answer.clone()?;
            Ok(())
        }
    }

    fn setup(answer: Result<bool, String>) -> CommandSetup {
        let installed = Mutex::new(false);
        CommandSetup::new(Arc::new(Fake { installed, answer }), Arc::new(|| {}))
    }

    fn finish(setup: &mut CommandSetup) {
        let start = Instant::now();
        while setup.is_busy() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
            setup.poll();
        }
    }

    #[test]
    fn only_an_installation_installs_the_command() {
        let mut setup = setup(Ok(true));
        assert_eq!(*setup.state(), CommandState::Unknown);
        setup.check();
        finish(&mut setup);
        assert_eq!(*setup.state(), CommandState::Missing);
        setup.install();
        finish(&mut setup);
        assert_eq!(*setup.state(), CommandState::Installed);
    }

    #[test]
    fn a_canceled_installation_is_no_failure() {
        let mut setup = setup(Ok(false));
        setup.install();
        finish(&mut setup);
        assert_eq!(*setup.state(), CommandState::Missing);
    }

    #[test]
    fn a_failure_stays_until_the_next_check() {
        let mut setup = setup(Err("no".to_owned()));
        setup.install();
        finish(&mut setup);
        assert_eq!(*setup.state(), CommandState::Failed("no".to_owned()));
        setup.check();
        finish(&mut setup);
        assert_eq!(*setup.state(), CommandState::Missing);
    }
}
