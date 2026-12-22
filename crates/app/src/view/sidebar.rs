//! The folder list, "Night refined" look: a New mail button, then every account
//! as a header that opens and closes, with its folders under it. Folders have an
//! icon in the colour of their kind, an orange pill with the unread mail and the
//! number of all mail in grey.

use gpui::prelude::*;
use gpui::{Context, FontWeight, MouseButton, Render, ScrollStrategy, SharedString, Window, div, px};
use rustle_domain::{AccountId, FolderId, FolderRole};

use super::{DraggedMessage, MailView, MenuAbout};
use crate::account_colour::AccountColour;
use crate::account_form::Mode;
use crate::compose_logic::ComposeKind;
use crate::folder_prefs::FolderPrefs;
use crate::icons::{Icon, chevron, icon};
use crate::sidebar::{account_counts, folder_lines};
use crate::theme::{Theme, scaled};

/// A folder line being dragged to another place in the folder list.
#[derive(Clone)]
pub struct DraggedFolder {
    pub id: FolderId,
    pub account: AccountId,
    /// The folder it sits in and its place there, to show where it would land.
    pub home: String,
    pub place: usize,
    pub name: SharedString,
}

impl Render for DraggedFolder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px_2()
            .py_1()
            .max_w(scaled(220.))
            .rounded(px(3.))
            .bg(Theme::selected())
            .border_1()
            .border_color(Theme::accent())
            .text_xs()
            .text_color(Theme::bright())
            .font_family(Theme::font_family())
            .child(icon(Icon::Folder, 14., Theme::muted()))
            .child(div().truncate().child(self.name.clone()))
    }
}

/// An account line being dragged to another place in the folder list.
#[derive(Clone)]
pub struct DraggedAccount {
    pub id: AccountId,
    /// Its place in the list, to show where it would land.
    pub place: usize,
    pub name: SharedString,
}

impl Render for DraggedAccount {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px_2()
            .py_1()
            .max_w(scaled(220.))
            .rounded(px(3.))
            .bg(Theme::selected())
            .border_1()
            .border_color(Theme::accent())
            .text_xs()
            .text_color(Theme::bright())
            .font_family(Theme::font_family())
            .child(icon(Icon::Envelope, 14., Theme::muted()))
            .child(div().truncate().child(self.name.clone()))
    }
}

/// Each level of subfolders moves this far to the right.
const INDENT: f32 = 16.;

/// The unread pill and, in grey, all mail. `name` makes the pill findable in tests.
fn counts(name: String, unread: u32, total: u32) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .font_family(Theme::mono_family())
        .text_size(scaled(11.))
        .when(unread > 0, |d| {
            d.child(
                div()
                    .debug_selector(move || name)
                    .px(px(6.))
                    .rounded(px(9.))
                    .bg(Theme::accent())
                    .text_color(Theme::bg())
                    .font_weight(FontWeight::BOLD)
                    .line_height(scaled(17.))
                    .child(unread.to_string()),
            )
        })
        .child(div().text_color(Theme::muted()).child(if total == 0 { "–".to_string() } else { total.to_string() }))
}

/// Whether the folder list's arrangement still has to reach the store.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum FolderListSave {
    #[default]
    Saved,
    Unsaved,
    /// Like `Unsaved`, and the last try failed (already in the log). Tried again
    /// at the next change and before quitting, not on every tick.
    Failing,
    /// The store could not be read at start: never overwrite what it holds.
    Never,
}

impl MailView {
    /// Write down what is closed and the chosen order, so it is the same after a restart.
    pub(super) fn remember_sidebar(&mut self, cx: &mut Context<Self>) {
        self.folder_list_changed();
        self.save_folder_list();
        cx.notify();
    }

    pub(super) fn folder_list_changed(&mut self) {
        if self.folder_list_save == FolderListSave::Saved {
            self.folder_list_save = FolderListSave::Unsaved;
        }
    }

    /// Save the folder list's arrangement in the store when it changed. Not without a
    /// layout file (demo mode, tests, the windows that show one mail): those remember
    /// nothing. A failed save is logged once.
    pub(super) fn save_folder_list(&mut self) {
        if matches!(self.folder_list_save, FolderListSave::Saved | FolderListSave::Never)
            || self.layout_file.0.is_none()
        {
            return;
        }
        let prefs = FolderPrefs {
            collapsed: self.state.collapsed.clone(),
            order: self.state.order.clone(),
            last_folder: self.last_folder.clone(),
            hidden: self.state.hidden.clone(),
            colours: self.state.colours.clone(),
        };
        match prefs.save(self.state.store()) {
            Ok(()) => self.folder_list_save = FolderListSave::Saved,
            Err(e) => {
                if self.folder_list_save != FolderListSave::Failing {
                    tracing::warn!(error = %e, "could not save the folder list arrangement, trying again");
                }
                self.folder_list_save = FolderListSave::Failing;
            }
        }
    }

