//! Which agents on this computer can start ducttape's MCP server, and their
//! set-up from the window.
//!
//! The programs of the agents can take seconds, so they run on a worker
//! thread. The UI calls [`AgentSetup::poll`] once per frame.

use std::sync::Arc;

use stitch_application::{
    check_registration, ensure_registered, AgentRegistry, Registration, ServerCommand,
};

use crate::background::{Background, News, Wake};

/// Looks for the agents again at each call, because the user can install one
/// while the window is open.
pub type FindAgents = Arc<dyn Fn() -> Vec<Box<dyn AgentRegistry>> + Send + Sync>;

/// An agent, installed or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentStatus {
    pub name: &'static str,
    pub registration: Result<Registration, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupState {
    Checking,
    NeedsSetUp,
    Ready,
}

pub struct AgentSetup {
    find: FindAgents,
    command: Result<ServerCommand, String>,
    wake: Wake,
    agents: Vec<AgentStatus>,
    work: Option<Background<Vec<AgentStatus>>>,
    /// The last work crashed, so `agents` can be out of date.
    crashed: bool,
}

impl AgentSetup {
    /// `command` starts the MCP server.
    pub fn new(find: FindAgents, command: Result<ServerCommand, String>, wake: Wake) -> Self {
        Self {
            find,
            command,
            wake,
            agents: Vec::new(),
            work: None,
            crashed: false,
        }
    }

    /// The agents, as the last work found them.
    pub fn agents(&self) -> &[AgentStatus] {
        &self.agents
    }

    /// One agent that can start the MCP server is enough.
    pub fn state(&self) -> SetupState {
        let ready = |agent: &AgentStatus| agent.registration == Ok(Registration::UpToDate);
        if self.agents.iter().any(ready) {
            SetupState::Ready
        } else if self.is_busy() {
            SetupState::Checking
        } else {
            SetupState::NeedsSetUp
        }
    }

    /// True when the last work ended without a result.
    pub fn crashed(&self) -> bool {
        self.crashed
    }

    pub fn is_busy(&self) -> bool {
        self.work.is_some()
    }

    /// Reads the settings of the agents. Changes nothing.
    pub fn check(&mut self) {
        self.start(None);
    }

    /// Adds ducttape to the agent with this name, or updates its entry.
    pub fn set_up(&mut self, name: &'static str) {
        self.start(Some(name));
    }

    /// Takes the result of work that ended.
    pub fn poll(&mut self) {
        match Background::poll(&mut self.work) {
            Some(News::Done(agents)) => self.agents = agents,
            Some(News::Crashed) => self.crashed = true,
            Some(News::Progress(())) | None => {}
        }
    }

    fn start(&mut self, set_up: Option<&'static str>) {
        if self.is_busy() {
            return;
        }
        self.crashed = false;
        let (find, command) = (self.find.clone(), self.command.clone());
        self.work = Some(Background::start(
            "the set-up of agents",
            &self.wake,
            move |_| {
                find()
                    .iter()
                    .map(|agent| AgentStatus {
                        name: agent.name(),
                        registration: command.as_ref().map_err(Clone::clone).and_then(|command| {
                            registration(agent.as_ref(), command, set_up == Some(agent.name()))
                        }),
                    })
                    .collect()
            },
        ));
    }
}

