//! Writing mail: a new message, a reply or a forward, keeping it as a draft, sending it
//! and taking it back. The text rules are those of the desktop (`rustle_protocol::compose`).

use std::sync::PoisonError;
use std::time::{SystemTime, UNIX_EPOCH};

use rustle_domain::{
    AccountId, Address, DraftContent, DraftId, MessageId, OutboxId, OutboxState, OutgoingAttachment, OutgoingDraft,
};
use rustle_engine::Command;
use rustle_protocol::compose::{self, ComposeKind};
use rustle_protocol::mime::{all_attachments, mime_for_name, parse_body, thread_info};
use rustle_protocol::rich::{Spans, to_html, wants_html, with_addresses};
use rustle_protocol::smtp::{draft_token, parse_recipient};
use serde::{Deserialize, Serialize};
use tracing::{info, instrument, warn};

use crate::CoreError;
use crate::mailbox::{Mailbox, closed};
use crate::styled::{self, StyledPart};
use crate::types::Person;

/// The longest a sent mail may wait to be taken back.
pub(crate) const MAX_UNDO_SECONDS: u32 = 30;
/// Most mail servers take no more than this.
const MAX_FILES: u64 = 25 * 1_048_576;

#[derive(Clone, Copy, uniffi::Enum)]
pub enum Answer {
    Reply,
    ReplyAll,
    Forward,
}

#[derive(Clone, uniffi::Record)]
pub struct Quote {
    pub from: String,
    pub text: String,
}

#[derive(Clone, uniffi::Record)]
pub struct DraftFile {
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// A file on the phone that still has to be taken in; `None` when the core has it.
    pub path: Option<String>,
}

#[derive(Clone, uniffi::Record)]
pub struct Draft {
    pub id: Option<i64>,
    pub account: i64,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    pub bcc: Vec<Person>,
    pub subject: String,
    pub text: String,
    /// The bold, italic, underlined and linked parts of `text`.
    pub styled: Vec<StyledPart>,
    pub quote: Option<Quote>,
    pub files: Vec<DraftFile>,
    /// For the core alone: what the screens get here they hand back unchanged.
    pub origin: Option<String>,
}

/// What a draft carries that the screens do not show.
#[derive(Default, Serialize, Deserialize)]
struct Origin {
    content: DraftContent,
    /// The account `content.from` is an address of.
    account: i64,
    /// A draft written elsewhere that this one takes the place of.
    replaces: Option<i64>,
}

impl Origin {
    fn of(draft: &Draft) -> Result<Self, CoreError> {
        match &draft.origin {
            Some(text) => serde_json::from_str(text).map_err(|_| CoreError::new("This draft cannot be read.")),
            None => Ok(Self::default()),
        }
    }

    fn pack(content: &DraftContent, account: AccountId, replaces: Option<i64>) -> Option<String> {
        let hidden = DraftContent {
            to: String::new(),
            cc: String::new(),
            bcc: String::new(),
            subject: String::new(),
            body: String::new(),
            tail: String::new(),
            marks: Vec::new(),
            links: Vec::new(),
            saved_attachments: Vec::new(),
            ..content.clone()
        };
        serde_json::to_string(&Self { content: hidden, account: account.0, replaces }).ok()
    }
}

fn person(entry: &str, own: &[String]) -> Person {
    let (name, address) = match entry.trim().rsplit_once('<') {
        Some((name, rest)) if rest.ends_with('>') => {
            let name = name.trim().trim_matches('"').replace("\\\\", "\\");
            ((!name.is_empty()).then_some(name), rest.trim_end_matches('>').trim().to_string())
        }
        _ => (None, entry.trim().to_string()),
    };
    let is_me = own.iter().any(|o| o.eq_ignore_ascii_case(&address));
    Person { name, address, is_me }
}

fn people(line: &str, own: &[String]) -> Vec<Person> {
    compose::split_recipients(line).iter().map(|e| person(e, own)).collect()
}

