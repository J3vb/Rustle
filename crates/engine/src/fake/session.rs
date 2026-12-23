//! In-memory IMAP session implementation for [`super::FakeBackend`].

use super::*;
use rustle_protocol::IdleEnd;

pub(super) struct FakeSession {
    pub(super) state: Arc<Mutex<State>>,
    pub(super) selected: Option<String>,
    pub(super) generation: u32,
}

async fn pause(gate: Option<CommandGate>) {
    if let Some((arrived, resume)) = gate {
        let _ = arrived.send(());
        let _ = resume.await;
    }
}

impl FakeSession {
    async fn wait_if_held(&self) {
        let gate = self.state.lock().unwrap().held_moves.clone();
        if let Some(gate) = gate {
            gate.acquire().await.expect("the gate is never closed").forget();
        }
    }

    fn apply_move(&self, uids: &[u32], dest: &str, copied: &mut Vec<(u32, u32)>) -> Result<(), EngineError> {
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let mut st = self.state.lock().unwrap();
        if st.no_move && st.no_uidplus {
            return Err(EngineError::Server("moving mail safely requires MOVE or UIDPLUS".into()));
        }
        if let Some((subject, from)) = st.arrives_on_failed_move.take() {
            super::insert_mail(&mut st, "INBOX", &subject, &from, 900, super::plain_mail(&subject, &from));
            return Err(st.failure("simulated move failure"));
        }
        if st.fail_actions || st.refuse_moves_from.as_ref() == Some(&path) {
            return Err(st.failure("simulated move failure"));
        }
        if !st.folders.contains_key(dest) {
            return Err(EngineError::Server(format!("no folder {dest}")));
        }
        let arrival = st.arrives_after_copy.take();
        let lost = std::mem::take(&mut st.lose_copy_answer);
        let copy_only = lost || arrival.is_some();
        let uidplus = !st.no_uidplus && !lost;
        let partial = uids.len() > 1 && std::mem::take(&mut st.refuse_after_first_uid);
        let uids = if partial { &uids[..1] } else { uids };
        let mut moving = Vec::new();
        {
            let src = st.folders.get_mut(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
            for uid in uids {
                if copy_only {
                    if let Some(m) = src.messages.get(uid) {
                        moving.push((m.clone(), src.raw.get(uid).cloned()));
                    }
                } else if let Some(m) = src.messages.remove(uid) {
                    moving.push((m, src.raw.remove(uid)));
                }
            }
        }
        let dst = st.folders.get_mut(dest).expect("checked above");
        for (mut m, raw) in moving {
            m.uid = dst.next_uid;
            dst.next_uid += 1;
            if uidplus {
                copied.push((dst.uid_validity, m.uid));
            }
            if let Some(raw) = raw {
                dst.raw.insert(m.uid, raw);
            }
            dst.messages.insert(m.uid, m);
        }
        if partial {
            return Err(st.failure("NO could not move every message"));
        }
        if let Some((subject, from)) = arrival {
            super::insert_mail(&mut st, "INBOX", &subject, &from, 900, super::plain_mail(&subject, &from));
            return Err(rustle_protocol::ProtocolError::Copied("STORE refused".into()).into());
        }
        if copy_only {
            return Err(EngineError::Lost("COPY answer lost".into()));
        }
        Ok(())
    }

    fn with_selected<T>(&self, f: impl FnOnce(&FakeFolder) -> T) -> Result<T, EngineError> {
        let st = self.state.lock().unwrap();
        let path = self.selected.as_ref().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let folder = st.folders.get(path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        Ok(f(folder))
    }
}

#[async_trait]
impl MailSession for FakeSession {
    async fn list_folders(&mut self) -> Result<Vec<RemoteFolder>, EngineError> {
        let st = self.state.lock().unwrap();
        Ok(st
            .folders
            .iter()
            .map(|(path, f)| RemoteFolder {
                path: path.clone(),
                delimiter: Some("/".into()),
                role: f.role,
                selectable: !f.noselect,
                special_use: f.role.is_some(),
            })
            .collect())
    }

    async fn examine(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        let later = self.state.lock().unwrap().before_examine.take();
        if let Some(Later(f)) = later {
            f();
        }
        let slow = self.state.lock().unwrap().slow_open;
        if let Some(takes) = slow {
            tokio::time::sleep(takes).await;
        }
        let mut st = self.state.lock().unwrap();
        st.examined.push(path.to_string());
        if st.generation != self.generation && st.half_alive {
            return Err(EngineError::NotUnderstood("BAD User is authenticated but not connected".into()));
        }
        if st.generation != self.generation {
            return Err(if st.quiet_death {
                EngineError::Server("simulated broken line".into())
            } else {
                EngineError::Lost("connection closed by server".into())
            });
        }
        if let Some((_, left)) = st.lose_on.iter_mut().find(|(on, left)| on == path && *left > 0) {
            *left -= 1;
            // This connection is gone for good, as a real one would be.
            self.generation = u32::MAX;
            return Err(EngineError::Lost("simulated: connection cut off".into()));
        }
        if st.half_read.as_deref() == Some(path) {
            st.half_read = None;
            return Err(EngineError::Lost("simulated: answer could not be read".into()));
        }
        if st.fail_folder.as_deref() == Some(path) {
            return Err(st.failure(&format!("simulated failure on {path}")));
        }
        let f = st.folders.get(path).ok_or_else(|| EngineError::Server(format!("no folder {path}")))?;
        let (counted, looks) = if st.account_wide_modseq {
            (String::new(), st.folders.values().fold(0u64, |all, f| all.rotate_left(7) ^ fingerprint(f)))
        } else {
            (path.to_string(), fingerprint(f))
        };
        let f = f.clone();
        let fingerprint = match st.modseq_of.get(&counted) {
            Some((seen, modseq)) if *seen == looks => *modseq,
            _ => {
                st.modseq_clock += 1;
                let now = st.modseq_clock;
                st.modseq_of.insert(counted, (looks, now));
                now
            }
        };
        let status = RemoteFolderStatus {
            uid_validity: f.uid_validity,
            uid_next: Some(f.next_uid),
            exists: f.messages.len() as u32,
            highest_modseq: (!st.no_modseq).then_some(fingerprint),
        };
        let flags_now = f.messages.iter().map(|(uid, m)| (*uid, m.flags)).collect();
        st.flags_at.insert((path.to_string(), fingerprint), flags_now);
        drop(st);
        self.selected = Some(path.to_string());
        Ok(status)
    }

    async fn all_uids(&mut self) -> Result<Vec<u32>, EngineError> {
        self.state.lock().unwrap().uid_lists += 1;
        let uids = self.with_selected(|f| f.messages.keys().copied().collect());
        let later = self.state.lock().unwrap().after_uid_list.take();
        if let Some(Later(f)) = later {
            f();
        }
        uids
    }

    async fn search_uids(&mut self, key: &str) -> Result<Vec<u32>, EngineError> {
        self.state.lock().unwrap().searches += 1;
        // A mail carrying one header with one value, like a draft's own Message-ID.
        if let Some((name, value)) = key.strip_prefix("HEADER ").and_then(|k| k.split_once(' ')) {
            let line = format!("{name}: {}\r\n", value.trim_matches('"'));
            return self.with_selected(|f| {
                let has = |raw: &Vec<u8>| String::from_utf8_lossy(raw).contains(&line);
                f.raw.iter().filter(|(_, raw)| has(raw)).map(|(u, _)| *u).collect()
            });
        }
        let wanted: fn(&Flags) -> bool = match key {
            "UNSEEN" => |f| !f.seen,
            "FLAGGED" => |f| f.flagged,
            other if other == rustle_domain::any_tag_search() => {
                if let Some(answer) = self.state.lock().unwrap().tag_search_fails {
                    return Err(answer());
                }
                |f| f.tags != 0
            }
            other => return Err(EngineError::Server(format!("fake server: unknown search {other}"))),
        };
        self.with_selected(|f| f.messages.iter().filter(|(_, m)| wanted(&m.flags)).map(|(u, _)| *u).collect())
    }

    async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<MessageHeaders>, EngineError> {
        {
            let mut st = self.state.lock().unwrap();
            if st.refuse_headers_for.is_some_and(|uid| uids.contains(&uid)) {
                st.refuse_headers_for = None;
                return Err(EngineError::Server("header query refused".into()));
            }
            st.headers_fetched += uids.len() as u32;
        }
        self.with_selected(|f| uids.iter().filter_map(|u| f.messages.get(u).cloned()).collect())
    }

    async fn fetch_flags(&mut self, uids: &[u32]) -> Result<Vec<(u32, Flags)>, EngineError> {
        if std::mem::take(&mut self.state.lock().unwrap().refuse_flags) {
            return Err(EngineError::Server("flag query refused".into()));
        }
        self.state.lock().unwrap().flag_fetches += 1;
        self.with_selected(|f| uids.iter().filter_map(|u| f.messages.get(u).map(|m| (*u, m.flags))).collect())
    }

    async fn fetch_flags_changed_since(&mut self, modseq: u64) -> Result<Vec<(u32, Flags)>, EngineError> {
        let slow = self.state.lock().unwrap().slow_changed_since;
        if let Some(takes) = slow {
            tokio::time::sleep(takes).await;
        }
        let mut st = self.state.lock().unwrap();
        st.changed_since_asks += 1;
        if st.no_changed_since {
            return Err(EngineError::Server("fake server: BAD unknown modifier CHANGEDSINCE".into()));
        }
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let then =
            st.flags_at.get(&(path.clone(), modseq)).cloned().ok_or_else(|| {
                EngineError::Server(format!("fake server: never reported counter {modseq} for {path}"))
            })?;
        let folder = st.folders.get(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        Ok(folder
            .messages
            .iter()
            .filter(|(uid, m)| then.get(uid) != Some(&m.flags))
            .map(|(uid, m)| (*uid, m.flags))
            .collect())
    }

    async fn select(&mut self, path: &str) -> Result<RemoteFolderStatus, EngineError> {
        let status = self.examine(path).await?;
        let gate = self.state.lock().unwrap().held_select.take();
        pause(gate).await;
        Ok(status)
    }

    async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, EngineError> {
        {
            let mut st = self.state.lock().unwrap();
            if st.fail_actions {
                return Err(st.failure("simulated fetch failure"));
            }
            st.raw_fetches += 1;
        }
        self.with_selected(|f| f.raw.get(&uid).cloned())
    }

    async fn tags_kept(&mut self) -> Result<u16, EngineError> {
        Ok(if self.state.lock().unwrap().no_keywords { 0 } else { rustle_domain::ALL_TAGS })
    }

    async fn store_flags(&mut self, uids: &[u32], add: &[&str], remove: &[&str]) -> Result<(), EngineError> {
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let mut st = self.state.lock().unwrap();
        if st.stores_before_lost == Some(0) {
            st.stores_before_lost = None;
            st.lose_on.push((path, 1));
            return Err(EngineError::Lost("simulated STORE connection loss".into()));
        }
        if let Some(left) = st.stores_before_lost.as_mut() {
            *left -= 1;
        }
        if st.fail_actions || st.stores_before_failing == Some(0) {
            return Err(st.failure("simulated store failure"));
        }
        if let Some(left) = st.stores_before_failing.as_mut() {
            *left -= 1;
        }
        let no_keywords = st.no_keywords;
        if no_keywords {
            st.keyword_stores += add.iter().chain(remove).filter(|n| !n.starts_with('\\')).count() as u32;
        }
        let f = st.folders.get_mut(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        for uid in uids {
            if let Some(m) = f.messages.get_mut(uid) {
                let mut names: Vec<&str> = Vec::new();
                let cur = m.flags;
                let tags = cur.tag_list().map(|(_, tag)| (true, tag.name));
                for (on, name) in [
                    (cur.seen, "\\Seen"),
                    (cur.flagged, "\\Flagged"),
                    (cur.answered, "\\Answered"),
                    (cur.deleted, "\\Deleted"),
                    (cur.draft, "\\Draft"),
                ]
                .into_iter()
                .chain(tags)
                {
                    if on && !remove.contains(&name) {
                        names.push(name);
                    }
                }
                names.extend(add.iter().copied());
                m.flags = Flags::from_imap(names);
                if no_keywords {
                    m.flags.tags = cur.tags;
                }
            }
        }
        Ok(())
    }

    async fn append(&mut self, path: &str, raw: &[u8], flags: &[&str]) -> Result<(), EngineError> {
        if std::mem::take(&mut self.state.lock().unwrap().stall_append) {
            std::future::pending::<()>().await;
        }
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated append failure"));
        }
        let f = st.folders.get_mut(path).ok_or_else(|| EngineError::Server(format!("no folder {path}")))?;
        let h = rustle_protocol::headers::parse(raw);
        let uid = f.next_uid;
        f.next_uid += 1;
        f.raw.insert(uid, raw.to_vec());
        f.messages.insert(
            uid,
            MessageHeaders {
                uid,
                subject: h.subject,
                from: h.from,
                to: h.to,
                cc: h.cc,
                date: h.date.unwrap_or(0),
                flags: Flags::from_imap(flags.iter().copied()),
                size: raw.len() as u32,
                message_id_header: h.message_id,
                has_attachments: h.has_attachments,
                references: h.references,
            },
        );
        if std::mem::take(&mut st.lose_append_answer) {
            return Err(EngineError::Lost("append answer lost".into()));
        }
        Ok(())
    }

    async fn can_move_messages(&mut self) -> Result<bool, EngineError> {
        let gate = self.state.lock().unwrap().held_capability.take();
        pause(gate).await;
        let st = self.state.lock().unwrap();
        Ok(!st.no_move || !st.no_uidplus)
    }

    async fn move_messages(&mut self, uids: &[u32], dest: &str) -> Result<(), EngineError> {
        if !self.can_move_messages().await? {
            return Err(EngineError::Server("moving mail safely requires MOVE or UIDPLUS".into()));
        }
        self.move_with_uids(uids, dest, &mut Vec::new()).await
    }

    async fn move_with_uids(
        &mut self,
        uids: &[u32],
        dest: &str,
        copied: &mut Vec<(u32, u32)>,
    ) -> Result<(), EngineError> {
        self.wait_if_held().await;
        let result = self.apply_move(uids, dest, copied);
        if result.is_ok() || result.as_ref().is_err_and(|e| e.connection_lost()) {
            let signal = self.state.lock().unwrap().move_applied.take();
            if let Some(signal) = signal {
                let _ = signal.send(());
                std::future::pending::<()>().await;
            }
        }
        result
    }

    async fn move_mapped(&mut self, uids: &[u32], dest: &str) -> Result<Vec<(u32, u32, u32)>, EngineError> {
        let mut copied = Vec::new();
        self.move_with_uids(uids, dest, &mut copied).await?;
        // apply_move assigns UIDs in request order. Simulate a server reporting
        // the individual COPYUID pairs in reverse order.
        if copied.len() != uids.len() {
            return Ok(Vec::new());
        }
        Ok(uids.iter().zip(copied).rev().map(|(&from, (v, to))| (from, v, to)).collect())
    }

    async fn expunge_messages(&mut self, uids: &[u32]) -> Result<(), EngineError> {
        self.wait_if_held().await;
        let path = self.selected.clone().ok_or_else(|| EngineError::Server("no folder selected".into()))?;
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated expunge failure"));
        }
        let f = st.folders.get_mut(&path).ok_or_else(|| EngineError::Server(format!("folder {path} gone")))?;
        for uid in uids {
            f.messages.remove(uid);
            f.raw.remove(uid);
        }
        Ok(())
    }

    async fn create_folder(&mut self, path: &str) -> Result<(), EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.fail_actions {
            return Err(st.failure("simulated folder failure"));
        }
        if st.folders.contains_key(path) {
            return Err(EngineError::Server(format!("folder {path} already exists")));
        }
        let uid_validity = st.folders.len() as u32 + 100;
        st.folders.insert(
            path.into(),
            FakeFolder {
                noselect: false,
                role: None,
                uid_validity,
                next_uid: 1,
                messages: BTreeMap::new(),
                raw: BTreeMap::new(),
            },
        );
        Ok(())
    }

    async fn rename_folder(&mut self, from: &str, to: &str) -> Result<(), EngineError> {
        let mut st = self.state.lock().unwrap();
        st.renames += 1;
        if st.fail_actions || st.refuse_rename {
            return Err(st.failure("simulated folder failure"));
        }
        if !st.folders.contains_key(from) {
            return Err(EngineError::Server(format!("no folder {from}")));
        }
        if self.selected.as_deref() == Some(from) {
            return Err(EngineError::Server(format!("folder {from} is open on this connection")));
        }
        if st.folders.contains_key(to) {
            return Err(EngineError::Server(format!("folder {to} already exists")));
        }
        let inside = format!("{from}/");
        let moving: Vec<String> = st.folders.keys().filter(|p| *p == from || p.starts_with(&inside)).cloned().collect();
        for old in moving {
            let folder = st.folders.remove(&old).expect("listed above");
            st.folders.insert(format!("{to}{}", &old[from.len()..]), folder);
        }
        if let Some(offline) = st.disconnect_after_rename.take() {
            st.lose_on.push((to.to_string(), 1));
            st.unreachable = offline;
        }
        Ok(())
    }

    async fn is_subscribed(&mut self, path: &str) -> Result<bool, EngineError> {
        let mut st = self.state.lock().unwrap();
        if std::mem::take(&mut st.refuse_lsub) {
            return Err(st.failure("LSUB refused"));
        }
        Ok(st.subscriptions.contains(path))
    }

    async fn subscribe_folder(&mut self, path: &str) -> Result<(), EngineError> {
        self.state.lock().unwrap().subscriptions.insert(path.into());
        Ok(())
    }

    async fn unsubscribe_folder(&mut self, path: &str) {
        self.state.lock().unwrap().subscriptions.remove(path);
    }

    async fn delete_folder(&mut self, path: &str) -> Result<(), EngineError> {
        let mut st = self.state.lock().unwrap();
        if st.fail_actions || st.refuse_delete {
            return Err(st.failure("simulated folder failure"));
        }
        if self.selected.as_deref() == Some(path) {
            return Err(EngineError::Server("the selected folder cannot be deleted".into()));
        }
        let inside = format!("{path}/");
        if !st.allow_parent_delete && st.folders.keys().any(|p| p.starts_with(&inside)) {
            return Err(EngineError::Server(format!("folder {path} has subfolders")));
        }
        st.folders.remove(path).map(|_| ()).ok_or_else(|| EngineError::Server(format!("no folder {path}")))?;
        if std::mem::take(&mut st.lose_delete_answer) {
            return Err(EngineError::Lost("simulated: connection cut off before the answer".into()));
        }
        Ok(())
    }

    async fn is_alive(&mut self) -> bool {
        let mut st = self.state.lock().unwrap();
        st.alive_asks += 1;
        st.generation == self.generation || st.half_alive
    }

    async fn can_idle(&mut self) -> Result<bool, EngineError> {
        Ok(!self.state.lock().unwrap().no_idle)
    }

    async fn can_expunge_some(&mut self) -> Result<bool, EngineError> {
        Ok(!self.state.lock().unwrap().no_uidplus)
    }

    async fn noop(&mut self) -> Result<(), EngineError> {
        let st = self.state.lock().unwrap();
        // A stale session still answers, as to "are you there" (both are NOOP on a real line).
        if st.generation != self.generation && !st.half_alive {
            return Err(EngineError::Server("connection closed by server".into()));
        }
        Ok(())
    }

    async fn idle(self: Box<Self>, max: Duration) -> Result<(Box<dyn MailSession>, IdleEnd), EngineError> {
        let before = self.with_selected(|f| (f.uid_validity, fingerprint(f)))?;
        self.state.lock().unwrap().idles += 1;
        if self.state.lock().unwrap().refuse_idle {
            return Err(EngineError::Server("IDLE refused".into()));
        }
        let _waiting = Idling::start(&self.state);
        let give_up = tokio::time::Instant::now() + max;
        loop {
            if self.state.lock().unwrap().generation != self.generation {
                return Err(EngineError::Lost("connection closed by server".into()));
            }
            if self.with_selected(|f| (f.uid_validity, fingerprint(f)))? != before {
                return Ok((self, IdleEnd::Changed));
            }
            if tokio::time::Instant::now() >= give_up {
                return Ok((self, IdleEnd::Quiet));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn logout(self: Box<Self>) {}
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        let mut st = self.state.lock().unwrap();
        st.open_connections = st.open_connections.saturating_sub(1);
    }
}

/// Counts a wait for news as "going on" until it ends, also when its task is stopped halfway.
struct Idling(Arc<Mutex<State>>);

impl Idling {
    fn start(state: &Arc<Mutex<State>>) -> Self {
        state.lock().unwrap().idling += 1;
        Self(state.clone())
    }
}

impl Drop for Idling {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).idling -= 1;
    }
}

/// A real server counts changes. Here a fingerprint of all mail and flags does the same job:
/// it differs whenever anything in the folder differs.
fn fingerprint(f: &FakeFolder) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (uid, m) in &f.messages {
        (uid, m.flags.to_bits()).hash(&mut h);
    }
    h.finish() >> 1
}
