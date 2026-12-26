//! Work on a thread of its own that reports to the UI, also when it crashes.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;

/// A callback that worker threads can call, such as one that asks the UI
/// to draw a new frame.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// What a worker tells.
#[derive(Debug, PartialEq, Eq)]
pub enum News<T, P> {
    Progress(P),
    /// The last news.
    Done(T),
    /// The last news of a worker that panicked. It has no result.
    Crashed,
}

/// A running worker with the result `T` that tells its progress as `P`.
pub struct Background<T, P = ()> {
    news: Receiver<News<T, P>>,
    thread: JoinHandle<()>,
}

impl<T: Send + 'static, P: Send + 'static> Background<T, P> {
    /// Runs `work` and calls `wake` after each news. `name` is for the log.
    pub fn start(
        name: &'static str,
        wake: &Wake,
        work: impl FnOnce(&(dyn Fn(P) + Send + Sync)) -> T + Send + 'static,
    ) -> Self {
        let wake = wake.clone();
        let (sender, news) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // Nobody listens any more when the app ends.
            let tell = |news| {
                let _ = sender.send(news);
                wake();
            };
            let progress = |progress| tell(News::Progress(progress));
            // The work owns its data, so nobody sees what a panic left.
            tell(match catch_unwind(AssertUnwindSafe(|| work(&progress))) {
                Ok(result) => News::Done(result),
                Err(_) => {
                    log::error!("{name} stopped unexpectedly");
                    News::Crashed
                }
            });
        });
        Self { news, thread }
    }

    /// The next news. Takes the worker out of `slot` with the last one, when
    /// its thread has ended and freed its memory.
    pub fn poll(slot: &mut Option<Self>) -> Option<News<T, P>> {
        let news = match slot.as_ref()?.news.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => News::Crashed,
            Ok(news) => news,
        };
        if !matches!(news, News::Progress(_)) {
            if let Some(worker) = slot.take() {
                worker.wait();
            }
        }
        Some(news)
    }

    /// Waits until the work has ended.
    pub fn wait(self) {
        let _ = self.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// The news of a worker, how often it woke the UI, and that it is gone.
    fn news_of(
        work: impl FnOnce(&(dyn Fn(u8) + Send + Sync)) -> u8 + Send + 'static,
    ) -> Vec<News<u8, u8>> {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counted = wakes.clone();
        let wake: Wake = Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        let mut slot = Some(Background::start("a test", &wake, work));
        let mut all = Vec::new();
        while slot.is_some() {
            match Background::poll(&mut slot) {
                Some(news) => all.push(news),
                None => std::thread::yield_now(),
            }
        }
        assert_eq!(wakes.load(Ordering::SeqCst), all.len(), "each news wakes");
        assert_eq!(Background::poll(&mut slot), None);
        all
    }

    #[test]
    fn progress_comes_before_the_result() {
        let news = news_of(|progress| {
            progress(1);
            progress(2);
            3
        });
        assert_eq!(news, [News::Progress(1), News::Progress(2), News::Done(3)]);
    }

    #[test]
    fn a_crash_is_news_too() {
        let news = news_of(|progress| {
            progress(1);
            panic!("a crash in a test")
        });
        assert_eq!(news, [News::Progress(1), News::Crashed]);
    }

    #[test]
    fn waiting_ends_after_the_work() {
        let ended = Arc::new(AtomicUsize::new(0));
        let set = ended.clone();
        let wake: Wake = Arc::new(|| {});
        let worker = Background::<(), ()>::start("a test", &wake, move |_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            set.store(1, Ordering::SeqCst);
        });
        worker.wait();
        assert_eq!(ended.load(Ordering::SeqCst), 1);
    }
}
