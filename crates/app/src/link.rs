//! The view's connection to the engine. Tests swap the real engine for a
//! recorder, because GPUI's test scheduler must not see work from other threads.

use async_channel::Receiver;
use rustle_engine::{Command, EngineHandle, Event};

pub struct EngineLink {
    handle: Option<std::sync::Arc<EngineHandle>>,
    events: Receiver<Event>,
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
            handle: Some(std::sync::Arc::new(handle)),
            events,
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
        #[cfg(test)]
        if let Some(sent) = &self.sent {
            if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            sent.lock().unwrap().push(cmd.clone());
        }
        match &self.handle {
            Some(h) => h.offer(cmd),
            None => true,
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
            #[cfg(test)]
            refuse: self.refuse.clone(),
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
            Self { handle: None, events: rx, sent: Some(sent.clone()), refuse: refuse.clone() },
            Recorder { events: tx, sent, refuse },
        )
    }
}
