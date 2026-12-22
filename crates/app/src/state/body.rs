//! The open mail: fetching its body, read marks, pictures and the paperclip.

use super::*;

/// The open mail's safe HTML page, its picture addresses, and pre-extracted link texts.
pub(super) struct OriginalMail {
    pub(super) html: std::sync::Arc<str>,
    pub(super) pictures: Vec<String>,
    pub(super) links: HashMap<String, Vec<String>>,
}

/// Keep the header separately from the rows. A newly read mail may leave the
/// unread results, but only in the same folder and with the same filters.
pub(super) struct AutoRead {
    mail: MessageSummary,
    folder: Option<FolderId>,
    all_inboxes: bool,
    quick: rustle_storage::QuickFilter,
    search: Option<String>,
    place: SearchPlace,
}

impl MailState {
    /// What the reading pane displays. Row actions always use the selection instead.
    pub fn reading(&self) -> Option<&MessageSummary> {
        if !self.marked.is_empty() {
            return None;
        }
        self.selected().or_else(|| {
            let mail = &self.auto_read.as_ref()?.mail;
            (mail.flags.seen && matches!(&self.body, BodyView::Ready(id, _) if *id == mail.id)).then_some(mail)
        })
    }

    pub(super) fn keep_reading(&mut self) -> bool {
        let Some(open) = &self.auto_read else { return false };
        if !self.marked.is_empty()
            || self.selected_folder != open.folder
            || self.all_inboxes != open.all_inboxes
            || self.quick != open.quick
            || self.search != open.search
            || self.search_place != open.place
            || !matches!(&self.body, BodyView::Ready(id, _) if *id == open.mail.id)
        {
            return false;
        }
        let Ok(Some(mail)) = self.store.message_summary(open.mail.id) else { return false };
        let keep = mail.folder_id == open.mail.folder_id
            && mail.uid == open.mail.uid
            && mail.flags.seen
            && !self.is_held(&mail)
            && self.store.snoozed().is_ok_and(|all| !all.iter().any(|(m, _)| m.id == mail.id));
        if keep {
            self.read_later = None;
            if let Some(open) = &mut self.auto_read {
                open.mail = mail;
            }
        }
        keep
    }

    /// Drop any open body and its unpacked pictures/HTML so buffers don't stay resident.
    pub(super) fn clear_body(&mut self) {
        self.body = BodyView::Nothing;
        self.auto_read = None;
        self.read_later = None;
        self.pictures.clear();
        self.sent_pictures.clear();
        self.original = None;
        self.original_refused = false;
        self.sender_unconfirmed = false;
        self.pictures_blocked = false;
    }

    /// Show the selected message: from the local cache if we have it, otherwise
    /// ask the engine to download it. An unread message is put in `read_later`.
    /// Returns the commands to send to the engine.
    pub fn open_selected(&mut self) -> Vec<Command> {
        let Some(ix) = self.selected_message.filter(|_| self.marked.is_empty()) else {
            // Row shortcuts can get here with no selection after the unread filter drops the row.
            if !self.keep_reading() {
                self.clear_body();
            }
            return Vec::new();
        };
        let (id, seen) = {
            let m = &self.messages[ix];
            (m.id, m.flags.seen)
        };
        let mut cmds = Vec::new();
        let already_shown = matches!(&self.body, BodyView::Ready(b, _) | BodyView::Loading(b) if *b == id);
        if !already_shown {
            self.auto_read = None;
            self.left_unread = None;
            if self.show_cached(id) {
                cmds.extend(self.load_pictures(false));
            } else {
                self.sent_pictures.clear();
                self.body = BodyView::Loading(id);
                cmds.push(Command::FetchBody(id));
            }
        }
        self.read_later = (!seen).then_some(id);
        self.remember_pending_read();
        cmds
    }

    /// The user clicked "Download" on an available update.
    pub fn download_update(&mut self) -> Vec<Command> {
        let Update::Available(v) = &self.update else { return Vec::new() };
        info!(version = %v, "update download requested");
        let version = v.clone();
        self.update = Update::Downloading(version.clone());
        vec![Command::DownloadUpdate(version)]
    }

