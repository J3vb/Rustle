//! The main window, "Night" design: title bar, folder sidebar, one-line message
//! list, reading pane, optional activity log and a status bar.

use std::time::Duration;

use gpui::{
    App, Context, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, actions, div, prelude::FluentBuilder, px, uniform_list,
};
use rustle_domain::{AuthKind, MessageSummary};
use rustle_engine::{Command, EngineHandle};
use rustle_storage::Store;
use rustle_telemetry::{LogBuffer, LogEntry};
use tracing::Level;

use crate::state::{MailState, Status};
use crate::theme::Theme;

actions!(rustle, [SyncAll, ToggleActivity, Quit]);

const ACTIVITY_ROWS: usize = 400;

pub struct MailView {
    state: MailState,
    engine: EngineHandle,
    logs: LogBuffer,
    log_seen: u64,
    show_activity: bool,
    focus: FocusHandle,
}

impl MailView {
    pub fn new(store: Store, engine: EngineHandle, logs: LogBuffer, cx: &mut Context<Self>) -> Self {
        let events = engine.events.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |view, cx| {
                    view.state.apply_event(&event);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Redraw the activity panel when new log lines arrive.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                let alive = this.update(cx, |view, cx| {
                    let latest = view.logs.latest_seq();
                    if view.show_activity && latest != view.log_seen {
                        view.log_seen = latest;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self { state: MailState::new(store), engine, logs, log_seen: 0, show_activity: false, focus: cx.focus_handle() }
    }

    pub fn focus_handle_clone(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn sync_all(&mut self, _: &SyncAll, _: &mut Window, cx: &mut Context<Self>) {
        tracing::info!("manual sync requested");
        self.engine.send(Command::SyncAll);
        cx.notify();
    }

    fn toggle_activity(&mut self, _: &ToggleActivity, _: &mut Window, cx: &mut Context<Self>) {
        self.show_activity = !self.show_activity;
        cx.notify();
    }

    fn folder_title(&self) -> String {
        self.state
            .selected_folder
            .and_then(|id| self.state.folder(id))
            .map(|f| f.display_name().to_string())
            .unwrap_or_else(|| "No folder".into())
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(36.))
            .px_3()
            .bg(Theme::bar())
            .border_b_1()
            .border_color(Theme::border())
            .text_xs()
            .child(
                div()
                    .font_family(Theme::mono_family())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Theme::accent())
                    .child("rustle"),
            )
            .child(div().text_color(Theme::muted()).child(self.folder_title()))
            .child(div().flex_1())
            .child(
                hint_button("sync", "Sync", "F5")
                    .on_click(cx.listener(|this, _, w, cx| this.sync_all(&SyncAll, w, cx))),
            )
            .child(
                hint_button("activity", if self.show_activity { "Hide activity" } else { "Activity" }, "Ctrl `")
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_activity(&ToggleActivity, w, cx))),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(220.))
            .h_full()
            .overflow_y_scroll()
            .bg(Theme::sidebar())
            .border_r_1()
            .border_color(Theme::border())
            .px(px(6.))
            .py(px(10.))
            .text_sm();

        if self.state.accounts.is_empty() {
            col = col.child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("No accounts yet. Add one with: rustle-cli accounts add --email you@telenet.be"),
            );
        }

        for (ix, tree) in self.state.accounts.iter().enumerate() {
            let syncing = self.state.is_syncing(tree.account.id);
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(26.))
                    .px_2()
                    .when(ix > 0, |d| d.mt_2())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(div().size(px(6.)).rounded_full().bg(Theme::account_color(ix)))
                    .child(div().flex_1().truncate().child(tree.account.config.display_name.clone()))
                    .when(syncing, |d| d.child(div().text_color(Theme::accent()).child("syncing")))
                    .when(tree.needs_sign_in, |d| d.child(div().text_color(Theme::error()).child("sign in"))),
            );
            for f in &tree.folders {
                let id = f.id;
                let selected = self.state.selected_folder == Some(id);
                let depth = f.delimiter.as_deref().map(|d| f.path.matches(d).count()).unwrap_or(0);
                col = col.child(
                    div()
                        .id(("folder", id.0 as u64))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .h(px(24.))
                        .pl(px(28. + depth as f32 * 12.))
                        .pr(px(10.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_color(if selected { Theme::bright() } else { Theme::text() })
                        .when(selected, |d| d.bg(Theme::selected()))
                        .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.state.select_folder(id);
                            cx.notify();
                        }))
                        .child(div().truncate().child(f.display_name().to_string()))
                        .when(f.unread > 0, |d| {
                            d.child(
                                div()
                                    .font_family(Theme::mono_family())
                                    .text_xs()
                                    .text_color(if f.role == Some(rustle_domain::FolderRole::Inbox) {
                                        Theme::accent()
                                    } else {
                                        Theme::muted()
                                    })
                                    .child(f.unread.to_string()),
                            )
                        }),
                );
            }
        }
        col
    }

    fn render_message_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.state.messages.len();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .h(px(34.))
            .px_3()
            .border_b_1()
            .border_color(Theme::border())
            .text_xs()
            .text_color(Theme::muted())
            .child(div().text_color(Theme::text()).font_weight(FontWeight::SEMIBOLD).child(self.folder_title()))
            .child(div().flex_1())
            .child(div().font_family(Theme::mono_family()).child(format!("{count} messages")));

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(470.))
            .h_full()
            .border_r_1()
            .border_color(Theme::border())
            .child(header)
            .when(count == 0, |d| {
                d.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(Theme::muted())
                        .child("No messages"),
                )
            })
            .when(count > 0, |d| {
                d.child(
                    uniform_list(
                        "messages",
                        count,
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            range
                                .map(|ix| {
                                    let selected = this.state.selected_message == Some(ix);
                                    message_row(&this.state.messages[ix], ix, selected).on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.state.select_message(ix);
                                            cx.notify();
                                        },
                                    ))
                                })
                                .collect()
                        }),
                    )
                    .flex_1(),
                )
            })
    }

    fn render_reading_pane(&self) -> impl IntoElement {
        let pane = div().id("reading").flex().flex_col().flex_1().min_w_0().h_full().overflow_y_scroll();
        let Some(m) = self.state.selected() else {
            return pane.items_center().justify_center().text_sm().text_color(Theme::muted()).child("Select a message");
        };

        let (name, email) = match &m.from {
            Some(a) => (a.display().to_string(), a.email.clone()),
            None => ("(unknown sender)".to_string(), String::new()),
        };
        let account = self
            .state
            .accounts
            .iter()
            .find(|t| t.folders.iter().any(|f| f.id == m.folder_id))
            .map(|t| t.account.config.display_name.clone())
            .unwrap_or_default();
        let to = if m.to.is_empty() {
            "to (no recipients)".to_string()
        } else {
            format!("to {}", m.to.iter().map(|a| a.display().to_string()).collect::<Vec<_>>().join(", "))
        };

        pane.child(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .px(px(28.))
                .py(px(22.))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Theme::bright())
                        .child(if m.subject.is_empty() { "(no subject)".to_string() } else { m.subject.clone() }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_sm()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(32.))
                                .rounded(px(4.))
                                .bg(gpui::rgb(0x3a3550))
                                .text_color(gpui::rgb(0xc9b8ff))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(initials(&name)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(Theme::bright())
                                                .child(name),
                                        )
                                        .child(div().text_color(Theme::muted()).child(email)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .text_xs()
                                        .text_color(Theme::muted())
                                        .child(format!("{to} · {account} ·"))
                                        .child(div().font_family(Theme::mono_family()).child(format_date_long(m.date))),
                                ),
                        ),
                )
                .child(
                    div().text_sm().text_color(Theme::muted()).child("Message bodies arrive in the next milestone."),
                ),
        )
    }

    fn render_activity(&self) -> impl IntoElement {
        let entries = self.logs.snapshot();
        let start = entries.len().saturating_sub(ACTIVITY_ROWS);
        let mut list = div().id("activity-list").flex().flex_col().flex_1().overflow_y_scroll().px_3().py_1();
        for e in entries[start..].iter().rev() {
            list = list.child(log_row(e));
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(200.))
            .bg(Theme::sidebar())
            .border_t_1()
            .border_color(Theme::border())
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(format!("Activity · newest first · {} lines kept", entries.len())),
            )
            .child(list)
    }

    fn render_status_bar(&self) -> impl IntoElement {
        let (dot, text): (Hsla, String) = match &self.state.status {
            Status::Idle => (Theme::muted(), "Starting".into()),
            Status::Syncing(n) => (Theme::accent(), format!("Syncing {n} account(s)")),
            Status::Ok(m) => (Theme::ok(), m.clone()),
            Status::Error(m) => (Theme::error(), m.clone()),
        };
        let last = self.state.last_sync.map(|t| format!("last check {}", t.format("%H:%M"))).unwrap_or_default();
        let kinds = self
            .state
            .accounts
            .iter()
            .map(|t| {
                let kind = match t.account.config.auth {
                    AuthKind::Password => "IMAP",
                    AuthKind::OAuth2 => "OAuth",
                };
                format!("{} {kind}", t.account.config.display_name)
            })
            .collect::<Vec<_>>()
            .join(" · ");
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .h(px(24.))
            .px_3()
            .bg(Theme::bar())
            .border_t_1()
            .border_color(Theme::border())
            .font_family(Theme::mono_family())
            .text_xs()
            .text_color(Theme::muted())
            .child(div().flex().gap_1().child(div().text_color(dot).child("●")).child(div().truncate().child(text)))
            .child(last)
            .child(div().flex_1())
            .child(format!("{} unread", self.state.total_unread()))
            .child(kinds)
    }
}

