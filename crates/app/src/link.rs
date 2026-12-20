//! The view's connection to the engine. Tests swap the real engine for a
//! recorder, because GPUI's test scheduler must not see work from other threads.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_channel::Receiver;
use rustle_domain::MessageId;
use rustle_engine::{Command, EngineHandle, Event};

/// The engine, shared by the main window and its one-mail windows. Stopping takes it out
/// for all of them at once, so no window is left holding it.
type Shared = Arc<Mutex<Option<EngineHandle>>>;

pub struct EngineLink {
    handle: Option<Shared>,
    events: Receiver<Event>,
    /// Each accepted FetchImages produces one ImagesReady, also across readers of the same mail.
    downloads: Arc<Mutex<HashMap<MessageId, usize>>>,
    /// Unsubscribed identifies only the message. Two windows can wait for the same POST.
    unsubscribing: Arc<Mutex<HashSet<MessageId>>>,
    #[cfg(test)]
    sent: Option<std::sync::Arc<std::sync::Mutex<Vec<Command>>>>,
    /// Tests: the engine takes no command, as when it has stopped.
    #[cfg(test)]
    refuse: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl EngineLink {
    pub fn new(handle: EngineHandle) -> Self {
        let events = handle.events.clone();
        Self {
            handle: Some(std::sync::Arc::new(std::sync::Mutex::new(Some(handle)))),
            events,
            downloads: Default::default(),
            unsubscribing: Default::default(),
            #[cfg(test)]
            sent: None,
            #[cfg(test)]
            refuse: Default::default(),
        }
    }

    pub fn send(&self, cmd: Command) {
        self.offer(cmd);
    }

    /// Like [`Self::send`], and says if the engine took the command.
    pub fn offer(&self, cmd: Command) -> bool {
        self.offer_with_attempt(cmd, None)
    }

    pub fn offer_with_attempt(&self, cmd: Command, attempt: Option<rustle_engine::setup::SetupAttempt>) -> bool {
        #[cfg(test)]
        if let Some(sent) = &self.sent {
            if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            sent.lock().unwrap().push(cmd.clone());
        }
        let batch = match &cmd {
            Command::FetchImages { message, .. } => Some(*message),
            _ => None,
        };
        let accepted = match &self.handle {
            Some(h) => match h.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                Some(engine) => engine.offer_with_attempt(cmd, attempt),
                None => {
                    tracing::debug!("engine is stopped; command dropped");
                    false
                }
            },
            None => true,
        };
        if let Some(message) = batch.filter(|_| accepted) {
            let mut downloads = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
            *downloads.entry(message).or_default() += 1;
        }
        accepted
    }

    /// Join an accepted request for the same message, even if its first window has closed.
    pub fn unsubscribe(&self, message: MessageId, url: String) -> bool {
        let mut pending = self.unsubscribing.lock().unwrap_or_else(|e| e.into_inner());
        if pending.contains(&message) {
            return true;
        }
        if !self.offer(Command::Unsubscribe { message, url }) {
            return false;
        }
        pending.insert(message);
        true
    }

    pub fn unsubscribed(&self, message: MessageId) {
        self.unsubscribing.lock().unwrap_or_else(|e| e.into_inner()).remove(&message);
    }

    /// Called once in the main window, before the event is shared with the readers.
    pub fn images_ready(&self, message: MessageId) {
        let mut downloads = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = downloads.get_mut(&message) {
            *count -= 1;
            if *count == 0 {
                downloads.remove(&message);
            }
        }
    }