    /// The user clicked "Check for updates". One look at a time.
    pub fn check_update(&mut self) -> Vec<Command> {
        if self.update_check.checking {
            return Vec::new();
        }
        info!("update check requested");
        self.update_check.checking = true;
        self.update_check.error = None;
        vec![Command::CheckUpdate]
    }

    /// The update card in the corner, if it shows: the version and whether it is ready.
    /// Later hides it until the download is ready (then it asks for the restart once more).
    pub fn update_card(&self) -> Option<(String, bool)> {
        let key = match &self.update {
            Update::None => return None,
            Update::Available(v) | Update::Downloading(v) => (v.clone(), false),
            Update::Ready { version, .. } => (version.clone(), true),
        };
        (self.update_check.card_closed.as_ref() != Some(&key)).then_some(key)
    }

    /// Later on the update card.
    pub fn close_update_card(&mut self) {
        if let Some(key) = self.update_card() {
            info!(version = %key.0, ready = key.1, "update card closed for later");
            self.update_check.card_closed = Some(key);
        }
    }

    /// Mark the message read if it is still the open one and still unread.
    pub fn mark_read_if_still_open(&mut self, id: MessageId) -> Vec<Command> {
        let Some(ix) = self.selected_message.filter(|ix| self.messages.get(*ix).is_some_and(|m| m.id == id)) else {
            return Vec::new();
        };
        if !matches!(&self.body, BodyView::Ready(open, _) if *open == id) || self.selection_len() != 1 {
            return Vec::new();
        }
        if self.read_later == Some(id) {
            self.read_later = None;
        }
        if self.messages[ix].flags.seen || self.left_unread == Some(id) {
            return Vec::new();
        }
        self.set_seen_locally(id, true);
        self.remember_auto_read();
        vec![Command::SetFlags { message: id, change: FlagChange { seen: Some(true), ..Default::default() } }]
    }

    /// A refresh can see another window's read in the store before FlagsUpdated arrives.
    /// Record the filters while the unread row is still present. Only keep_reading can
    /// promote this header after the row leaves the list.
    pub(super) fn remember_pending_read(&mut self) {
        if let Some(id) = self.read_later
            && self.left_unread != Some(id)
            && self.selected().is_some_and(|m| m.id == id && !m.flags.seen)
        {
            self.remember_auto_read();
        }
    }

    fn remember_auto_read(&mut self) {
        let Some(mail) = self.selected() else { return };
        let unread_only = match &self.search {
            Some(q) => rustle_storage::SearchQuery::parse(q).is_some_and(|query| query.unread == Some(true)),
            None => self.quick.unread && !self.quick_pending,
        };
        self.auto_read = unread_only.then(|| AutoRead {
            mail: mail.clone(),
            folder: self.selected_folder,
            all_inboxes: self.all_inboxes,
            quick: self.quick.clone(),
            search: self.search.clone(),
            place: self.search_place,
        });
    }

    /// Mark these read without opening them (a button on a new-mail notice).
    pub fn mark_read(&mut self, ids: &[MessageId]) -> Vec<Command> {
        if ids.is_empty() {
            return Vec::new();
        }
        for id in ids {
            self.set_seen_locally(*id, true);
        }
        info!(count = ids.len(), "marked read from a notice");
        vec![Command::SetFlagsMany {
            messages: ids.to_vec(),
            change: FlagChange { seen: Some(true), ..Default::default() },
        }]
    }

    /// Try again after a failed download.
    pub fn retry_body(&mut self) -> Vec<Command> {
        if let BodyView::Failed(id, _) = self.body {
            self.body = BodyView::Loading(id);
            return vec![Command::FetchBody(id)];
        }
        Vec::new()
    }

