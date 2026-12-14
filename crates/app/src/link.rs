//! The view's connection to the engine. Tests swap the real engine for a
//! recorder, because GPUI's test scheduler must not see work from other threads.

use async_channel::Receiver;
use rustle_engine::{Command, EngineHandle, Event};

pub struct EngineLink {
    handle: Option<std::sync::Arc<EngineHandle>>,
    events: Receiver<Event>,
    #[cfg(test)]
    sent: Option<std::sync::Arc<std::sync::Mutex<Vec<Command>>>>,
}

impl EngineLink {
    pub fn new(handle: EngineHandle) -> Self {
        let events = handle.events.clone();
        Self {
            handle: Some(std::sync::Arc::new(handle)),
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
        if let Some(h) = &self.handle {
            h.send(cmd);
        }
    }

    /// Let go of the engine and stop it on its own thread: stopping waits for a message that is
    /// going out and for the servers to say goodbye, and the window must not wait for that.
    /// The engine's database connection, and with it the key, closes when it has stopped.
    pub fn stop_in_background(&mut self) {
        let Some(handle) = self.handle.take() else { return };
        let stopper = std::thread::Builder::new().name("engine-stop".into()).spawn(move || drop(handle));
        if let Err(e) = stopper {
            tracing::warn!(error = %e, "could not start a thread to stop the engine; stopping it here");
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
