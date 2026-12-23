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

    /// Behave like Exchange: no `\*` in PERMANENTFLAGS, so a keyword is not kept.
    pub fn without_keywords(&self, off: bool) {
        self.state.lock().unwrap().no_keywords = off;
    }

    /// Answer the search for colour tags with this error. Exchange says BAD to any
    /// keyword but its own `$MDNSent`.
    pub fn fail_tag_search(&self, answer: Option<fn() -> crate::EngineError>) {
        self.state.lock().unwrap().tag_search_fails = answer;
    }

    /// How many keywords were sent to a server that does not keep them.
    pub fn keyword_stores(&self) -> u32 {
        self.state.lock().unwrap().keyword_stores
    }

    /// Behave like a server without UIDPLUS.
    pub fn without_uidplus(&self, off: bool) {
        self.state.lock().unwrap().no_uidplus = off;
    }
}