    fn toggle_account(&mut self, account: AccountId, cx: &mut Context<Self>) {
        self.state.toggle_account(account);
        self.remember_sidebar(cx);
    }

    fn toggle_folder(&mut self, folder: FolderId, cx: &mut Context<Self>) {
        self.state.toggle_folder(folder);
        self.remember_sidebar(cx);
    }

    /// A folder was dropped on another folder: it takes that place when the two sit next to each other.
    fn drop_folder_on(&mut self, dragged: &DraggedFolder, target: FolderId, cx: &mut Context<Self>) {
        if self.state.move_folder_onto(dragged.id, target) {
            self.remember_sidebar(cx);
        }
    }

    pub(super) fn step_folder(&mut self, folder: FolderId, by: isize, cx: &mut Context<Self>) {
        if self.state.step_folder(folder, by) {
            self.remember_sidebar(cx);
        }
    }

    /// Leave a folder out of the folder list, or put it back.
    pub(super) fn hide_folder(&mut self, folder: FolderId, hide: bool, cx: &mut Context<Self>) {
        let open = self.state.selected_folder;
        if self.state.hide_folder(folder, hide) {
            self.remember_sidebar(cx);
        }
        self.top_of_list_if_moved(open);
    }

    /// Show the account's hidden folders for now, or leave them out again.
    pub(super) fn reveal_hidden(&mut self, account: AccountId) {
        let open = self.state.selected_folder;
        self.state.toggle_reveal(account);
        self.top_of_list_if_moved(open);
    }

