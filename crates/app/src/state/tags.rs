//! Colour tags on the selected mail.

use rustle_domain::TAGS;
use rustle_engine::{Command, FlagChange};
use tracing::info;

use super::{MailState, as_set};

impl MailState {
    /// Put tag `ix` on the selected mail, or take it off when all of it has the tag.
    pub fn toggle_tag(&mut self, ix: usize) -> Vec<Command> {
        if ix >= TAGS.len() {
            return Vec::new();
        }
        let ids = self.selection();
        if ids.is_empty() {
            return Vec::new();
        }
        let on = !self.selection_all(|m| m.flags.has_tag(ix));
        let chosen = as_set(&ids);
        for m in self.loaded_mut().filter(|m| chosen.contains(&m.id)) {
            m.flags = m.flags.with_tag(ix, on);
        }
        info!(count = ids.len(), tag = ix + 1, on, "tag change requested");
        let change = FlagChange { tag: Some((ix as u8, on)), ..Default::default() };
        if let [message] = ids[..] {
            vec![Command::SetFlags { message, change }]
        } else {
            vec![Command::SetFlagsMany { messages: ids, change }]
        }
    }
}