fn line(people: &[Person]) -> String {
    let entry = |p: &Person| compose::fmt(&Address { name: p.name.clone(), email: p.address.trim().to_string() });
    people.iter().filter(|p| !p.address.trim().is_empty()).map(entry).collect::<Vec<_>>().join(", ")
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn outgoing(content: &DraftContent, to: Vec<String>, cc: Vec<String>, bcc: Vec<String>) -> OutgoingDraft {
    let spans = Spans::from_saved(&content.marks, &content.body);
    let links = styled::links(content);
    OutgoingDraft {
        to,
        cc,
        bcc,
        subject: content.subject.trim().to_string(),
        body: with_addresses(&content.body, &links),
        html: wants_html(&content.body, &spans, &links).then(|| to_html(&content.body, &spans, &links)),
        in_reply_to: content.in_reply_to.clone(),
        references: content.references.clone(),
        replying_to: content.replying_to,
        saved_attachments: content.saved_attachments.clone(),
        from: content.from.clone(),
        ..Default::default()
    }
}

/// Everything that has to be right before a mail may leave.
fn to_send(content: &DraftContent) -> Result<OutgoingDraft, CoreError> {
    let [to, cc, bcc] = [&content.to, &content.cc, &content.bcc].map(|l| compose::split_recipients(l));
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err(CoreError::new("Add at least one recipient."));
    }
    if let Some(bad) = to.iter().chain(&cc).chain(&bcc).find(|e| !compose::is_address(e)) {
        return Err(CoreError::new(format!("\"{bad}\" is not an email address.")));
    }
    Ok(outgoing(content, to, cc, bcc))
}

/// The copy for the server's Drafts folder: half-typed addresses are left out.
fn to_server(content: &DraftContent) -> OutgoingDraft {
    let usable = |text: &str| {
        let ok = |e: &String| compose::is_address(e) && parse_recipient(e).is_ok();
        compose::split_recipients(text).into_iter().filter(ok).collect()
    };
    outgoing(content, usable(&content.to), usable(&content.cc), usable(&content.bcc))
}

fn upload_command(id: DraftId, content: &DraftContent, revision: Option<String>) -> Option<Command> {
    let (account, token) = (content.server_account?, content.server_token.clone()?);
    let mut copy = to_server(content);
    copy.upload_revision = revision;
    info!(draft = id.0, %account, "draft goes to the server's Drafts folder");
    Some(Command::SaveDraftOnServer { account, draft: Box::new(copy), token })
}

impl Mailbox {
    /// The account's own address first, then its aliases.
    fn own_addresses(&self, account: AccountId) -> Result<Vec<Address>, CoreError> {
        let own = self.store.get_account(account)?.config;
        let mut all = vec![Address { name: None, email: own.email }];
        all.extend(self.store.aliases(account)?);
        Ok(all)
    }

    fn emails(&self, account: AccountId) -> Result<Vec<String>, CoreError> {
        Ok(self.own_addresses(account)?.into_iter().map(|a| a.email).collect())
    }

    fn signature_text(&self, account: AccountId) -> Result<String, CoreError> {
        Ok(compose::signature_block(&self.store.signature(account)?))
    }

    async fn raw_mail(&self, message: MessageId) -> Result<Vec<u8>, CoreError> {
        if self.store.get_body(message)?.is_none() {
            let answer = self.events.wait_for_body(message);
            self.send(Command::FetchBody(message))?;
            answer.await.map_err(|_| closed())?.map_err(CoreError::new)?;
        }
        self.store.get_body(message)?.ok_or_else(|| CoreError::new("This mail is no longer there."))
    }

    fn draft_of(&self, id: DraftId) -> Result<Draft, CoreError> {
        let saved = self.store.get_draft(id)?.ok_or_else(|| CoreError::new("This draft is no longer there."))?;
        let content = saved.content;
        let own = self.emails(saved.account)?;
        let parts = self.store.draft_attachments(&content.saved_attachments)?;
        let quote_text = content.tail.trim_start();
        let (text, quote) = match content.body.strip_suffix(&content.tail) {
            Some(text) if !quote_text.is_empty() => {
                let from = String::new();
                (text.to_string(), Some(Quote { from, text: quote_text.to_string() }))
            }
            _ => (content.body.clone(), None),
        };
        Ok(Draft {
            id: Some(id.0),
            account: saved.account.0,
            to: people(&content.to, &own),
            cc: people(&content.cc, &own),
            bcc: people(&content.bcc, &own),
            subject: content.subject.clone(),
            styled: styled::parts(&content, text.len()),
            text,
            quote,
            files: parts
                .into_iter()
                .map(|p| DraftFile { name: p.filename, mime: p.mime, size: p.data.len() as u64, path: None })
                .collect(),
            origin: Origin::pack(&content, saved.account, None),
        })
    }