    pub fn images_pending(&self, message: MessageId) -> bool {
        self.downloads.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&message)
    }

    /// Stop the engine on its own thread: stopping waits for a message that is going out and
    /// for the servers to say goodbye, and no window may wait for that. The one-mail windows
    /// lose the engine too. The engine's database connection, and with it the key, closes
    /// when it has stopped; the returned channel closes then. The app waits for every such
    /// thread before it ends ([`wait_for_stopping_engines`]), so quitting does not cut one off.
    /// (Log off or shut down can: Windows ends the process right after the quit handlers.)
    pub fn stop_in_background(&mut self) -> Option<async_channel::Receiver<()>> {
        let engine = self.handle.take()?.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        let (done, stopped) = async_channel::bounded::<()>(1);
        let stopper = std::thread::Builder::new().name("engine-stop".into()).spawn(move || {
            engine.shutdown();
            drop(done);
        });
        match stopper {
            Err(e) => {
                tracing::warn!(error = %e, "could not start a thread to stop the engine; it stopped here");
                None
            }
            Ok(thread) => {
                let mut stopping = STOPPING.lock().unwrap_or_else(|e| e.into_inner());
                stopping.retain(|t| !t.is_finished());
                stopping.push(thread);
                Some(stopped)
            }
        }
    }

    pub fn events(&self) -> Receiver<Event> {
        self.events.clone()
    }

    /// A second link to the same engine for a window that only sends commands. It gets
    /// no events of its own: an event goes to one listener only, and that is the main
    /// window, which passes it on.
    pub fn commands_only(&self) -> Self {
        let (_, never) = async_channel::bounded(1);
        Self {
            handle: self.handle.clone(),
            events: never,
            downloads: self.downloads.clone(),
            unsubscribing: self.unsubscribing.clone(),
            #[cfg(test)]
            sent: self.sent.clone(),
            #[cfg(test)]
            refuse: self.refuse.clone(),
        }
    }
}

/// Engines that are being stopped after a lock.
static STOPPING: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(Vec::new());

/// Wait until every engine stopped after a lock has finished (at quit).
pub fn wait_for_stopping_engines() {
    let threads = std::mem::take(&mut *STOPPING.lock().unwrap_or_else(|e| e.into_inner()));
    for thread in threads {
        if thread.join().is_err() {
            tracing::warn!("an engine stopped with a panic");
        }
    }
}

#[cfg(test)]
pub struct Recorder {
    pub events: async_channel::Sender<Event>,
    pub sent: std::sync::Arc<std::sync::Mutex<Vec<Command>>>,
    /// Set: the engine takes no command, as when it has stopped.
    pub refuse: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
impl Recorder {
    pub fn take(&self) -> Vec<Command> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }
}

#[cfg(test)]
impl EngineLink {
    /// No engine: commands are recorded, events come from the test.
    pub fn recording() -> (Self, Recorder) {
        let (tx, rx) = async_channel::unbounded();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let refuse = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        (
            Self {
                handle: None,
                events: rx,
                downloads: Default::default(),
                unsubscribing: Default::default(),
                sent: Some(sent.clone()),
                refuse: refuse.clone(),
            },
            Recorder { events: tx, sent, refuse },
        )
    }
}

#[cfg(test)]
impl EngineLink {
    fn has_engine(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| h.lock().unwrap().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review finding: a one-mail window kept the engine, so its last copy was dropped (and the
    /// engine stopped) on the window's thread, which froze the unlock screen.
    #[test]
    fn stopping_takes_the_engine_from_every_window_and_stops_it_on_its_own_thread() {
        let (_store, cfg) = crate::demo_setup().unwrap();
        let mut main = EngineLink::new(rustle_engine::Engine::start(cfg));
        let reader = main.commands_only();
        assert!(reader.has_engine());

        let stopped = main.stop_in_background().expect("a stopper thread");
        assert!(!reader.has_engine(), "the one-mail window no longer holds the engine");
        assert!(!main.has_engine());
        reader.send(Command::SyncAll);
        wait_for_stopping_engines();
        assert!(stopped.is_closed(), "the channel says it stopped");
        assert!(STOPPING.lock().unwrap().is_empty());
        assert!(main.stop_in_background().is_none(), "stopping twice does nothing");
    }

    #[test]
    fn all_windows_wait_for_the_same_accepted_picture_requests() {
        let (main, recorder) = EngineLink::recording();
        let reader = main.commands_only();
        let message = rustle_domain::MessageId(13);
        let batch = Command::FetchImages { message, urls: vec!["https://img.example/logo".into()] };
        assert!(main.offer(batch.clone()));
        assert!(reader.offer(batch.clone()));
        recorder.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!reader.offer(batch));
        main.images_ready(message);
        assert!(reader.images_pending(message));
        main.images_ready(message);
        assert!(!main.images_pending(message));
        assert!(!reader.images_pending(message));
    }
}
