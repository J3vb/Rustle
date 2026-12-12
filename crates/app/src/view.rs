//! The main window: toolbar, folder sidebar, message list, preview, activity log.

use std::time::Duration;

use gpui::{
    App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, actions, div, prelude::FluentBuilder, px, uniform_list,
};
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

        Self { state: MailState::new(store), engine, logs, log_seen: 0, show_activity: true, focus: cx.focus_handle() }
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

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (status_text, status_color) = match &self.state.status {
            Status::Idle => ("Ready".to_string(), Theme::muted()),
            Status::Syncing(n) => (format!("Syncing {n} account(s)..."), Theme::accent()),
            Status::Ok(m) => (m.clone(), Theme::muted()),
            Status::Error(m) => (m.clone(), Theme::error()),
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(40.))
            .px_3()
            .bg(Theme::panel())
            .border_b_1()
            .border_color(Theme::border())
            .child(div().text_color(Theme::text()).font_weight(gpui::FontWeight::SEMIBOLD).child("Rustle"))
            .child(button("sync", "Sync (F5)").on_click(cx.listener(|this, _, w, cx| this.sync_all(&SyncAll, w, cx))))
            .child(
                button("activity", if self.show_activity { "Hide activity" } else { "Show activity" })
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_activity(&ToggleActivity, w, cx))),
            )
            .child(div().flex_1())
            .child(div().text_sm().text_color(status_color).child(status_text))
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .w(px(240.))
            .h_full()
            .overflow_y_scroll()
            .bg(Theme::panel())
            .border_r_1()
            .border_color(Theme::border())
            .py_2();

        if self.state.accounts.is_empty() {
            col = col.child(
                div()
                    .px_3()
                    .text_sm()
                    .text_color(Theme::muted())
                    .child("No accounts yet. Add one with rustle-cli accounts add --email you@telenet.be"),
            );
        }

        for tree in &self.state.accounts {
            let syncing = self.state.is_syncing(tree.account.id);
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(tree.account.config.email.clone())
                    .when(syncing, |d| d.child(div().text_color(Theme::accent()).child("syncing")))
                    .when(tree.needs_sign_in, |d| d.child(div().text_color(Theme::error()).child("sign in needed"))),
            );
            for f in &tree.folders {
                let id = f.id;
                let selected = self.state.selected_folder == Some(id);
                let depth = f.delimiter.as_deref().map(|d| f.path.matches(d).count()).unwrap_or(0);
                col = col.child(
                    div()
                        .id(("folder", id.0 as u64))
                        .flex()
                        .justify_between()
                        .pl(px(16. + depth as f32 * 12.))
                        .pr_3()
                        .py_1()
                        .text_sm()
                        .text_color(Theme::text())
                        .cursor_pointer()
                        .when(selected, |d| d.bg(Theme::selected()))
                        .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.state.select_folder(id);
                            cx.notify();
                        }))
                        .child(f.display_name().to_string())
                        .when(f.unread > 0, |d| d.child(div().text_color(Theme::accent()).child(f.unread.to_string()))),
                );
            }
        }
        col
    }

    fn render_message_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.state.messages.len();
        div()
            .flex_1()
            .h_full()
            .min_w(px(300.))
            .border_r_1()
            .border_color(Theme::border())
            .when(count == 0, |d| {
                d.flex().items_center().justify_center().text_color(Theme::muted()).child("No messages")
            })
            .when(count > 0, |d| {
                d.child(
                    uniform_list(
                        "messages",
                        count,
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            range
                                .map(|ix| {
                                    let m = &this.state.messages[ix];
                                    let selected = this.state.selected_message == Some(ix);
                                    let from = m.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default();
                                    div()
                                        .id(ix)
                                        .flex()
                                        .flex_col()
                                        .h(px(52.))
                                        .px_3()
                                        .py_1()
                                        .border_b_1()
                                        .border_color(Theme::border())
                                        .cursor_pointer()
                                        .when(selected, |d| d.bg(Theme::selected()))
                                        .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.state.select_message(ix);
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .justify_between()
                                                .text_sm()
                                                .text_color(Theme::text())
                                                .when(!m.flags.seen, |d| d.font_weight(gpui::FontWeight::BOLD))
                                                .child(div().truncate().child(from))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(Theme::muted())
                                                        .child(format_date(m.date)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_sm()
                                                .text_color(if m.flags.seen { Theme::muted() } else { Theme::text() })
                                                .child(if m.subject.is_empty() {
                                                    "(no subject)".to_string()
                                                } else {
                                                    m.subject.clone()
                                                }),
                                        )
                                })
                                .collect()
                        }),
                    )
                    .size_full(),
                )
            })
    }

    fn render_preview(&self) -> impl IntoElement {
        let mut panel = div().id("preview").flex().flex_col().w(px(380.)).h_full().p_4().gap_2().overflow_y_scroll();
        match self.state.selected() {
            None => panel = panel.text_color(Theme::muted()).child("Select a message"),
            Some(m) => {
                let row = |label: &'static str, value: String| {
                    div()
                        .flex()
                        .gap_2()
                        .text_sm()
                        .child(div().w(px(56.)).text_color(Theme::muted()).child(label))
                        .child(div().flex_1().text_color(Theme::text()).child(value))
                };
                let from = m
                    .from
                    .as_ref()
                    .map(|a| match &a.name {
                        Some(n) if !n.is_empty() => format!("{n} <{}>", a.email),
                        _ => a.email.clone(),
                    })
                    .unwrap_or_default();
                let to = m.to.iter().map(|a| a.email.clone()).collect::<Vec<_>>().join(", ");
                let folder = self.state.folder(m.folder_id).map(|f| f.path.clone()).unwrap_or_default();
                panel = panel
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(Theme::text())
                            .child(m.subject.clone()),
                    )
                    .child(row("From", from))
                    .child(row("To", to))
                    .child(row("Date", format_date_long(m.date)))
                    .child(row("Folder", folder))
                    .child(row("Size", format!("{:.1} KB", m.size as f32 / 1024.)))
                    .child(
                        div()
                            .mt_4()
                            .text_sm()
                            .text_color(Theme::muted())
                            .child("Message bodies arrive in the next milestone."),
                    );
            }
        }
        panel
    }

    fn render_activity(&self) -> impl IntoElement {
        let entries = self.logs.snapshot();
        let start = entries.len().saturating_sub(ACTIVITY_ROWS);
        let mut list = div().id("activity-list").flex().flex_col().flex_1().overflow_y_scroll().px_2().py_1();
        for e in entries[start..].iter().rev() {
            list = list.child(log_row(e));
        }
        div()
            .flex()
            .flex_col()
            .h(px(200.))
            .bg(Theme::panel())
            .border_t_1()
            .border_color(Theme::border())
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(format!("Activity (newest first, {} lines kept)", entries.len())),
            )
            .child(list)
    }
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
    div().text_xs().text_color(color).font_family("monospace").child(SharedString::from(line))
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .text_sm()
        .bg(Theme::hover())
        .text_color(Theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(Theme::selected()))
        .child(label)
}

fn format_date(ts: i64) -> String {
    let Some(d) = chrono::DateTime::from_timestamp(ts, 0) else { return String::new() };
    let local = d.with_timezone(&chrono::Local);
    let now = chrono::Local::now();
    if local.date_naive() == now.date_naive() {
        local.format("%H:%M").to_string()
    } else {
        local.format("%d/%m/%Y").to_string()
    }
}

fn format_date_long(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%A %d %B %Y, %H:%M").to_string())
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
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(self.render_message_list(cx))
                    .child(self.render_preview()),
            )
            .when(self.show_activity, |d| d.child(self.render_activity()))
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

    #[gpui::test]
    fn activity_panel_toggles(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        view.read_with(cx, |v, _| assert!(v.show_activity));
        cx.update(|window, cx| {
            let handle = view.read(cx).focus_handle_clone();
            window.focus(&handle, cx);
        });
        cx.dispatch_action(ToggleActivity);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(!v.show_activity));
    }
}
