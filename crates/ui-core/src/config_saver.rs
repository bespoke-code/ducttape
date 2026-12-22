//! Saves changed settings in the background.

use std::sync::Arc;
use std::thread::JoinHandle;

use stitch_application::{AppConfig, ConfigStore};

/// Writes settings on a worker thread, in the order they were changed.
pub struct ConfigSaver {
    /// `None` when there is no place to save to.
    store: Option<Arc<dyn ConfigStore>>,
    saving: Option<JoinHandle<()>>,
}

impl ConfigSaver {
    pub fn new(store: Option<Arc<dyn ConfigStore>>) -> Self {
        Self {
            store,
            saving: None,
        }
    }

    pub fn save(&mut self, config: AppConfig) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let previous = self.saving.take();
        self.saving = Some(std::thread::spawn(move || {
            // An older save that ends last would win.
            if let Some(previous) = previous {
                let _ = previous.join();
            }
            if let Err(error) = store.save(&config) {
                log::warn!("cannot save the settings: {error}");
            }
        }));
    }

    /// Waits for the last save. Call it before the app quits.
    pub fn finish(&mut self) {
        if let Some(saving) = self.saving.take() {
            let _ = saving.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use stitch_application::MemoryLimit;
    use stitch_domain::CoreResult;

    use super::*;

    /// Takes longer for the first settings than for later ones.
    #[derive(Default)]
    struct SlowStore(Mutex<Vec<MemoryLimit>>);

    impl ConfigStore for SlowStore {
        fn save(&self, config: &AppConfig) -> CoreResult<()> {
            if config.memory.limit == MemoryLimit::Fixed(1) {
                std::thread::sleep(Duration::from_millis(30));
            }
            self.0.lock().unwrap().push(config.memory.limit);
            Ok(())
        }
    }

    #[test]
    fn the_newest_settings_are_saved_last() {
        let store = Arc::new(SlowStore::default());
        let mut saver = ConfigSaver::new(Some(store.clone()));
        let limits = [1, 2, 3].map(MemoryLimit::Fixed);
        for limit in limits {
            let mut config = AppConfig::default();
            config.memory.limit = limit;
            saver.save(config);
        }
        saver.finish();
        assert_eq!(*store.0.lock().unwrap(), limits);
    }

    #[test]
    fn settings_without_a_store_are_not_saved() {
        let mut saver = ConfigSaver::new(None);
        saver.save(AppConfig::default());
        saver.finish();
    }
}