fn message_row(m: &MessageSummary, ix: usize, selected: bool) -> gpui::Stateful<gpui::Div> {
    let unread = !m.flags.seen;
    let fg = if unread || selected { Theme::bright() } else { Theme::text_read() };
    let from = m.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default();
    let subject = if m.subject.is_empty() { "(no subject)".to_string() } else { m.subject.clone() };
    div()
        .id(ix)
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(32.))
        .px_3()
        .text_sm()
        .border_b_1()
        .border_color(Theme::row_border())
        .cursor_pointer()
        .relative()
        .when(selected, |d| {
            d.bg(Theme::selected()).child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(Theme::accent()))
        })
        .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
        .child(div().flex_none().size(px(6.)).rounded_full().when(unread, |d| d.bg(Theme::accent())))
        .child(
            div()
                .flex_none()
                .w(px(116.))
                .truncate()
                .text_color(fg)
                .when(unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(from),
        )
        .child(div().flex_1().min_w_0().truncate().text_color(fg).child(subject))
        .child(
            div()
                .flex_none()
                .w(px(64.))
                .flex()
                .justify_end()
                .font_family(Theme::mono_family())
                .text_xs()
                .text_color(Theme::muted())
                .child(format_date(m.date)),
        )
}

fn log_row(e: &LogEntry) -> impl IntoElement {
    let color = match e.level {
        Level::ERROR => Theme::error(),
        Level::WARN => Theme::warn(),
        Level::INFO => Theme::text(),
        _ => Theme::debug(),
    };
    let mut line = format!("{} {:>5} {}", e.time.format("%H:%M:%S%.3f"), e.level, e.message);
    if !e.fields.is_empty() {
        line.push_str("  ");
        line.push_str(&e.fields);
    }
    if !e.spans.is_empty() {
        line.push_str("  [");
        line.push_str(&e.spans);
        line.push(']');
    }
    div().text_xs().text_color(color).font_family(Theme::mono_family()).child(SharedString::from(line))
}