    /// The bytes of every file of the draft: newly picked ones are read, the others come
    /// from the last save or from the mail that is forwarded.
    fn files_of(&self, draft: &Draft, base: &DraftContent) -> Result<Vec<OutgoingAttachment>, CoreError> {
        if draft.files.is_empty() {
            return Ok(Vec::new());
        }
        let mut kept = self.store.draft_attachments(&base.saved_attachments)?;
        if let Some(source) = base.attachments_from {
            let raw = self.store.get_body(source)?;
            let raw = raw.ok_or_else(|| CoreError::new("The forwarded mail is no longer there."))?;
            kept.extend(all_attachments(&raw));
        }
        let mut total = 0;
        let mut parts = Vec::with_capacity(draft.files.len());
        for file in &draft.files {
            let part = match &file.path {
                Some(path) => {
                    let unreadable = |_| CoreError::new(format!("{} could not be read.", file.name));
                    if std::fs::metadata(path).map_err(unreadable)?.len() > MAX_FILES {
                        return Err(CoreError::new(format!("{} is larger than 25 MB.", file.name)));
                    }
                    let mime =
                        if file.mime.is_empty() { mime_for_name(&file.name).to_string() } else { file.mime.clone() };
                    let data = std::fs::read(path).map_err(unreadable)?;
                    OutgoingAttachment { filename: file.name.clone(), mime, data }
                }
                None => {
                    let same = |p: &OutgoingAttachment| p.filename == file.name && p.data.len() as u64 == file.size;
                    let at = kept.iter().position(same).ok_or_else(|| {
                        CoreError::new(format!("{} is no longer there. Remove it and attach it again.", file.name))
                    })?;
                    kept.remove(at)
                }
            };
            total += part.data.len() as u64;
            parts.push(part);
        }
        if total > MAX_FILES {
            return Err(CoreError::new("The attachments are more than 25 MB together."));
        }
        Ok(parts)
    }

    /// Store the draft with its files. With `upload`, it also gets the mark under which
    /// its copy goes to the server.
    fn keep(&self, draft: &Draft, upload: bool) -> Result<(DraftId, DraftContent, Option<String>), CoreError> {
        let origin = Origin::of(draft)?;
        let account = AccountId(draft.account);
        let id = draft.id.map(DraftId);
        // What was stored last knows more than what the screen still holds.
        let stored = match id {
            Some(id) => self.store.get_draft(id)?.map(|d| d.content),
            None => None,
        };
        // An alias belongs to one account: after another one was picked under From it does not count.
        let from = origin.content.from.clone().filter(|_| origin.account == account.0);
        let mut content = stored.unwrap_or(origin.content);
        content.from = from;
        let parts = self.files_of(draft, &content)?;
        let tail = draft.quote.as_ref().map(|q| format!("\n\n{}", q.text)).unwrap_or_default();
        content.to = line(&draft.to);
        content.cc = line(&draft.cc);
        content.bcc = line(&draft.bcc);
        content.subject = draft.subject.clone();
        content.body = format!("{}{tail}", draft.text);
        styled::keep(&draft.text, &draft.styled, &mut content);
        content.tail = tail;
        let revision = upload.then(draft_token);
        // The copy moves along when another account was picked under From.
        let mut left = None;
        if upload {
            let token = content.server_token.get_or_insert_with(draft_token).clone();
            let old = content.server_account.replace(account).filter(|old| *old != account);
            left = old.map(|account| Command::DeleteDraftOnServer { account, token });
        }
        let (id, content) = self.store.save_draft_with_parts(id, account, content, &parts, revision.as_deref())?;
        if let Some(command) = left {
            self.send(command)?;
        }
        if draft.id.is_none()
            && let Some(old) = origin.replaces
        {
            self.send(Command::Delete(vec![MessageId(old)]))?;
        }
        Ok((id, content, revision))
    }