    /// Another folder opened instead of a hidden one: its list starts at the top.
    pub(super) fn top_of_list_if_moved(&mut self, open: Option<FolderId>) {
        if self.state.selected_folder != open && self.state.search.is_none() && !self.state.all_inboxes {
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }

    pub(super) fn reset_folder_order(&mut self, cx: &mut Context<Self>) {
        if self.state.reset_folder_order() {
            self.remember_sidebar(cx);
        }
    }

    /// An account was dropped on another account: it takes that place.
    fn drop_account_on(&mut self, dragged: &DraggedAccount, target: AccountId, cx: &mut Context<Self>) {
        if self.state.move_account_onto(dragged.id, target) {
            self.remember_sidebar(cx);
        }
    }

    pub(super) fn step_account(&mut self, account: AccountId, by: isize, cx: &mut Context<Self>) {
        if self.state.step_account(account, by) {
            self.remember_sidebar(cx);
        }
    }

    pub(super) fn reset_account_order(&mut self, cx: &mut Context<Self>) {
        if self.state.reset_account_order() {
            self.remember_sidebar(cx);
        }
    }

    /// An account keeps its colour when accounts are added, removed or put in another order.
    pub(super) fn account_tint(&self, account: AccountId) -> gpui::Hsla {
        Theme::account_tint(self.account_colour(account))
    }

    pub(super) fn account_colour(&self, account: AccountId) -> AccountColour {
        let older = self.state.accounts.iter().filter(|t| t.account.id.0 < account.0).count();
        match self.state.accounts.iter().find(|t| t.account.id == account) {
            Some(t) => self.state.colours.of(&t.account.config.email, older),
            None => AccountColour::standard(older),
        }
    }

    /// The "All inboxes" row above the accounts: the Inbox of every account in one list.
    fn render_all_inboxes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.state.all_inboxes;
        let (unread, total) = self.state.all_inbox_counts();
        let kind = Icon::for_folder(Some(FolderRole::Inbox));
        div()
            .id("all-inboxes")
            .debug_selector(|| "all-inboxes".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .h(scaled(28.))
            .mb(px(4.))
            .pl(px(8.))
            .pr(px(10.))
            .rounded(px(5.))
            .cursor_pointer()
            .text_color(if selected { Theme::bright() } else { Theme::text() })
            .when(selected, |d| d.bg(Theme::selected()))
            .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.move_menu = false;
                if !this.search.read(cx).text().is_empty() {
                    this.search.update(cx, |input, cx| input.set_text("", cx));
                }
                this.state.select_all_inboxes();
                this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }))
            .child(icon(kind, 16., kind.folder_color()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(if unread > 0 { FontWeight::BOLD } else { FontWeight::SEMIBOLD })
                    .child("All inboxes"),
            )
            .child(counts("all-inboxes-unread".into(), unread, total))
    }

    #[expect(clippy::too_many_lines, reason = "one GPUI builder; split when it next grows")]
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.fitted.0))
            .h_full()
            .overflow_y_scroll()
            .bg(Theme::sidebar())
            .px(px(6.))
            .pb(px(10.))
            .text_sm()
            .child(
                div().flex_none().px(px(2.)).pt(px(10.)).pb(px(8.)).child(
                    div()
                        .id("new-message")
                        .debug_selector(|| "new-message".into())
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(scaled(32.))
                        .px(px(10.))
                        .rounded(px(4.))
                        .bg(Theme::accent())
                        .text_color(Theme::bg())
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|this, _, _, cx| this.start_compose(ComposeKind::New, cx)))
                        .child(icon(Icon::Plus, 14., Theme::bg()))
                        .child(div().flex_1().child("New mail"))
                        .child(
                            div()
                                .font_family(Theme::mono_family())
                                .font_weight(FontWeight::NORMAL)
                                .text_size(scaled(11.))
                                .opacity(0.7)
                                .child("Ctrl N"),
                        ),
                ),
            );

        if self.state.has_all_inboxes() {
            col = col.child(self.render_all_inboxes(cx));
        }

        if self.state.accounts.is_empty() {
            col = col.child(div().px_2().pb_2().text_xs().text_color(Theme::muted()).child("No accounts yet."));
        }

        for (ix, tree) in self.state.accounts.iter().enumerate() {
            let account_id = tree.account.id;
            let email = tree.account.config.email.as_str();
            let closed = self.state.collapsed.account_closed(email);
            let colour = self.account_colour(account_id);
            let tint = Theme::account_tint(colour);
            let syncing = self.state.is_syncing(account_id);
            col = col.child(
                div()
                    .id(("account", account_id.0 as u64))
                    .debug_selector(move || format!("account-{}", account_id.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(7.))
                    .h(scaled(30.))
                    .pl(px(6.))
                    .pr(px(10.))
                    .rounded(px(5.))
                    .when(ix > 0, |d| d.mt(px(4.)))
                    .cursor_pointer()
                    .bg(Theme::account_head(colour))
                    .hover(|s| s.bg(Theme::account_head_hover(colour)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_account(account_id, cx)))
                    // An account dragged over another one: an orange line shows where it will land.
                    .drag_over::<DraggedAccount>(move |s, d, _, _| {
                        if d.id == account_id {
                            s
                        } else if d.place < ix {
                            s.border_b_2().border_color(Theme::accent())
                        } else {
                            s.border_t_2().border_color(Theme::accent())
                        }
                    })
                    .on_drop(
                        cx.listener(move |this, d: &DraggedAccount, _, cx| this.drop_account_on(d, account_id, cx)),
                    )
                    .on_drag(
                        DraggedAccount {
                            id: account_id,
                            place: ix,
                            name: tree.account.config.display_name.clone().into(),
                        },
                        |d, _, _, cx| cx.new(|_| d.clone()),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            this.open_menu(ev.position, MenuAbout::Account(account_id), cx)
                        }),
                    )
                    .child(chevron(!closed, Theme::muted()))
                    .child(icon(Icon::Envelope, 16., tint))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::BOLD)
                            .text_color(tint)
                            .child(tree.account.config.display_name.clone()),
                    )
                    .when(syncing, |d| {
                        d.child(div().flex_none().text_xs().text_color(Theme::accent()).child("syncing"))
                    })
                    .when(tree.needs_sign_in, |d| {
                        d.child(
                            div()
                                .id(("account-sign-in", account_id.0 as u64))
                                .debug_selector(move || format!("account-sign-in-{}", account_id.0))
                                .flex_none()
                                .text_xs()
                                .text_color(Theme::error())
                                .hover(|s| s.text_color(Theme::bright()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_account(account_id, cx)
                                }))
                                .child("sign in"),
                        )
                    })
                    .when(closed, |d| {
                        let (unread, total) = account_counts(email, &tree.folders, &self.state.hidden);
                        d.child(counts(format!("account-unread-{}", account_id.0), unread, total))
                    })
                    .child(
                        div()
                            .id(("account-settings", account_id.0 as u64))
                            .debug_selector(move || format!("account-settings-{}", account_id.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(scaled(20.))
                            .rounded(px(4.))
                            .opacity(0.55)
                            .hover(|s| s.opacity(1.).bg(Theme::selected()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_account(account_id, cx)
                            }))
                            .child(icon(Icon::Gear, 13., Theme::muted())),
                    ),
            );
            if closed {
                continue;
            }
            let reveal = self.state.reveals_hidden(account_id);
            // The folders sit on a faint fill of the account's colour.
            let mut block = div().flex().flex_col().flex_none().rounded_b(px(5.)).bg(Theme::account_block(colour));
            for line in folder_lines(email, &tree.folders, &self.state.collapsed, &self.state.hidden, reveal) {
                let f = line.folder;
                let id = f.id;
                let selected = !self.state.all_inboxes && self.state.selected_folder == Some(id);
                let selectable = f.selectable;
                let kind = Icon::for_folder(f.role);
                let path = f.path.clone();
                let (home, place) = (line.home.to_string(), line.place);
                let dragged =
                    DraggedFolder { id, account: account_id, home: home.clone(), place, name: f.display_name().into() };
                block = block.child(
                    div()
                        .id(("folder", id.0 as u64))
                        .debug_selector(|| format!("folder-{}", f.path))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(7.))
                        .h(scaled(28.))
                        .pl(px(8. + f.depth() as f32 * INDENT))
                        .pr(px(10.))
                        .rounded(px(5.))
                        .when(line.hidden, |d| d.opacity(0.5))
                        .when(!selectable, |d| d.text_color(Theme::muted()))
                        .when(selectable, |d| {
                            d.cursor_pointer()
                                .text_color(if selected { Theme::bright() } else { Theme::text() })
                                .when(selected, |d| d.bg(Theme::selected()))
                                .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
                                .drag_over::<DraggedMessage>(|s, _, _, _| s.bg(Theme::accent_soft()))
                        })
                        .on_drop(cx.listener(move |this, d: &DraggedMessage, _, cx| {
                            if selectable {
                                this.drop_on_folder(d, id, cx)
                            }
                        }))
                        // A folder dragged over a folder next to it: an orange line shows where it will land.
                        .drag_over::<DraggedFolder>(move |s, d, _, _| {
                            if d.account != account_id || d.home != home || d.id == id {
                                s
                            } else if d.place < place {
                                s.border_b_2().border_color(Theme::accent())
                            } else {
                                s.border_t_2().border_color(Theme::accent())
                            }
                        })
                        .on_drop(cx.listener(move |this, d: &DraggedFolder, _, cx| this.drop_folder_on(d, id, cx)))
                        .on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                this.open_menu(ev.position, MenuAbout::Folder(id), cx)
                            }),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !selectable {
                                // A folder that only holds other folders: a click opens or closes it.
                                this.toggle_folder(id, cx);
                                return;
                            }
                            window.focus(&this.focus, cx);
                            this.move_menu = false;
                            // Also when the search is still waiting for a pause in typing.
                            if !this.search.read(cx).text().is_empty() {
                                this.search.update(cx, |input, cx| input.set_text("", cx));
                            }
                            this.state.select_folder(id);
                            this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                            cx.notify();
                        }))
                        .child(if line.has_children {
                            div()
                                .id(("folder-toggle", id.0 as u64))
                                .debug_selector(move || format!("folder-toggle-{path}"))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(scaled(12.))
                                .rounded(px(3.))
                                .cursor_pointer()
                                .hover(|s| s.bg(Theme::selected()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_folder(id, cx)
                                }))
                                .child(chevron(!line.closed, Theme::muted()))
                        } else {
                            div().id(("folder-gap", id.0 as u64)).flex_none().size(scaled(12.))
                        })
                        .child(icon(kind, 16., if selectable { kind.folder_color() } else { Theme::muted() }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(line.unread > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(f.display_name()),
                        )
                        .when(selectable || line.closed, |d| {
                            d.child(counts(format!("folder-unread-{}", f.path), line.unread, line.total))
                        }),
                );
            }
            col = col.child(block);
        }
        col.children(self.render_saved_searches(cx)).child(
            div()
                .id("add-account")
                .debug_selector(|| "add-account".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(7.))
                .h(scaled(28.))
                .mt_3()
                .pl(px(6.))
                .pr(px(10.))
                .rounded(px(5.))
                .cursor_pointer()
                .text_xs()
                .text_color(Theme::muted())
                .hover(|s| s.bg(Theme::hover()).text_color(Theme::text()))
                .on_click(cx.listener(|this, _, _, cx| this.open_form(Mode::Add, cx)))
                .child(icon(Icon::Plus, 12., Theme::accent()))
                .child("Add account"),
        )
    }
}
