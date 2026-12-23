//! The key list: `?` shows the keys of the main window with what each one does,
//! read from the key bindings themselves so it never falls behind them.

use gpui::prelude::*;
use gpui::{Context, KeyBinding, OperatingSystem, div, px};

use super::MailView;
use crate::theme::{Theme, scaled};

/// What each action of the main window does, by its name. A test checks that
/// every key of `key_bindings()` has a line here.
pub(super) const WHAT_KEYS_DO: &[(&str, &str)] = &[
    ("SelectNext", "next message"),
    ("SelectPrev", "previous message"),
    ("NextUnread", "next unread message"),
    ("SelectFirst", "first message"),
    ("SelectLast", "last message"),
    ("ExtendDown", "grow the selection down"),
    ("ExtendUp", "grow the selection up"),
    ("SelectAll", "select every message in the list"),
    ("OpenThread", "open the conversation"),
    ("CloseThread", "close the conversation"),
    ("NextFolder", "next folder"),
    ("PrevFolder", "previous folder"),
    ("ToggleRead", "mark read / unread"),
    ("MarkAllRead", "mark the whole folder read"),
    ("ToggleFlag", "flag / unflag"),
    ("NewMessage", "new message"),
    ("Reply", "reply"),
    ("ReplyAll", "reply all"),
    ("Forward", "forward"),
    ("DeleteMessage", "delete (inside Trash: for good, after asking)"),
    ("UndoDelete", "bring back what you just deleted (5 seconds)"),
    ("AnswerDeleteYes", "question before a delete for good: yes, delete"),
    ("AnswerDeleteNo", "question before a delete for good: no, keep it"),
    ("KeepRustleOpen", "question before closing with mail waiting: keep it open"),
    ("KeepAccount", "question before removing an account: keep it"),
    ("ArchiveMessage", "archive"),
    ("OpenMoveMenu", "move to a folder"),
    ("OpenSnoozeMenu", "snooze: hide until later"),
    ("CloseMenu", "close a list or menu"),
    ("CopyText", "copy text from the open message"),
    ("ReadAloud", "read the open mail aloud, or stop reading"),
    ("OpenMailFile", "open a saved mail file (.eml)"),
    ("ViewSource", "show the raw text of the open mail"),
    ("ZoomIn", "make the open mail or big PDF page bigger (also Ctrl + mouse wheel)"),
    ("ZoomOut", "make the open mail or big PDF page smaller"),
    ("ZoomReset", "open mail or big PDF page back to normal size"),
    ("PreviousPage", "big PDF page: the page before"),
    ("NextPage", "big PDF page: the next page"),
    ("ClosePage", "big PDF page: close it"),
    ("Tag1", "colour tag 1 (Urgent) on or off"),
    ("Tag2", "colour tag 2 (Work) on or off"),
    ("Tag3", "colour tag 3 (Personal) on or off"),
    ("Tag4", "colour tag 4 (ToDo) on or off"),
    ("Tag5", "colour tag 5 (Later) on or off"),
    ("Tag6", "colour tag 6 (Waiting) on or off"),
    ("Tag7", "colour tag 7 (Family) on or off"),
    ("Tag8", "colour tag 8 (Money) on or off"),
    ("Tag9", "colour tag 9 (Travel) on or off"),
    ("FocusSearch", "search all mail"),
    ("FocusQuickFilter", "filter the open folder (quick filter)"),
    ("ClearSearch", "clear the search"),
    ("SearchToList", "go from the search box to the results (or use the picked suggestion)"),
    ("SuggestDown", "next suggestion under the search box, then the results"),
    ("SuggestUp", "suggestion above under the search box"),
    ("ShowMail", "Mail screen"),
    ("ShowCalendar", "Calendar screen"),
    ("ShowContacts", "Contacts screen"),
    ("SyncAll", "check for new mail now"),
    ("OpenSettings", "settings"),
    ("ToggleActivity", "show or hide the activity log"),
    ("ClearLogSearch", "activity log filter: empty the box and leave it"),
    ("ShowKeys", "this list of keys"),
    ("Quit", "quit Rustle"),
];

/// One line per action, in the order of `WHAT_KEYS_DO`: the keys that do it
/// ("J or ↓") and what it does.
pub(super) fn key_lines(bindings: &[KeyBinding]) -> Vec<(String, &'static str)> {
    WHAT_KEYS_DO
        .iter()
        .filter_map(|(action, what)| {
            let keys: Vec<String> = bindings
                .iter()
                .filter(|b| short_name(b.action().name()) == *action)
                .map(|b| {
                    b.keystrokes()
                        .iter()
                        .map(|k| k.display(OperatingSystem::Windows).to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .fold(Vec::new(), |mut seen, k| {
                    if !seen.contains(&k) {
                        seen.push(k);
                    }
                    seen
                });
            (!keys.is_empty()).then(|| (keys.join(" or "), *what))
        })
        .collect()
}

/// `rustle::SyncAll` → `SyncAll`.
pub(super) fn short_name(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

impl MailView {
    /// The key list over the window. Esc, `?` or a click on it closes it.
    pub(super) fn render_key_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = key_lines(&super::key_bindings());
        let half = lines.len().div_ceil(2);
        let column = |part: &[(String, &'static str)]| {
            div().flex().flex_col().flex_1().gap_1().children(part.iter().map(|(keys, what)| {
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .font_family(Theme::mono_family())
                            .text_color(Theme::accent())
                            .child(keys.clone()),
                    )
                    .child(div().text_color(Theme::text()).child(*what))
            }))
        };
        div()
            .id("key-list")
            .debug_selector(|| "key-list".into())
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(gpui::black().opacity(0.4))
            .on_click(cx.listener(|view, _, _, cx| {
                view.keys_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("key-list-card")
                    .w(px(820.))
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_4()
                    .bg(Theme::bar())
                    .border_1()
                    .border_color(Theme::border())
                    .rounded_md()
                    .shadow_lg()
                    .text_size(scaled(13.))
                    .child(div().pb_3().text_color(Theme::bright()).child("Keys"))
                    .child(div().flex().gap_6().child(column(&lines[..half])).child(column(&lines[half..])))
                    .child(div().pt_3().text_color(Theme::muted()).child(
                        "Letter keys work when you are not typing in a field. Writing keys: see the user guide.",
                    )),
            )
    }
}