    /// Commands produced while handling engine events, to be sent by the view.
    pub fn take_pending(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.pending)
    }

    /// The user asked to see the web pictures of the open message.
    pub fn show_blocked_pictures(&mut self) -> Vec<Command> {
        self.load_pictures(true)
    }

    /// The sender of the open message, when "always show pictures from this sender"
    /// can be offered: pictures are waiting and the mail is not in Junk.
    pub fn blocked_pictures_sender(&self) -> Option<String> {
        let BodyView::Ready(id, _) = &self.body else { return None };
        let m = self.reading().filter(|m| m.id == *id)?;
        if !self.pictures_blocked || self.in_junk(m) {
            return None;
        }
        m.from.as_ref().map(|a| a.email.clone()).filter(|e| !e.is_empty())
    }

    /// Show the pictures of the open message, and from now on of all mail from its sender.
    pub fn always_show_pictures_from_sender(&mut self) -> Vec<Command> {
        if let Some(email) = self.blocked_pictures_sender() {
            match self.store.allow_pictures_from(&email) {
                Ok(()) => info!("sender added to the always-show-pictures list"),
                Err(e) => error!(error = %e, "could not remember the sender"),
            }
        }
        self.load_pictures(true)
    }

    /// Change the "ask before loading web pictures" setting; the open message follows.
    pub fn set_ask_before_web_pictures(&mut self, ask: bool) -> Vec<Command> {
        if self.ask_before_web_pictures == ask {
            return Vec::new();
        }
        self.ask_before_web_pictures = ask;
        self.load_pictures(false)
    }

    /// The open mail's own HTML as a safe page, once the mail is on screen.
    pub fn original_page(&self) -> Option<(MessageId, &std::sync::Arc<str>)> {
        let BodyView::Ready(id, _) = &self.body else { return None };
        self.original.as_ref().map(|o| (*id, &o.html))
    }

    /// The open mail has a page of its own that was refused as unsafe.
    pub fn original_refused(&self, id: MessageId) -> bool {
        self.original_refused && matches!(&self.body, BodyView::Ready(of, _) if *of == id)
    }

    /// The pictures the open mail's page shows, as the mail names them.
    pub fn page_picture_names(&self) -> &[String] {
        match (&self.body, &self.original) {
            (BodyView::Ready(..), Some(o)) => &o.pictures,
            _ => &[],
        }
    }

    /// The visible link texts for `url` in the open mail's HTML page, pre-extracted once on open.
    pub fn original_link_texts(&self, url: &str) -> &[String] {
        let (BodyView::Ready(..), Some(o)) = (&self.body, &self.original) else { return &[] };
        let Some(key) = rustle_protocol::original::normalized_link_key(url) else { return &[] };
        o.links.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The original look goes on or off: its page can show pictures the text view leaves out.
    pub fn set_page_pictures(&mut self, on: bool) -> Vec<Command> {
        if self.page_pictures == on {
            return Vec::new();
        }
        self.page_pictures = on;
        self.load_pictures(false)
    }

    /// Apply Junk restrictions to the body on screen, even after its row disappears.
    /// If its header or folder is missing, skip automatic previews.
    pub(crate) fn reading_in_junk(&self, id: MessageId) -> bool {
        self.reading().filter(|m| m.id == id).is_none_or(|m| self.in_junk(m))
    }

    pub(crate) fn in_junk(&self, m: &MessageSummary) -> bool {
        self.folder(m.folder_id).is_none_or(|f| f.role == Some(FolderRole::Junk))
    }

    /// The header-only guess can be wrong; once the mail is downloaded we know for sure.
    pub(super) fn correct_paperclip(&mut self, id: MessageId, body: &MessageBody) {
        let has = !body.attachments.is_empty();
        let Some(m) = self.messages.iter_mut().find(|m| m.id == id) else { return };
        if m.has_attachments == has {
            return;
        }
        m.has_attachments = has;
        if let Err(e) = self.store.set_has_attachments(id, has) {
            error!(error = %e, "could not store the paperclip mark");
        }
    }

    /// Gather the pictures of the open message: those sent with it, and web ones
    /// already downloaded. Returns a command to download the missing web ones.
    pub(super) fn load_pictures(&mut self, allow_web: bool) -> Vec<Command> {
        let BodyView::Ready(id, body) = &self.body else {
            self.pictures.clear();
            return Vec::new();
        };
        let id = *id;
        // "Always show pictures from this sender" trusts the From line, which a forger can
        // write too: not when the receiving server could not confirm who sent it.
        let sender_unconfirmed = self.sender_unconfirmed
            || body.scam.iter().any(|s| matches!(s, rustle_domain::ScamSign::SenderNotVerified { .. }));
        let mut seen_srcs = HashSet::new();
        let mut srcs = Vec::new();
        for src in body.lines.iter().filter_map(|l| l.image.as_ref().map(|i| &i.src)) {
            if seen_srcs.insert(src.clone()) {
                srcs.push(src.clone());
            }
        }
        if self.page_pictures
            && let Some(o) = &self.original
        {
            for name in &o.pictures {
                if seen_srcs.insert(name.clone()) {
                    srcs.push(name.clone());
                }
            }
        }
        if srcs.is_empty() && self.sent_pictures.is_empty() {
            self.pictures.clear();
            self.pictures_blocked = false;
            return Vec::new();
        }
        if allow_web {
            self.pictures_unblocked = Some(id);
        }
        let web_allowed = self.pictures_unblocked == Some(id) || {
            // The unread filter can drop a mail while it stays open. Check its current
            // folder and sender together before allowing another web request.
            let listed = self.messages.iter().find(|m| m.id == id);
            let stored = if listed.is_none() { self.store.message_summary(id).ok().flatten() } else { None };
            let m = listed.or(stored.as_ref());
            let in_junk = m.is_none_or(|mail| self.in_junk(mail));
            let trusted = || {
                !sender_unconfirmed
                    && m.and_then(|m| m.from.as_ref())
                        .is_some_and(|a| self.store.pictures_allowed_from(&a.email).unwrap_or(false))
            };
            !in_junk && (!self.ask_before_web_pictures || trusted())
        };
        // Pictures from the mail itself (and previews of attached ones) were unpacked on opening.
        let mut pictures = self.sent_pictures.clone();
        let mut missing = Vec::new();
        let mut blocked = false;
        for src in srcs {
            if pictures.contains_key(&src) {
                continue;
            }
            let found = if src.starts_with("cid:") {
                None
            } else {
                match self.store.web_image(&src) {
                    // Already downloaded once: showing it again contacts nobody.
                    Ok(Some((mime, data))) if !data.is_empty() => Some((mime, data)),
                    Ok(Some(_)) => None,
                    Ok(None) if !web_allowed => {
                        blocked = true;
                        None
                    }
                    Ok(None) => {
                        missing.push(src.clone());
                        None
                    }
                    Err(e) => {
                        error!(error = %e, "could not read stored picture");
                        None
                    }
                }
            };
            if let Some((mime, data)) = found {
                // The same bytes keep their Arc: the view keeps their virus check
                // and decoded image instead of doing both again.
                let picture = match self.pictures.get(&src) {
                    Some(old) if old.mime == mime && *old.data == data => old.clone(),
                    _ => Picture { mime, data: std::sync::Arc::new(data) },
                };
                pictures.insert(src, picture);
            }
        }
        self.pictures = pictures;
        self.pictures_blocked = blocked;
        if missing.is_empty() {
            Vec::new()
        } else {
            debug!(count = missing.len(), "asking for web pictures");
            vec![Command::FetchImages { message: id, urls: missing }]
        }
    }

    /// Show message `id` from the local cache. The stored mail is read and unpacked
    /// once: its text, and the pictures inside it. False when it is not downloaded.
    pub(super) fn show_cached(&mut self, id: MessageId) -> bool {
        let raw = match self.store.get_body(id) {
            Ok(Some(raw)) => raw,
            Ok(None) => return false,
            Err(e) => {
                error!(error = %e, "could not read cached body");
                return false;
            }
        };
        let started = std::time::Instant::now();
        let opened = rustle_protocol::mime::open_mail(&raw, MAX_PREVIEW_BYTES);
        debug!(
            bytes = raw.len(),
            lines = opened.body.lines.len(),
            ms = started.elapsed().as_millis() as u64,
            "message unpacked"
        );
        let picture = |mime: String, data: Vec<u8>| Picture { mime, data: std::sync::Arc::new(data) };
        self.sent_pictures = opened
            .inline
            .into_iter()
            .map(|(src, mime, data)| (src, picture(mime, data)))
            .chain(opened.attached.into_iter().map(|(index, mime, data)| (attachment_key(index), picture(mime, data))))
            .collect();
        self.original_refused = opened.original.as_ref().is_some_and(|page| page.refused);
        self.original = opened.original.filter(|page| !page.refused).map(|page| OriginalMail {
            html: page.html.into(),
            pictures: page.pictures,
            links: page.links,
        });
        self.sender_unconfirmed = opened.sender_unconfirmed;
        self.correct_paperclip(id, &opened.body);
        self.body = BodyView::Ready(id, opened.body);
        true
    }
}
