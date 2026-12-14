//! The view's connection to the engine. Tests swap the real engine for a
//! recorder, because GPUI's test scheduler must not see work from other threads.

use async_channel::Receiver;
use rustle_engine::{Command, EngineHandle, Event};

/// The engine, shared by the main window and its one-mail windows. Stopping takes it out
/// for all of them at once, so no window is left holding it.
type Shared = std::sync::Arc<std::sync::Mutex<Option<EngineHandle>>>;

pub struct EngineLink {
    handle: Option<Shared>,
    events: Receiver<Event>,
    #[cfg(test)]
    sent: Option<std::sync::Arc<std::sync::Mutex<Vec<Command>>>>,
}

impl EngineLink {
    pub fn new(handle: EngineHandle) -> Self {
        let events = handle.events.clone();
        Self {
            handle: Some(std::sync::Arc::new(std::sync::Mutex::new(Some(handle)))),
            events,
            #[cfg(test)]
            sent: None,
        }
    }

    pub fn send(&self, cmd: Command) {
        #[cfg(test)]
        if let Some(sent) = &self.sent {
            sent.lock().unwrap().push(cmd.clone());
        }
        if let Some(h) = self.handle.as_ref().and_then(|h| h.lock().ok()) {
            match h.as_ref() {
                Some(engine) => engine.send(cmd),
                None => tracing::debug!("engine is stopped; command dropped"),
            }
        }
    }

    /// Stop the engine on its own thread: stopping waits for a message that is going out and
    /// for the servers to say goodbye, and no window may wait for that. The one-mail windows
    /// lose the engine too. The engine's database connection, and with it the key, closes
    /// when it has stopped; the returned thread ends then.
    pub fn stop_in_background(&mut self) -> Option<std::thread::JoinHandle<()>> {
        let engine = self.handle.take()?.lock().ok()?.take()?;
        match std::thread::Builder::new().name("engine-stop".into()).spawn(move || engine.shutdown()) {
            Ok(thread) => Some(thread),
            Err(e) => {
                tracing::warn!(error = %e, "could not start a thread to stop the engine; it stopped here");
                None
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
            #[cfg(test)]
            sent: self.sent.clone(),
        }
    }
}

#[cfg(test)]
pub struct Recorder {
    pub events: async_channel::Sender<Event>,
    pub sent: std::sync::Arc<std::sync::Mutex<Vec<Command>>>,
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
        (Self { handle: None, events: rx, sent: Some(sent.clone()) }, Recorder { events: tx, sent })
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

        let thread = main.stop_in_background().expect("a stopper thread");
        assert!(!reader.has_engine(), "the one-mail window no longer holds the engine");
        assert!(!main.has_engine());
        reader.send(Command::SyncAll);
        thread.join().unwrap();
        assert!(main.stop_in_background().is_none(), "stopping twice does nothing");
    }
}