    fn upload(&self, id: DraftId, content: &DraftContent, revision: Option<String>) -> Result<(), CoreError> {
        match upload_command(id, content, revision) {
            Some(command) => self.send(command),
            None => Ok(()),
        }
    }

    /// Mark a draft that just came out of the outbox, and give the command that puts it
    /// on the server. Without that it would be on this phone only, where no screen lists it.
    fn marked_again(&self, id: DraftId) -> Result<Option<Command>, CoreError> {
        let Some(saved) = self.store.get_draft(id)? else { return Ok(None) };
        let mut content = saved.content;
        content.server_token = Some(draft_token());
        content.server_account = Some(saved.account);
        let revision = Some(draft_token());
        self.store.save_draft_with_revision(Some(id), saved.account, &content, revision.as_deref())?;
        Ok(upload_command(id, &content, revision))
    }

    fn forget_server_copy(&self, content: &DraftContent, account: AccountId) -> Result<(), CoreError> {
        let Some(token) = content.server_token.clone() else { return Ok(()) };
        let account = content.server_account.unwrap_or(account);
        self.send(Command::DeleteDraftOnServer { account, token })
    }

    fn back_to_draft(&self, id: OutboxId) -> Result<Option<DraftId>, CoreError> {
        Ok(self.store.outbox_to_draft(id, |item| {
            let mut content = item.source.clone().unwrap_or_default();
            content.send_at = None;
            content
        })?)
    }

    /// The phone has no Outbox screen, so mail that cannot go out returns to Drafts.
    /// While closing it stays in the outbox: the next start does this.
    pub(crate) fn bring_back_stopped(&self) -> Result<(), CoreError> {
        for item in self.store.outbox_list()? {
            if !matches!(item.state, OutboxState::Stopped | OutboxState::SignIn) {
                continue;
            }
            // Held until the upload is in the engine's queue, so closing cannot come between.
            let engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(handle) = engine.as_ref() else { return Ok(()) };
            let Some(id) = self.back_to_draft(item.id)? else { continue };
            warn!(outbox = item.id.0, draft = id.0, "unsent mail is a draft again");
            if let Some(command) = self.marked_again(id)?
                && !handle.offer(command)
            {
                warn!(draft = id.0, "the engine did not take the draft upload");
            }
            drop(engine);
            let why = item.last_error.unwrap_or_else(|| "Rustle closed while sending".into());
            self.events.failed(format!("Not sent: {why}. It is back in Drafts; check Sent before sending again."));
        }
        Ok(())
    }

    fn start(&self, account: AccountId, content: DraftContent, replaces: Option<i64>) -> Result<Draft, CoreError> {
        let own = self.emails(account)?;
        let quote_text = content.tail.trim_start();
        let quote = (!quote_text.is_empty()).then(|| Quote { from: String::new(), text: quote_text.to_string() });
        Ok(Draft {
            id: None,
            account: account.0,
            to: people(&content.to, &own),
            cc: people(&content.cc, &own),
            bcc: people(&content.bcc, &own),
            subject: content.subject.clone(),
            text: content.body.clone(),
            styled: styled::parts(&content, content.body.len()),
            quote,
            files: Vec::new(),
            origin: Origin::pack(&content, account, replaces),
        })
    }
}

#[uniffi::export]
impl Mailbox {
    /// An empty mail from `account`, or from the first one, with its signature.
    pub fn new_draft(&self, account: Option<i64>) -> Result<Draft, CoreError> {
        let account = match account {
            Some(id) => AccountId(id),
            None => {
                let first = self.store.list_accounts()?.first().map(|a| a.id);
                first.ok_or_else(|| CoreError::new("Add an account first."))?
            }
        };
        let content = DraftContent { kind: "new".into(), body: self.signature_text(account)?, ..Default::default() };
        self.start(account, content, None)
    }

