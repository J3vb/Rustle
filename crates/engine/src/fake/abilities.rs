//! Server abilities a test can take away from the fake server.

use super::FakeBackend;

impl FakeBackend {
    /// Behave like a server without IDLE: it never reports new mail by itself.
    pub fn without_idle(&self, off: bool) {
        self.state.lock().unwrap().no_idle = off;
    }

    /// Disable native MOVE. UIDPLUS can still provide COPY and selective expunge.
    pub fn without_move(&self, off: bool) {
        self.state.lock().unwrap().no_move = off;
    }

    /// Behave like a server without UIDPLUS.
    pub fn without_uidplus(&self, off: bool) {
        self.state.lock().unwrap().no_uidplus = off;
    }
}
