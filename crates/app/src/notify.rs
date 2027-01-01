//! "New mail" notices: what they say, and what a click on one does.
//!
//! The operating system shows them (on Windows as a toast, bottom right), so
//! they are seen while Rustle is behind other windows or minimized.

use gpui::{App, Entity, SystemNotification, SystemNotificationAction, Window};
use rustle_domain::{AccountId, NewMail};

use crate::view::MailView;

/// How Windows knows the app (its AppUserModelID) and what it calls it in the notice.
pub const APP_ID: &str = "Rustle.Mail";
pub const APP_NAME: &str = "Rustle";

/// Lines of "sender: subject" shown when several messages arrive together.
const MAX_LINES: usize = 3;
const MAX_SUBJECT: usize = 70;

/// The account portion of the tag. Delivery adds the serial for body clicks.
pub fn tag(account: AccountId) -> String {
    format!("new-mail-{}", account.0)
}

fn shorten(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= MAX_SUBJECT {
        return text;
    }
    let cut: String = text.chars().take(MAX_SUBJECT - 1).collect();
    format!("{}…", cut.trim_end())
}

fn subject_of(mail: &NewMail) -> String {
    let subject = shorten(&mail.subject);
    if subject.is_empty() { "(no subject)".into() } else { subject }
}

fn sender_of(mail: &NewMail) -> String {
    let from = shorten(&mail.from);
    if from.is_empty() { "Unknown sender".into() } else { from }
}

/// The notice for mail that just arrived, oldest first. `account_label` is the
/// account's address; pass it only when there is more than one account.
pub fn notice(account: AccountId, account_label: Option<&str>, mail: &[NewMail]) -> Option<SystemNotification> {
    let (title, mut lines) = match mail {
        [] => return None,
        [one] => (sender_of(one), vec![subject_of(one)]),
        many => {
            // Newest first, like the message list.
            let mut lines: Vec<String> =
                many.iter().rev().take(MAX_LINES).map(|m| format!("{}: {}", sender_of(m), subject_of(m))).collect();
            if many.len() > MAX_LINES {
                lines.push(format!("and {} more", many.len() - MAX_LINES));
            }
            (format!("{} new messages", many.len()), lines)
        }
    };
    if let Some(label) = account_label {
        lines.push(label.to_string());
    }
    Some(SystemNotification {
        tag: tag(account).into(),
        title: title.into(),
        body: body_text(lines.join("\n")),
        actions: Vec::new(),
    })
}

/// A notice's body as the system shows it. Linux desktops may read it as markup (links
/// included), so there it is escaped; Windows takes it as plain text.
pub fn body_text(text: String) -> gpui::SharedString {
    if cfg!(target_os = "linux") {
        return text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").into();
    }
    text.into()
}

/// The notice without sender, subject or account, for when details are hidden.
/// Text goes into the toast through the XML DOM (`SetInnerText`/`SetAttribute` in
/// gpui_platform_windows), so a subject can never add markup or buttons to it.
pub fn private_notice(account: AccountId, count: usize) -> Option<SystemNotification> {
    let title = match count {
        0 => return None,
        1 => "New mail".to_string(),
        n => format!("{n} new messages"),
    };
    Some(SystemNotification {
        tag: tag(account).into(),
        title: title.into(),
        body: "Open Rustle to read it.".into(),
        actions: Vec::new(),
    })
}

/// Button ids on a new-mail notice.
pub const ACTION_READ: &str = "mail-read";
pub const ACTION_DELETE: &str = "mail-delete";

/// "Mark as read" on every new-mail notice; "Delete" only for one mail whose sender and
/// subject are on the notice, so nothing is deleted that the user did not see.
///
/// Windows returns only the tag for a body click. Give it the same serial as the buttons
/// so a delayed click on an old notice cannot open the next message.
pub fn with_buttons(mut notice: SystemNotification, serial: u64, can_delete: bool) -> SystemNotification {
    notice.tag = format!("{}:{serial}", notice.tag).into();
    let button = |action: &str, label: &str| SystemNotificationAction {
        id: format!("{action}:{serial}").into(),
        label: label.to_string().into(),
    };
    notice.actions.push(button(ACTION_READ, "Mark as read"));
    if can_delete {
        notice.actions.push(button(ACTION_DELETE, "Delete"));
    }
    notice
}

/// A pressed button of a new-mail notice: which one, and the serial of its notice.
pub fn mail_button(action: &str) -> Option<(&str, u64)> {
    let (name, serial) = action.split_once(':')?;
    let name = [ACTION_READ, ACTION_DELETE].into_iter().find(|a| *a == name)?;
    Some((name, serial.parse().ok()?))
}

/// Tell the system who we are. Without this Windows shows no notices. Call once at startup.
pub fn identify(cx: &mut App) {
    cx.set_app_identity(APP_ID, APP_NAME);
}