    #[instrument(skip(self, how))]
    pub async fn answer(&self, mail: i64, how: Answer) -> Result<Draft, CoreError> {
        let message = MessageId(mail);
        let summary = self.store.message_summary(message)?;
        let summary = summary.ok_or_else(|| CoreError::new("This mail is no longer there."))?;
        let account = self.store.folder(summary.folder_id)?.account_id;
        let raw = self.raw_mail(message).await?;
        let files = match how {
            Answer::Forward => all_attachments(&raw),
            Answer::Reply | Answer::ReplyAll => Vec::new(),
        };
        let (kind, word) = match how {
            Answer::Reply => (ComposeKind::Reply, "reply"),
            Answer::ReplyAll => (ComposeKind::ReplyAll, "reply_all"),
            Answer::Forward => (ComposeKind::Forward, "forward"),
        };
        let thread = thread_info(&raw);
        let own = self.own_addresses(account)?;
        let mine: Vec<&str> = own.iter().map(|a| a.email.as_str()).collect();
        let names = files.iter().map(|f| f.filename.clone()).collect();
        let seed = compose::seed(kind, Some(&summary), &parse_body(&raw).text, &thread, names, &mine);
        // Mail to an alias is answered from that alias.
        let got = |alias: &&Address| {
            let email = alias.email.to_lowercase();
            summary.from.as_ref().is_some_and(|f| f.email.to_lowercase() == email)
                || summary.to.iter().any(|a| a.email.to_lowercase() == email)
                || thread.cc.iter().any(|c| compose::email_of(c) == email)
        };
        let from = own.iter().skip(1).find(got).cloned();
        let content = DraftContent {
            kind: word.into(),
            to: seed.to,
            cc: seed.cc,
            subject: seed.subject,
            body: self.signature_text(account)?,
            tail: seed.body,
            in_reply_to: seed.in_reply_to,
            references: seed.references,
            replying_to: seed.replying_to,
            attachments_from: seed.attachments_from,
            from,
            ..Default::default()
        };
        let mut draft = self.start(account, content, None)?;
        if let Some(quote) = &mut draft.quote {
            quote.from = summary.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default();
        }
        draft.files = files
            .into_iter()
            .map(|f| DraftFile { name: f.filename, mime: f.mime, size: f.data.len() as u64, path: None })
            .collect();
        Ok(draft)
    }

    /// Go on with a mail of the Drafts folder.
    #[instrument(skip(self))]
    pub async fn open_draft(&self, mail: i64) -> Result<Draft, CoreError> {
        let message = MessageId(mail);
        let summary = self.store.message_summary(message)?;
        let summary = summary.ok_or_else(|| CoreError::new("This mail is no longer there."))?;
        let account = self.store.folder(summary.folder_id)?.account_id;
        let raw = self.raw_mail(message).await?;
        let thread = thread_info(&raw);
        let token = thread
            .message_id
            .as_deref()
            .and_then(|id| id.trim_start_matches('<').trim_end_matches('>').strip_suffix("@rustle.invalid"));
        if let Some(token) = token {
            let ours = |d: &rustle_domain::SavedDraft| d.content.server_token.as_deref() == Some(token);
            if let Some(saved) = self.store.list_drafts()?.into_iter().find(ours) {
                return self.draft_of(saved.id);
            }
        }
        let files = all_attachments(&raw);
        let own = self.own_addresses(account)?;
        let from = summary
            .from
            .as_ref()
            .and_then(|from| own.iter().skip(1).find(|alias| alias.email.eq_ignore_ascii_case(&from.email)).cloned());
        let content = DraftContent {
            kind: "new".into(),
            from,
            in_reply_to: thread.in_reply_to.clone(),
            references: thread.references.clone(),
            to: summary.to.iter().map(compose::fmt).collect::<Vec<_>>().join(", "),
            cc: thread.cc.join(", "),
            bcc: compose::bcc_of(&raw).iter().map(compose::fmt).collect::<Vec<_>>().join(", "),
            subject: summary.subject.clone(),
            body: parse_body(&raw).text,
            attachments_from: (!files.is_empty()).then_some(message),
            ..Default::default()
        };
        let mut draft = self.start(account, content, Some(mail))?;
        draft.files = files
            .into_iter()
            .map(|f| DraftFile { name: f.filename, mime: f.mime, size: f.data.len() as u64, path: None })
            .collect();
        Ok(draft)
    }