fn registration(
    agent: &dyn AgentRegistry,
    command: &ServerCommand,
    set_up: bool,
) -> Result<Registration, String> {
    if !set_up {
        return check_registration(agent, command);
    }
    ensure_registered(agent, command)
        .inspect(|_| log::info!("{} can start {}", agent.name(), command.join(" ")))
        .inspect_err(|error| log::warn!("cannot set up {}: {error}", agent.name()))?;
    Ok(Registration::UpToDate)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::*;

    type Entry = Arc<Mutex<Option<ServerCommand>>>;

    struct Fake {
        name: &'static str,
        installed: bool,
        /// `None` when the program of the agent fails.
        entry: Option<Entry>,
    }

    impl AgentRegistry for Fake {
        fn name(&self) -> &'static str {
            self.name
        }

        fn is_installed(&self) -> bool {
            self.installed
        }

        fn registered(&self) -> Result<Option<ServerCommand>, String> {
            Ok(self.entry.as_ref().and_then(|e| e.lock().unwrap().clone()))
        }

        fn register(
            &self,
            command: &ServerCommand,
            _: Option<&ServerCommand>,
        ) -> Result<(), String> {
            let entry = self.entry.as_ref().ok_or("failed")?;
            *entry.lock().unwrap() = Some(command.clone());
            Ok(())
        }
    }

    fn command() -> ServerCommand {
        vec!["/ducttape".to_owned(), "mcp".to_owned()]
    }

    /// The agents One and Two, a broken one, and one that is not installed.
    fn setup(command: Result<ServerCommand, String>) -> (AgentSetup, [Entry; 2]) {
        let entries = [Entry::default(), Entry::default()];
        let [one, two] = entries.clone();
        let find: FindAgents = Arc::new(move || {
            [
                ("One", true, Some(one.clone())),
                ("Two", true, Some(two.clone())),
                ("Broken", true, None),
                ("Absent", false, None),
            ]
            .map(|(name, installed, entry)| {
                Box::new(Fake {
                    name,
                    installed,
                    entry,
                }) as Box<dyn AgentRegistry>
            })
            .into()
        });
        (AgentSetup::new(find, command, Arc::new(|| {})), entries)
    }

    fn finish(setup: &mut AgentSetup) {
        let start = Instant::now();
        while setup.is_busy() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
            setup.poll();
        }
    }

    fn registrations(setup: &AgentSetup) -> Vec<(&str, Result<Registration, String>)> {
        let agents = setup.agents().iter();
        agents.map(|a| (a.name, a.registration.clone())).collect()
    }

    #[test]
    fn a_check_lists_the_agents_and_changes_nothing() {
        let (mut setup, entries) = setup(Ok(command()));
        setup.check();
        assert_eq!(setup.state(), SetupState::Checking);
        finish(&mut setup);
        assert_eq!(
            registrations(&setup),
            [
                ("One", Ok(Registration::Missing)),
                ("Two", Ok(Registration::Missing)),
                ("Broken", Ok(Registration::Missing)),
                ("Absent", Ok(Registration::NotInstalled)),
            ]
        );
        assert_eq!(setup.state(), SetupState::NeedsSetUp);
        assert!(entries.iter().all(|entry| entry.lock().unwrap().is_none()));
    }

    #[test]
    fn only_the_named_agent_is_set_up() {
        let (mut setup, [one, two]) = setup(Ok(command()));
        *two.lock().unwrap() = Some(vec!["/old".to_owned()]);
        setup.set_up("Two");
        finish(&mut setup);
        assert_eq!(setup.agents()[1].registration, Ok(Registration::UpToDate));
        assert_eq!(*two.lock().unwrap(), Some(command()));
        assert_eq!(*one.lock().unwrap(), None);
        assert_eq!(setup.state(), SetupState::Ready);
        setup.check();
        assert_eq!(
            setup.state(),
            SetupState::Ready,
            "a new check hides nothing"
        );
    }

    #[test]
    fn a_failed_set_up_shows_its_error_and_can_run_again() {
        let (mut setup, _) = setup(Ok(command()));
        for _ in 0..2 {
            setup.set_up("Broken");
            finish(&mut setup);
            assert_eq!(setup.agents()[2].registration, Err("failed".to_owned()));
        }
    }

    #[test]
    fn a_crashed_set_up_shows_an_error_and_can_run_again() {
        let (mut setup, _) = setup(Ok(command()));
        let find = std::mem::replace(&mut setup.find, Arc::new(|| panic!("a crash in a test")));
        setup.check();
        finish(&mut setup);
        assert!(setup.crashed());
        setup.find = find;
        setup.set_up("One");
        finish(&mut setup);
        assert!(!setup.crashed());
        assert_eq!(setup.state(), SetupState::Ready);
    }

    #[test]
    fn nothing_is_set_up_without_a_command() {
        let (mut setup, [one, _]) = setup(Err("no path".to_owned()));
        setup.set_up("One");
        finish(&mut setup);
        assert_eq!(setup.agents()[0].registration, Err("no path".to_owned()));
        assert_eq!(*one.lock().unwrap(), None);
    }
}