/// A click on a notice brings the window to the front and opens the new mail.
pub fn open_on_click(window: &Window, view: &Entity<MailView>, cx: &mut App) {
    let handle = window.window_handle();
    let view = view.downgrade();
    cx.on_system_notification_response(move |response, cx| {
        let Some(view) = view.upgrade() else { return };
        if view.read(cx).is_locked(cx) {
            tracing::debug!(tag = %response.tag, "ignoring notice click while locked");
            return;
        }
        let action = response.action_id.as_ref().map(|a| a.to_string());
        tracing::info!(tag = %response.tag, button = action.as_deref().unwrap_or("none"), "notice clicked");
        // A button on the notice (snooze, dismiss) is handled where the user is:
        // only a click on the notice itself brings Rustle to the front.
        let to_front = action.is_none();
        if to_front {
            cx.activate(true);
        }
        let result = handle.update(cx, |_, window, cx| {
            if to_front {
                crate::tray::bring_back(window);
            }
            view.update(cx, |v, cx| v.open_from_notice(&response.tag, action.as_deref(), window, cx));
        });
        if let Err(e) = result {
            tracing::debug!(error = %e, "notice clicked, but the window is gone");
        }
    });
}

#[cfg(test)]
mod tests {
    use rustle_domain::{FolderId, MessageId};

    use super::*;

    fn mail(n: i64, from: &str, subject: &str) -> NewMail {
        NewMail { message: MessageId(n), folder: FolderId(1), from: from.into(), subject: subject.into() }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_subject_cannot_add_markup_to_a_linux_notice() {
        let subject = "<a href=\"https://bad.example\">Open & pay</a>";
        let n = notice(AccountId(1), None, &[mail(1, "Anna", subject)]).unwrap();
        assert_eq!(n.body.as_ref(), "&lt;a href=\"https://bad.example\"&gt;Open &amp; pay&lt;/a&gt;");
    }

    #[test]
    fn delete_is_only_offered_when_asked() {
        let n = notice(AccountId(1), None, &[mail(1, "Anna", "Hi")]).unwrap();
        let ids = |n: &SystemNotification| n.actions.iter().map(|a| a.id.to_string()).collect::<Vec<_>>();
        assert_eq!(ids(&with_buttons(n.clone(), 4, false)), ["mail-read:4"]);
        assert_eq!(ids(&with_buttons(n, 5, true)), ["mail-read:5", "mail-delete:5"]);
    }

    #[test]
    fn a_pressed_button_is_read_back_strictly() {
        assert_eq!(mail_button("mail-read:12"), Some((ACTION_READ, 12)));
        assert_eq!(mail_button("mail-delete:3"), Some((ACTION_DELETE, 3)));
        for odd in ["mail-delete", "mail-delete:", "mail-delete:x", "snooze:1", "mail-read:1:2", ""] {
            assert_eq!(mail_button(odd), None, "{odd}");
        }
    }

    #[test]
    fn a_private_notice_names_nobody_and_nothing() {
        let n = private_notice(AccountId(7), 1).unwrap();
        assert_eq!((n.title.as_ref(), n.tag.as_ref()), ("New mail", "new-mail-7"));
        let n = private_notice(AccountId(7), 3).unwrap();
        assert_eq!(n.title.as_ref(), "3 new messages");
        assert!(!n.body.contains('@'));
        assert!(private_notice(AccountId(7), 0).is_none());
    }

    #[test]
    fn one_message_shows_who_and_what() {
        let n = notice(AccountId(7), None, &[mail(1, "Anna", "Lunch on Friday?")]).unwrap();
        assert_eq!((n.title.as_ref(), n.body.as_ref()), ("Anna", "Lunch on Friday?"));
        assert_eq!(n.tag.as_ref(), "new-mail-7");
    }

    #[test]
    fn several_messages_are_counted_and_listed_newest_first() {
        let many: Vec<NewMail> = (1..=5).map(|i| mail(i, &format!("Sender {i}"), &format!("Subject {i}"))).collect();
        let n = notice(AccountId(1), None, &many).unwrap();
        assert_eq!(n.title.as_ref(), "5 new messages");
        assert_eq!(n.body.as_ref(), "Sender 5: Subject 5\nSender 4: Subject 4\nSender 3: Subject 3\nand 2 more");
    }

    #[test]
    fn with_more_than_one_account_the_notice_says_which() {
        let n = notice(AccountId(1), Some("me@example.com"), &[mail(1, "Anna", "Hi")]).unwrap();
        assert_eq!(n.body.as_ref(), "Hi\nme@example.com");
    }

    #[test]
    fn empty_and_overlong_texts_stay_readable() {
        let n = notice(AccountId(1), None, &[mail(1, "", "  ")]).unwrap();
        assert_eq!((n.title.as_ref(), n.body.as_ref()), ("Unknown sender", "(no subject)"));

        let long = "word ".repeat(40);
        let n = notice(AccountId(1), None, &[mail(1, "Anna", &long)]).unwrap();
        assert_eq!(n.body.chars().count(), 70);
        assert!(n.body.ends_with('…'), "{}", n.body);

        let n = notice(AccountId(1), None, &[mail(1, "Anna", "two\r\nlines")]).unwrap();
        assert_eq!(n.body.as_ref(), "two lines");
    }

    #[test]
    fn no_mail_no_notice() {
        assert!(notice(AccountId(1), None, &[]).is_none());
    }
}