    /// Send `draft` from `account` instead: the signature changes along.
    pub fn change_from(&self, draft: Draft, account: i64) -> Result<Draft, CoreError> {
        let old = self.store.signature(AccountId(draft.account))?;
        let new = self.store.signature(AccountId(account))?;
        let text = compose::swap_signature(&draft.text, "", &old, &new);
        let styled = styled::moved(&draft.styled, &draft.text, &text);
        Ok(Draft { account, text, styled, ..draft })
    }

    /// A draft written elsewhere was thrown away before it was ever saved here: the
    /// mail it stands for goes to Trash.
    pub fn throw_away_original(&self, draft: Draft) -> Result<(), CoreError> {
        if draft.id.is_none()
            && let Some(mail) = Origin::of(&draft)?.replaces
        {
            info!(mail, "draft from elsewhere thrown away");
            self.send(Command::Delete(vec![MessageId(mail)]))?;
        }
        Ok(())
    }

    /// Keep it in Drafts, here and on the server. The picked files are taken in before
    /// this returns.
    #[instrument(skip_all, fields(account = draft.account))]
    pub fn save_draft(&self, draft: Draft) -> Result<i64, CoreError> {
        let (id, content, revision) = self.keep(&draft, true)?;
        self.upload(id, &content, revision)?;
        Ok(id.0)
    }

    /// The mail speaks of an attachment and has none. Its signature and the quoted mail do not count.
    pub fn forgets_file(&self, draft: Draft) -> Result<bool, CoreError> {
        if !draft.files.is_empty() {
            return Ok(false);
        }
        let signature = self.store.signature(AccountId(draft.account))?;
        let own = compose::swap_signature(&draft.text, "", &signature, "");
        let forgets = compose::mentions_attachment(&draft.subject, &own, "");
        info!(forgets, "looked for a forgotten attachment");
        Ok(forgets)
    }

    pub fn delete_draft(&self, id: i64) -> Result<(), CoreError> {
        let id = DraftId(id);
        let Some(saved) = self.store.get_draft(id)? else { return Ok(()) };
        self.store.delete_draft(id)?;
        self.forget_server_copy(&saved.content, saved.account)?;
        self.events.changed();
        Ok(())
    }

    /// Put it in the outbox, where it waits `undo_seconds` (0: not at all).
    /// Gives the number for `take_back`.
    #[instrument(skip_all, fields(account = draft.account, undo_seconds))]
    pub async fn send_draft(&self, draft: Draft, undo_seconds: u32) -> Result<i64, CoreError> {
        // One at a time: the engine's answer does not say which mail it is about.
        let _one = self.sending.lock().await;
        // Say what is wrong before anything is stored.
        let typed =
            DraftContent { to: line(&draft.to), cc: line(&draft.cc), bcc: line(&draft.bcc), ..Default::default() };
        to_send(&typed)?;
        let account = AccountId(draft.account);
        let (id, content, _) = self.keep(&draft, false)?;
        let mut mail = to_send(&content)?;
        let wait = i64::from(undo_seconds.min(MAX_UNDO_SECONDS)) * 1000;
        mail.send_at = (wait > 0).then(|| now_ms() + wait);
        mail.undo_delay = wait > 0;
        mail.local_draft = Some(id);
        let answer = self.events.wait_for_send();
        self.send(Command::Send { account, draft: mail, source: Some(Box::new(content.clone())) })?;
        let queued = answer.await.map_err(|_| closed())?.map_err(CoreError::new)?;
        self.store.delete_draft(id)?;
        self.forget_server_copy(&content, account)?;
        self.events.changed();
        Ok(queued)
    }

    /// `None` when it is already on its way.
    pub fn take_back(&self, sent: i64) -> Result<Option<Draft>, CoreError> {
        // Converted while closing, the draft could not be put on the server any more.
        self.with_engine(|_| ())?;
        let Some(id) = self.back_to_draft(OutboxId(sent))? else { return Ok(None) };
        if let Some(command) = self.marked_again(id)?
            && let Err(e) = self.send(command)
        {
            warn!(draft = id.0, error = %e, "the draft stays on this phone for now");
        }
        info!(outbox = sent, draft = id.0, "mail taken back");
        self.events.changed();
        self.draft_of(id).map(Some)
    }
}
