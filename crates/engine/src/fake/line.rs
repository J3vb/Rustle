//! Connection knobs of [`FakeBackend`] (see `fake.rs`): logins that fail, connections
//! that break, and counts of both.

use super::FakeBackend;

impl FakeBackend {
    /// Header fetches leave this mail out, as a server does with a mail it cannot serve.
    pub fn withhold_header(&self, uid: Option<u32>) {
        self.state.lock().unwrap().withheld = uid;
    }

    pub fn reject_login(&self, reject: bool) {
        self.state.lock().unwrap().reject_login = reject;
    }

    /// Logging in fails as with the line down (connections open now keep working).
    pub fn unreachable(&self, down: bool) {
        self.state.lock().unwrap().unreachable = down;
    }

    /// Make connecting crash, to test that a bug in sync can't leave an account stuck.
    pub fn panic_on_connect(&self, panic: bool) {
        self.state.lock().unwrap().panic_on_connect = panic;
    }

    /// Simulate the server closing every open connection (idle timeout).
    pub fn drop_connections(&self) {
        self.state.lock().unwrap().generation += 1;
    }

    /// Like [`Self::drop_connections`], but what fails does not say the connection is gone.
    pub fn drop_connections_quietly(&self) {
        let mut st = self.state.lock().unwrap();
        st.generation += 1;
        st.quiet_death = true;
    }

    /// The sessions open now go stale: they still answer "are you there", and say BAD
    /// to opening a folder. New logins work.
    pub fn sessions_go_stale(&self) {
        let mut st = self.state.lock().unwrap();
        st.generation += 1;
        st.half_alive = true;
    }

    /// The next `times` tries to open this folder lose the connection.
    pub fn lose_connection_on(&self, path: &str, times: u32) {
        self.state.lock().unwrap().lose_on.push((path.to_string(), times));
    }

    /// Connections that were opened and not closed or dropped yet.
    pub fn open_connections(&self) -> u32 {
        self.state.lock().unwrap().open_connections
    }

    /// How often a connection was asked "are you there". Taking the number sets it to zero.
    pub fn take_alive_asks(&self) -> u32 {
        std::mem::take(&mut self.state.lock().unwrap().alive_asks)
    }

    pub fn connect_count(&self) -> u32 {
        self.state.lock().unwrap().connects
    }
}
