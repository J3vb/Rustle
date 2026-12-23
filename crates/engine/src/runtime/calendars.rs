//! The engine's calendar and contact work: event writes, sync rounds and web calendars.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rustle_calendar::Answer;
use rustle_domain::{AccountId, CalendarId, OutboxId, Provider};
use rustle_storage::CalendarReply;
use tracing::{info, warn};

use super::{Engine, Event, Skipped};
use crate::EngineError;
use crate::calendar::{AnswerWritten, CALDAV, CalendarSnapshot, QueuedReply};

impl Engine {
    /// Per-account lock serializing calendar sync against SaveEvent/DeleteEvent/WriteInviteAnswer.
    pub(super) fn calendar_lock(&self, account: AccountId) -> Arc<tokio::sync::Mutex<()>> {
        self.calendar_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(account)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Tell the UI, then sync the calendar so it holds the server's copy.
    pub(super) async fn after_event_write(&self, result: Result<AccountId, EngineError>, deleted: bool, request: u64) {
        match result {
            Ok(account) => {
                let _ = self.events.send(Event::EventSaved { account, deleted, request }).await;
                // Closing: the change is saved; reading the calendar again waits for the next start.
                if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                if let Some(ev) = self.sync_calendars(account).await {
                    let _ = self.events.send(ev).await;
                }
            }
            Err(e) => {
                let needs_sign_in = e.needs_sign_in();
                warn!(error = %e, needs_sign_in, "event change failed");
                let failure = Event::EventFailed { error: e.to_string(), needs_sign_in, request };
                let _ = self.events.send(failure).await;
            }
        }
    }

    /// Contacts sync after calendars, at most every half hour.
    pub(super) async fn sync_contacts(&self, account: AccountId) -> Option<Event> {
        let acc = self.cfg.store.get_account(account).ok()?;
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        match crate::contacts::sync_contacts_at(
            &self.cfg.store,
            self.cfg.backend.as_ref(),
            self.cfg.credentials.as_ref(),
            &acc,
            now,
        )
        .await
        {
            Ok(Some(report)) => {
                self.tell_skipped(account, Skipped::Contacts, report.unreadable).await;
                Some(Event::ContactsSynced { account, changed: report.fetched + report.removed > 0 })
            }
            Ok(None) => None,
            Err(e) => {
                let needs_sign_in = e.needs_sign_in();
                warn!(%account, error = %e, needs_sign_in, "contact sync failed");
                Some(Event::ContactsFailed { account, error: e.to_string(), needs_sign_in })
            }
        }
    }

    /// Calendars sync right after mail, on the same schedule.
    pub(super) async fn sync_calendars(&self, account: AccountId) -> Option<Event> {
        let lock = self.calendar_lock(account);
        let _guard = lock.lock().await;
        self.sync_calendars_locked(account).await
    }

    async fn sync_calendars_locked(&self, account: AccountId) -> Option<Event> {
        let acc = self.cfg.store.get_account(account).ok()?;
        match crate::calendar::sync_calendar_snapshot(
            &self.cfg.store,
            self.cfg.backend.as_ref(),
            self.cfg.credentials.as_ref(),
            &acc,
        )
        .await
        {
            Ok(Some(snapshot)) => {
                let declines = self.retry_calendar_declines(account, &snapshot).await;
                let web = self.refresh_web_calendars(account).await.changed;
                let report = snapshot.report;
                self.tell_skipped(account, Skipped::Events, report.unreadable).await;
                if report.failed > 0 {
                    let error =
                        format!("Could not sync {} of {} calendars. Will retry.", report.failed, report.calendars);
                    Some(Event::CalendarFailed { account, error, needs_sign_in: false })
                } else if report.discovery_failed {
                    let error = "Could not refresh the calendar list. Will retry.".into();
                    Some(Event::CalendarFailed { account, error, needs_sign_in: false })
                } else {
                    Some(Event::CalendarSynced { account, changed: report.changed() || declines || web })
                }
            }
            // Also after a try that failed: the app then looks at what has stopped updating.
            Ok(None) => {
                self.refresh_web_calendars(account).await.tried.then_some(Event::WebCalendarsChanged { account })
            }
            Err(e) => {
                let needs_sign_in = e.needs_sign_in();
                warn!(%account, error = %e, needs_sign_in, "calendar sync failed");
                self.refresh_web_calendars(account).await;
                Some(Event::CalendarFailed { account, error: e.to_string(), needs_sign_in })
            }
        }
    }

    async fn tell_skipped(&self, account: AccountId, what: Skipped, count: usize) {
        if count > 0 {
            let _ = self.events.send(Event::ItemsSkipped { account, what, count }).await;
        }
    }

    /// Download the account's web calendars that are due.
    pub(super) async fn refresh_web_calendars(&self, account: AccountId) -> crate::webcal::Refreshed {
        let now = chrono::Utc::now().timestamp();
        let done = crate::webcal::refresh(&self.cfg.store, self.cfg.backend.as_ref(), account, now).await;
        let done = done.unwrap_or_else(|e| {
            warn!(%account, error = %e, "web calendars not refreshed");
            Default::default()
        });
        for (calendar, count) in &done.left_out {
            self.tell_skipped(account, Skipped::FeedEvents { calendar: calendar.clone() }, *count).await;
        }
        done
    }

    /// Subscribe to a web calendar (`Command::SubscribeCalendar`; runs in the background).
    pub(super) async fn subscribe_web_calendar(self: Arc<Self>, account: AccountId, url: String, request: u64) {
        let now = chrono::Utc::now().timestamp();
        let ev = match crate::webcal::subscribe(&self.cfg.store, self.cfg.backend.as_ref(), account, &url, now).await {
            Ok((_, name, left_out)) => {
                self.tell_skipped(account, Skipped::FeedEvents { calendar: name.clone() }, left_out).await;
                Event::WebCalendarAdded { account, name, request }
            }
            Err(e) => {
                warn!(%account, error = %e, "web calendar not added");
                Event::WebCalendarFailed { error: e.to_string(), request: Some(request) }
            }
        };
        let _ = self.events.send(ev).await;
    }

    /// Remove a web calendar; server calendars are refused (`Command::RemoveWebCalendar`).
    pub(super) async fn remove_web_calendar(&self, calendar: CalendarId) {
        let store = &self.cfg.store;
        let ev = match store.calendar(calendar).and_then(|c| Ok((c, store.remove_web_calendar(calendar)?))) {
            Ok((Some(cal), true)) => {
                info!(calendar = calendar.0, "web calendar removed");
                Event::WebCalendarsChanged { account: cal.account_id }
            }
            Ok(_) => Event::WebCalendarFailed { error: "only web calendars can be removed here".into(), request: None },
            Err(e) => {
                warn!(error = %e, "web calendar not removed");
                Event::WebCalendarFailed { error: e.to_string(), request: None }
            }
        };
        let _ = self.events.send(ev).await;
    }

    async fn queue_reply(
        &self,
        account: AccountId,
        invite: &str,
        answer: rustle_calendar::Answer,
        mut draft: rustle_domain::OutgoingDraft,
    ) -> Result<OutboxId, EngineError> {
        let request = rustle_calendar::read_invite(invite)
            .filter(|i| i.method == rustle_calendar::Method::Request)
            .ok_or_else(|| EngineError::Invalid("not a meeting invitation".into()))?;
        if draft.attachments_from.is_some() || !draft.files.is_empty() || !draft.saved_attachments.is_empty() {
            return Err(EngineError::Invalid("unexpected attachment for a meeting reply".into()));
        }
        self.check_sender(account, &draft)?;
        let primary = self.cfg.store.get_account(account)?.config.email;
        let sender = draft.from.as_ref().map_or(primary, |a| a.email.clone());
        draft.message_id = Some(rustle_protocol::smtp::message_id_for(&sender));
        self.pool.check_outgoing(account, &draft).await?;
        let choice = rustle_storage::InviteAnswer {
            sequence: request.event.sequence,
            answer: answer.as_str().into(),
            answered_at: chrono::Utc::now().timestamp(),
        };
        let key = rustle_calendar::answer_key(&request.event);
        let calendar = Some((invite, sender.as_str()));
        self.cfg.store.queue_invite_reply(account, &draft, &key, &choice, calendar)?.ok_or_else(|| {
            EngineError::Invalid("another reply is being sent or you already answered a newer invitation".into())
        })
    }

    /// The attachment-free validation and transaction are local. Finish them in command
    /// order, before accepting another answer or shutting down.
    pub(super) async fn queue_invite_answer(
        &self,
        account: AccountId,
        invite: String,
        answer: rustle_calendar::Answer,
        draft: rustle_domain::OutgoingDraft,
    ) {
        match self.queue_reply(account, &invite, answer, draft).await {
            Ok(id) => {
                let _ = self.events.send(Event::SendQueued { account, id }).await;
                self.outbox_wake.notify_one();
            }
            Err(e) => {
                warn!(%account, error = %e, "invitation reply refused before queueing");
                let ev = Event::SendFailed { account, error: e.to_string(), kept: super::Kept::No };
                let _ = self.events.send(ev).await;
            }
        }
    }

    /// Called only after SMTP acceptance, including accepted replies recovered on startup.
    pub(super) async fn write_invite_answer(self: Arc<Self>, id: OutboxId) {
        let cfg = &self.cfg;
        let job = match cfg.store.calendar_reply(id) {
            Ok(Some(job)) => job,
            // Already completed, superseded or sent by a version without deferred writes.
            Ok(None) => return,
            Err(e) => {
                let failure = Event::InviteAnswerNotWritten { error: e.to_string(), needs_sign_in: false };
                let _ = self.events.send(failure).await;
                return;
            }
        };
        let account = job.account;
        let lock = self.calendar_lock(account);
        let guard = lock.lock().await;
        if Answer::from_name(&job.answer) == Some(Answer::Decline) {
            if let Some(written) = self.settle_decline(id, job, None).await {
                drop(guard);
                let _ = self.events.send(Event::InviteAnswerWritten { account, written }).await;
                if written == AnswerWritten::Updated
                    && !self.stopping.load(std::sync::atomic::Ordering::SeqCst)
                    && let Some(ev) = self.sync_calendars(account).await
                {
                    let _ = self.events.send(ev).await;
                }
            }
            return;
        }
        let result = if job.started {
            Err(EngineError::Invalid("Rustle closed during the calendar update. Check your calendar.".into()))
        } else if let Some(answer) = Answer::from_name(&job.answer) {
            self.apply_calendar_reply(id, &job, answer, None).await
        } else {
            Err(EngineError::Invalid("Unknown invitation answer".into()))
        };
        let superseded = !self.finish_calendar_reply(id);
        match result {
            Ok(_) if superseded => {}
            Ok(written) => {
                drop(guard);
                let _ = self.events.send(Event::InviteAnswerWritten { account, written }).await;
                // Closing: the answer is saved; reading the calendar again waits for the next start.
                if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                if matches!(written, crate::calendar::AnswerWritten::Updated | crate::calendar::AnswerWritten::Added)
                    && let Some(ev) = self.sync_calendars(account).await
                {
                    let _ = self.events.send(ev).await;
                }
            }
            Err(e) => {
                self.invite_not_written(account, &e).await;
                // A failed PUT may already have reached the server. Refresh under the lock
                // even if SMTP has yet to confirm a replacement, so it sees the saved meeting.
                if let Some(ev) = self.sync_calendars_locked(account).await {
                    let _ = self.events.send(ev).await;
                }
            }
        }
    }

    async fn apply_calendar_reply(
        &self,
        id: OutboxId,
        job: &CalendarReply,
        answer: Answer,
        partial_snapshot: Option<&CalendarSnapshot>,
    ) -> Result<AnswerWritten, EngineError> {
        let cfg = &self.cfg;
        let reply = QueuedReply {
            id,
            key: job.key.clone(),
            sender: job.sender.clone(),
            recovering: job.started,
            partial_snapshot,
        };
        crate::calendar::write_invite_answer_as(
            &cfg.store,
            cfg.backend.as_ref(),
            cfg.credentials.as_ref(),
            job.account,
            &job.invite,
            answer,
            Some(&reply),
        )
        .await
    }

    fn finish_calendar_reply(&self, id: OutboxId) -> bool {
        self.cfg.store.finish_calendar_reply(id).unwrap_or_else(|e| {
            warn!(error = %e, "could not retire calendar reply");
            true
        })
    }

    async fn invite_not_written(&self, account: AccountId, error: &EngineError) {
        let needs_sign_in = error.needs_sign_in();
        warn!(%account, %error, needs_sign_in, "invitation answer not written into the calendar");
        let _ = self.events.send(Event::InviteAnswerNotWritten { error: error.to_string(), needs_sign_in }).await;
    }

    /// The account lock is held. A fresh read of the target calendar is enough
    /// for a conditional write. Absence can only be confirmed account-wide.
    async fn settle_decline(
        &self,
        id: OutboxId,
        job: CalendarReply,
        fresh: Option<&CalendarSnapshot>,
    ) -> Option<AnswerWritten> {
        let cfg = &self.cfg;
        if self.answered_again(&job) {
            info!(account = %job.account, "calendar decline dropped: the meeting got a later answer");
            self.finish_calendar_reply(id);
            return None;
        }
        let retry = || EngineError::Server("Could not check the calendar. Will retry the decline.".into());
        let result = async {
            let checked;
            let snapshot = match fresh {
                Some(snapshot) => snapshot,
                None => {
                    let acc = cfg.store.get_account(job.account)?;
                    if matches!(acc.config.provider, Provider::Microsoft | Provider::Gmail) {
                        return Ok(Some(AnswerWritten::Skipped));
                    }
                    checked = crate::calendar::sync_calendar_snapshot(
                        &cfg.store,
                        cfg.backend.as_ref(),
                        cfg.credentials.as_ref(),
                        &acc,
                    )
                    .await?;
                    match &checked {
                        Some(snapshot) => snapshot,
                        None if cfg.store.dav_endpoint(job.account, CALDAV)?.and_then(|e| e.url).is_none()
                            && cfg.store.list_calendars(job.account)?.iter().all(|c| c.web) =>
                        {
                            return Ok(Some(AnswerWritten::Skipped));
                        }
                        None => return Err(retry()),
                    }
                }
            };
            let partial = (!snapshot.report.all_read()).then_some(snapshot);
            match self.apply_calendar_reply(id, &job, Answer::Decline, partial).await? {
                // A matching meeting may only be visible once the remaining calendars recover.
                AnswerWritten::NotMatching if partial.is_some() && fresh.is_some() => Ok(None),
                AnswerWritten::NotMatching if partial.is_some() => Err(retry()),
                written => Ok(Some(written)),
            }
        }
        .await;
        // A retry runs with every calendar sync. It must end some day, and it
        // must not repeat the message the first failure already showed.
        let retrying = fresh.is_some();
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let waited_a_week = retrying && now - job.answered_at >= crate::calendar::INCOMPLETE_HOLD_SECS;
        match result {
            Ok(Some(written)) => self.finish_calendar_reply(id).then_some(written),
            Ok(None) if waited_a_week => {
                warn!(account = %job.account, "calendar decline given up: the calendars stayed incomplete for a week");
                self.finish_calendar_reply(id);
                None
            }
            Ok(None) => None,
            // No retry makes a read-only calendar writable.
            Err(error) if waited_a_week || is_read_only(&error) => {
                warn!(account = %job.account, %error, "calendar decline given up");
                self.finish_calendar_reply(id);
                if !retrying {
                    self.invite_not_written(job.account, &error).await;
                }
                None
            }
            Err(error) => {
                // Keep this confirmed choice through outages and restarts so
                // a later calendar sync can retry it.
                if let Err(e) = cfg.store.start_calendar_reply(job.account, &job.key, id) {
                    warn!(error = %e, "could not mark the calendar decline for retry");
                }
                if retrying {
                    warn!(account = %job.account, %error, "calendar decline not written yet; will retry");
                } else {
                    self.invite_not_written(job.account, &error).await;
                }
                None
            }
        }
    }

    /// Up to 0.3.2 the key of an answer had no organizer in it, so a later answer to the same
    /// meeting has a row of its own and does not replace such a decline by itself.
    fn answered_again(&self, job: &CalendarReply) -> bool {
        let Some(invite) = rustle_calendar::read_invite(&job.invite) else { return false };
        let Some(alias) = job.key.strip_prefix(&rustle_calendar::old_answer_key(&invite.event)) else { return false };
        let key = format!("{}{alias}", rustle_calendar::answer_key(&invite.event));
        // An answer that is still in the Outbox can be called off.
        matches!(
            self.cfg.store.invite_answer_status(job.account, &key),
            Ok(Some((later, false))) if key != job.key && later.answered_at >= job.answered_at
        )
    }

    async fn retry_calendar_declines(&self, account: AccountId, snapshot: &CalendarSnapshot) -> bool {
        let store = &self.cfg.store;
        let ids = match store.pending_calendar_declines(account) {
            Ok(ids) => ids,
            Err(e) => {
                warn!(error = %e, "could not read calendar declines waiting to retry");
                return false;
            }
        };
        let mut changed = false;
        for id in ids {
            if let Ok(Some(job)) = store.calendar_reply(id)
                && let Some(written) = self.settle_decline(id, job, Some(snapshot)).await
            {
                changed |= written == AnswerWritten::Updated;
                let _ = self.events.send(Event::InviteAnswerWritten { account, written }).await;
            }
        }
        changed
    }
}

/// Outlook calendars have no cheap "anything changed?" mark, so each look downloads
/// every event of 545 days. The timed sync does that at most this often; a change
/// made in Rustle still reads the calendar at once.
const OUTLOOK_CALENDAR_EVERY: Duration = Duration::from_secs(30 * 60);

/// Should this mail sync also read the account's calendars? CalDAV servers say
/// cheaply whether anything changed, so they are always asked.
pub(super) fn outlook_calendar_due(outlook: bool, last: Option<Instant>, now: Instant) -> bool {
    !outlook || last.is_none_or(|t| now.saturating_duration_since(t) >= OUTLOOK_CALENDAR_EVERY)
}

/// The server refused the change because the calendar cannot be changed at all.
fn is_read_only(error: &EngineError) -> bool {
    matches!(error, EngineError::Server(text) if text.contains(rustle_protocol::caldav::READ_ONLY))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speed: Outlook calendars were downloaded in full (545 days) every 5 minutes.
    #[test]
    fn outlook_calendars_are_read_at_most_every_half_hour() {
        let start = Instant::now();
        let minutes = |m: u64| start + Duration::from_secs(m * 60);
        assert!(outlook_calendar_due(true, None, start), "the first sync reads them");
        assert!(!outlook_calendar_due(true, Some(start), minutes(5)));
        assert!(!outlook_calendar_due(true, Some(start), minutes(29)));
        assert!(outlook_calendar_due(true, Some(start), minutes(30)));
        assert!(outlook_calendar_due(false, Some(start), minutes(5)), "CalDAV is cheap to ask");
    }
}