/// A small text button with its keyboard shortcut shown in mono.
fn hint_button(id: &'static str, label: &'static str, key: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(px(24.))
        .px_2()
        .rounded(px(3.))
        .text_color(Theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(Theme::hover()))
        .child(label)
        .child(div().font_family(Theme::mono_family()).text_color(Theme::muted()).child(key))
}

fn initials(name: &str) -> String {
    let letters: String = name
        .split(|c: char| c.is_whitespace() || c == '.' || c == '@')
        .filter_map(|w| w.chars().next())
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect();
    if letters.is_empty() { "?".into() } else { letters.to_uppercase() }
}

fn format_date(ts: i64) -> String {
    let Some(d) = chrono::DateTime::from_timestamp(ts, 0) else { return String::new() };
    let local = d.with_timezone(&chrono::Local);
    let now = chrono::Local::now();
    let days = (now.date_naive() - local.date_naive()).num_days();
    match days {
        0 => local.format("%H:%M").to_string(),
        1..=6 => local.format("%a").to_string(),
        _ if local.format("%Y").to_string() == now.format("%Y").to_string() => local.format("%b %-d").to_string(),
        _ => local.format("%Y-%m-%d").to_string(),
    }
}

fn format_date_long(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

impl Focusable for MailView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MailView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("MailView")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::sync_all))
            .on_action(cx.listener(Self::toggle_activity))
            .flex()
            .flex_col()
            .size_full()
            .bg(Theme::bg())
            .font_family(Theme::font_family())
            .text_color(Theme::text())
            .child(self.render_title_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(self.render_message_list(cx))
                    .child(self.render_reading_pane()),
            )
            .when(self.show_activity, |d| d.child(self.render_activity()))
            .child(self.render_status_bar())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use rustle_accounts::{MemorySecrets, OAuthClients, StoredCredentials, preset};
    use rustle_domain::{Address, Flags, FolderRole, MessageHeaders, Provider};
    use rustle_engine::fake::FakeBackend;
    use rustle_engine::{Engine, EngineConfig, SyncOptions};

    use super::*;

    fn store_with_mail() -> Store {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store.upsert_folder(acc, "Archive/2026", Some("/"), None).unwrap();
        let msgs: Vec<_> = (1..=30)
            .map(|uid| MessageHeaders {
                uid,
                subject: format!("Subject {uid}"),
                from: Some(Address { name: Some("Anna".into()), email: "anna@example.be".into() }),
                to: vec![Address { name: None, email: "me@telenet.be".into() }],
                date: 1_797_000_000 + uid as i64,
                flags: Flags { seen: uid % 2 == 0, ..Default::default() },
                size: 2048,
                message_id_header: None,
            })
            .collect();
        store.upsert_messages(inbox, &msgs).unwrap();
        store
    }

    fn open(cx: &mut TestAppContext) -> (gpui::Entity<MailView>, &mut VisualTestContext) {
        let store = store_with_mail();
        let engine = Engine::start(EngineConfig {
            store: store.clone(),
            backend: Arc::new(FakeBackend::new()),
            credentials: Arc::new(StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default())),
            sync_interval: None,
            sync_options: SyncOptions::default(),
        });
        let logs = LogBuffer::new(50);
        cx.add_window_view(move |_, cx| MailView::new(store, engine, logs, cx))
    }

    #[gpui::test]
    fn window_renders_with_mail_and_selection(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 30);
            assert_eq!(v.state.messages[0].subject, "Subject 30");
        });
        view.update(cx, |v, cx| {
            v.state.select_message(3);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 27"));
    }

    #[test]
    fn initials_from_names_and_addresses() {
        assert_eq!(initials("Sarah Peeters"), "SP");
        assert_eq!(initials("anna@example.be"), "AE");
        assert_eq!(initials(""), "?");
    }

    #[gpui::test]
    fn activity_panel_toggles(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.read_with(cx, |v, _| assert!(!v.show_activity));
        cx.update(|window, cx| {
            let handle = view.read(cx).focus_handle_clone();
            window.focus(&handle, cx);
        });
        cx.dispatch_action(ToggleActivity);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.show_activity));
    }
}
