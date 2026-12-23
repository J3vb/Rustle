//! Right-click menus and the move menu.

use super::menu_look::{Look, menu_line};
use super::*;

/// A right-click menu: where it opened and what it is about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ContextMenu {
    pub(super) at: gpui::Point<gpui::Pixels>,
    pub(super) about: MenuAbout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuAbout {
    /// The selected messages.
    Messages,
    Folder(FolderId),
    Account(AccountId),
    /// The columns of the mail list.
    Columns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuItem {
    Reply,
    ReplyAll,
    Forward,
    ToggleRead,
    ToggleFlag,
    Archive,
    Spam,
    Snooze,
    Move,
    Delete,
    OpenWindow,
    CopyText,
    Print,
    ReadAloud,
    SaveEml,
    ViewSource,
    ToggleColumn(Column),
    DefaultColumns,
    MarkFolderRead(FolderId),
    NewFolder(AccountId, Option<FolderId>),
    RenameFolder(FolderId),
    DeleteFolder(FolderId),
    SyncAccount(AccountId),
    AccountSettings(AccountId),
    /// One place up (-1) or down (+1) in the folder list.
    StepFolder(FolderId, isize),
    /// Leave the folder out of the folder list (true) or put it back (false).
    HideFolder(FolderId, bool),
    /// Show the account's hidden folders for now, or leave them out again.
    RevealHidden(AccountId),
    StepAccount(AccountId, isize),
    Rules(AccountId, Option<MessageId>), // the account's rules; a new one for this mail's sender
}

impl MailView {
    pub(super) fn open_move_menu(&mut self, _: &OpenMoveMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.selection_len() > 0 {
            self.menu_targets = self.state.selection();
            self.move_menu = !self.move_menu;
            self.snooze_menu = false;
            if self.move_menu {
                self.scroll_to_picker();
            }
            cx.notify();
        }
    }

    /// Esc: close the move list; if none is open, go back from several selected rows to one.
    pub(super) fn open_menu(&mut self, at: gpui::Point<gpui::Pixels>, about: MenuAbout, cx: &mut Context<Self>) {
        self.move_menu = false;
        self.snooze_menu = false;
        self.menu_targets = if about == MenuAbout::Messages { self.state.selection() } else { Vec::new() };
        self.menu = Some(ContextMenu { at, about });
        cx.notify();
    }

    /// Right-click on a message: the menu is about the selection. A row outside the
    /// selection becomes the selection first.
    pub(super) fn row_menu(
        &mut self,
        ix: usize,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if !self.state.is_selected(ix) {
            self.state.select_message(ix);
            self.after_selection(None, cx);
        }
        self.open_menu(at, MenuAbout::Messages, cx);
    }

    /// The lines of a right-click menu: what each does, its test name and its text.
    pub(super) fn menu_items(&self, about: MenuAbout) -> Vec<(MenuItem, &'static str, &'static str)> {
        let mut items = Vec::new();
        match about {
            // In groups: `menu_look` draws a line where the group changes.
            MenuAbout::Messages => {
                let one = self.state.selection_len() == 1;
                if one {
                    items.push((MenuItem::Reply, "menu-reply", "Reply"));
                    items.push((MenuItem::ReplyAll, "menu-reply-all", "Reply all"));
                    items.push((MenuItem::Forward, "menu-forward", "Forward"));
                }
                let all_read = self.state.selection_all(|m| m.flags.seen);
                let all_flagged = self.state.selection_all(|m| m.flags.flagged);
                items.push((MenuItem::ToggleRead, "menu-read", if all_read { "Mark unread" } else { "Mark read" }));
                items.push((MenuItem::ToggleFlag, "menu-flag", if all_flagged { "Unflag" } else { "Flag" }));
                items.push((MenuItem::Snooze, "menu-snooze", "Snooze…"));
                if self.state.archive_target().is_some() {
                    items.push((MenuItem::Archive, "menu-archive", "Archive"));
                }
                match self.state.spam_action() {
                    Some(SpamAction::Spam(_)) => items.push((MenuItem::Spam, "menu-spam", "Spam")),
                    Some(SpamAction::NotSpam(_)) => items.push((MenuItem::Spam, "menu-spam", "Not spam")),
                    None => {}
                }
                items.push((MenuItem::Move, "menu-move", "Move to…"));
                items.push((MenuItem::Delete, "menu-delete", "Delete"));
                if one {
                    items.push((MenuItem::SaveEml, "menu-save-eml", "Save to file…"));
                    if let Some(b) = self.print_button() {
                        items.push((MenuItem::Print, "menu-print", b.label));
                    }
                    if matches!(self.state.body, BodyView::Ready(..)) {
                        items.push((MenuItem::CopyText, "menu-copy-text", "Copy text"));
                    }
                    if !self.reader {
                        items.push((MenuItem::OpenWindow, "menu-open-window", "Open in its own window"));
                    }
                    if let Some(b) = self.read_aloud_button() {
                        items.push((MenuItem::ReadAloud, "menu-read-aloud", b.label));
                    }
                    items.push((MenuItem::ViewSource, "menu-view-source", "View source"));
                }
                items.extend(self.make_rule_item());
            }
            MenuAbout::Folder(id) => {
                let Some(f) = self.state.folder(id) else { return items };
                let older = self.state.store().older_on_server(id).unwrap_or_default();
                if f.selectable && (f.unread > 0 || older > 0) {
                    items.push((MenuItem::MarkFolderRead(id), "menu-mark-all-read", "Mark all read"));
                }
                items.push((MenuItem::NewFolder(f.account_id, Some(id)), "menu-new-folder", "New folder inside…"));
                // Inbox, Sent, Trash and the like belong to the mail account.
                if f.selectable && f.role.is_none() {
                    items.push((MenuItem::RenameFolder(id), "menu-rename-folder", "Rename…"));
                    items.push((MenuItem::DeleteFolder(id), "menu-delete-folder", "Delete…"));
                }
                if self.state.can_step_folder(id, -1) {
                    items.push((MenuItem::StepFolder(id, -1), "menu-folder-up", "Move up"));
                }
                if self.state.can_step_folder(id, 1) {
                    items.push((MenuItem::StepFolder(id, 1), "menu-folder-down", "Move down"));
                }
                if self.state.in_hidden_folder(id) {
                    // The folder it sits in is the one to show again.
                } else if self.state.is_hidden(id) {
                    items.push((MenuItem::HideFolder(id, false), "menu-show-folder", "Show in folder list"));
                } else {
                    items.push((MenuItem::HideFolder(id, true), "menu-hide-folder", "Hide folder"));
                }
            }
            MenuAbout::Columns => {
                let chosen = columns::ALL.into_iter().filter(|c| *c != Column::Subject);
                items.extend(chosen.map(|c| (MenuItem::ToggleColumn(c), c.menu_name(), c.title())));
                items.push((MenuItem::DefaultColumns, "menu-columns-default", "Restore default columns"));
            }
            MenuAbout::Account(id) => {
                items.push((MenuItem::NewFolder(id, None), "menu-new-folder", "New folder…"));
                items.push((MenuItem::SyncAccount(id), "menu-sync", "Sync now"));
                items.push((MenuItem::AccountSettings(id), "menu-account", "Account and signature…"));
                items.push((MenuItem::Rules(id, None), "menu-rules", "Mail rules…"));
                if self.state.can_step_account(id, -1) {
                    items.push((MenuItem::StepAccount(id, -1), "menu-account-up", "Move up"));
                }
                if self.state.can_step_account(id, 1) {
                    items.push((MenuItem::StepAccount(id, 1), "menu-account-down", "Move down"));
                }
                if self.state.reveals_hidden(id) {
                    items.push((MenuItem::RevealHidden(id), "menu-reveal-hidden", "Leave hidden folders out"));
                } else if self.state.hidden_count(id) > 0 && !self.state.account_closed(id) {
                    items.push((MenuItem::RevealHidden(id), "menu-reveal-hidden", "Show hidden folders"));
                }
            }
        }
        items
    }

    pub(super) fn run_menu_item(&mut self, item: MenuItem, window: &mut Window, cx: &mut Context<Self>) {
        let targets = std::mem::take(&mut self.menu_targets);
        if self.menu.take().is_some_and(|menu| menu.about == MenuAbout::Messages) && targets != self.state.selection() {
            self.state.status = Status::Error("The selection changed. Open the menu again.".into());
            return cx.notify();
        }
        match item {
            MenuItem::Reply => self.start_compose(ComposeKind::Reply, cx),
            MenuItem::ReplyAll => self.start_compose(ComposeKind::ReplyAll, cx),
            MenuItem::Forward => self.start_compose(ComposeKind::Forward, cx),
            MenuItem::ToggleRead => self.toggle_read(&ToggleRead, window, cx),
            MenuItem::ToggleFlag => self.toggle_flag(&ToggleFlag, window, cx),
            MenuItem::Archive => self.archive_message(&ArchiveMessage, window, cx),
            MenuItem::Spam => self.toggle_spam(cx),
            MenuItem::Snooze | MenuItem::Move => {
                // The folders or times are listed with the mail: bring it back on screen first.
                if !self.show_mail_pane(cx) {
                    return cx.notify();
                }
                self.menu_targets = targets;
                self.snooze_menu = item == MenuItem::Snooze;
                self.move_menu = item == MenuItem::Move;
                self.scroll_to_picker();
            }
            MenuItem::Delete => self.delete_message(&DeleteMessage, window, cx),
            MenuItem::OpenWindow => self.pop_out_selected(cx),
            MenuItem::Print => self.print_open_mail(cx),
            MenuItem::ReadAloud => self.toggle_read_aloud(cx),
            MenuItem::CopyText => self.copy_text(&CopyText, window, cx),
            MenuItem::SaveEml | MenuItem::ViewSource => {
                if let Some(id) = self.state.selected().map(|m| m.id).filter(|_| self.state.selection_len() == 1) {
                    if item == MenuItem::SaveEml { self.save_eml(id, cx) } else { self.view_source_of(id, cx) }
                }
            }
            MenuItem::ToggleColumn(column) => self.toggle_column(column),
            MenuItem::DefaultColumns => self.default_columns(),
            MenuItem::MarkFolderRead(folder) => self.engine.send(Command::MarkFolderRead(folder)),
            MenuItem::Rules(account, sender) => self.open_rules(account, sender, cx),
            MenuItem::StepFolder(folder, by) => self.step_folder(folder, by, cx),
            MenuItem::StepAccount(account, by) => self.step_account(account, by, cx),
            MenuItem::HideFolder(folder, hide) => self.hide_folder(folder, hide, cx),
            MenuItem::RevealHidden(account) => self.reveal_hidden(account),
            MenuItem::NewFolder(account, parent) => {
                let parent = parent.and_then(|id| self.state.folder(id)).map(|f| (f.id, f.display_name()));
                self.ask_folder(FolderAsk::New { account, parent }, cx);
            }
            MenuItem::RenameFolder(folder) => {
                if let Some(f) = self.state.folder(folder).filter(|f| f.selectable && f.role.is_none()) {
                    self.ask_folder(FolderAsk::Rename { folder: f.clone() }, cx);
                }
            }
            MenuItem::DeleteFolder(folder) => {
                if let Some(f) = self.state.folder(folder).filter(|f| f.selectable && f.role.is_none()) {
                    let ask = FolderAsk::Delete { folder: f.clone(), to_trash: self.goes_to_trash(f) };
                    self.ask_folder(ask, cx);
                }
            }
            MenuItem::SyncAccount(account) => self.engine.send(Command::SyncAccount(account)),
            MenuItem::AccountSettings(account) => self.open_account(account, cx),
        }
        cx.notify();
    }

    /// Show the open mail on the right again, where Drafts, the Outbox, the snoozed mail or a
    /// message being written is now. `false`: writing stays, as closing it would lose something.
    fn show_mail_pane(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(compose) = self.compose.as_deref().cloned()
            && !compose.update(cx, |c, cx| c.set_aside(cx))
        {
            return false;
        }
        self.show_drafts = false;
        self.show_outbox = false;
        self.show_snoozed = false;
        self.confirm_draft_delete = None;
        self.confirm_outbox_delete = None;
        true
    }

    /// The folder list and the snooze times sit above the text of the mail: go back up to them.
    pub(super) fn scroll_to_picker(&self) {
        self.reading_scroll.set_offset(gpui::point(px(0.), px(0.)));
    }

    /// Close the folder list and the snooze times: what they belong to leaves the screen.
    pub(super) fn close_pickers(&mut self) {
        self.move_menu = false;
        self.snooze_menu = false;
    }

    /// Does mail of this folder go to Trash when the folder is deleted? Not when the
    /// account has no Trash, or the folder already sits inside it.
    pub(super) fn goes_to_trash(&self, folder: &rustle_domain::Folder) -> bool {
        let Some(tree) = self.state.accounts.iter().find(|t| t.account.id == folder.account_id) else { return false };
        tree.folders.iter().find(|f| f.role == Some(FolderRole::Trash) && f.selectable).is_some_and(|trash| {
            let delimiter = trash.delimiter.clone().unwrap_or_default();
            delimiter.is_empty() || !folder.path.starts_with(&format!("{}{delimiter}", trash.path))
        })
    }

    pub(super) fn render_menu(&self, menu: ContextMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("context-menu")
            .debug_selector(|| "context-menu".into())
            .occlude()
            .flex()
            .flex_col()
            .min_w(scaled(if menu.about == MenuAbout::Columns { 190. } else { 240. }))
            .p_1()
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::bar())
            .shadow_lg()
            .text_sm();
        let mut group = None;
        for (item, name, text) in self.menu_items(menu.about) {
            let look = Look::of(item, text);
            if group.replace(look.group).is_some_and(|before| before != look.group) {
                list = list.child(menu_line());
            }
            // A line that switches something on and off has a check mark in front.
            let mark = match item {
                MenuItem::ToggleColumn(column) => Some(self.layout.columns.shows(column)),
                _ => None,
            };
            list = list.child(
                div()
                    .id(name)
                    .debug_selector(move || name.to_string())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(scaled(9.))
                    .h(scaled(26.))
                    .px_2()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_color(if look.danger { Theme::error() } else { Theme::text() })
                    .hover(|s| s.bg(Theme::hover()))
                    .when_some(mark, |d, on| {
                        d.child(
                            div()
                                .debug_selector(move || format!("{name}-{}", if on { "on" } else { "off" }))
                                .flex_none()
                                .w(scaled(9.))
                                .text_color(Theme::accent())
                                .child(if on { "✓" } else { "" }),
                        )
                    })
                    .when_some(look.icon, |d, (drawing, color)| {
                        d.child(
                            div()
                                .debug_selector(move || format!("{name}-icon"))
                                .flex_none()
                                .child(icon(drawing, 15., color)),
                        )
                    })
                    .child(div().flex_1().child(text))
                    .when(!look.key.is_empty(), |d| {
                        d.child(
                            div()
                                .debug_selector(move || format!("{name}-key"))
                                .flex_none()
                                .pl(scaled(9.))
                                .text_xs()
                                .font_family(Theme::mono_family())
                                .text_color(Theme::muted())
                                .child(look.key),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.menu == Some(menu) {
                            this.run_menu_item(item, window, cx);
                        }
                    })),
            );
        }
        let close = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.menu = None;
            cx.notify();
        });
        div()
            .id("menu-backdrop")
            .debug_selector(|| "menu-backdrop".into())
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, close)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                    this.menu = None;
                    cx.notify();
                }),
            )
            .child(gpui::anchored().position(menu.at).snap_to_window_with_margin(px(8.)).child(list))
    }

    pub(super) fn close_menu(&mut self, _: &CloseMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.link_warning.is_some() {
            self.close_link_warning(false, cx);
        } else if self.unsubscribe_ask.is_some() {
            self.close_unsubscribe(false, cx);
        } else if self.keys_open {
            self.keys_open = false;
            cx.notify();
        } else if self.menu.take().is_some() {
            cx.notify();
        } else if self.move_menu || self.snooze_menu {
            self.move_menu = false;
            self.snooze_menu = false;
            cx.notify();
        } else if self.text_sel.take().is_some() {
            cx.notify();
        } else if self.state.clear_marks() {
            self.after_selection(None, cx);
        }
    }

    /// The folder list under "Move to…".
    /// The folder or time picker can outlive a row removed in another window.
    pub(super) fn picker_still_applies(&mut self, cx: &mut Context<Self>) -> bool {
        if std::mem::take(&mut self.menu_targets) == self.state.selection() {
            return true;
        }
        self.state.status = Status::Error("The selection changed. Open the menu again.".into());
        cx.notify();
        false
    }

    pub(super) fn render_move_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let targets = self.state.move_targets();
        let mut menu = div()
            .id("move-menu")
            .flex()
            .flex_col()
            .min_w(scaled(220.))
            .max_h(scaled(420.))
            .overflow_y_scroll()
            .p_1()
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::bar())
            .text_sm();
        if targets.is_empty() {
            menu = menu.child(div().px_2().py_1().text_color(Theme::muted()).child("No other folders"));
        }
        for f in targets {
            let id = f.id;
            let path = f.path.clone();
            menu = menu.child(
                div()
                    .id(("move-to", id.0 as u64))
                    .debug_selector(move || format!("move-to-{path}"))
                    .h(scaled(26.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .pl(px(8. + f.depth() as f32 * 14.))
                    .pr_2()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.move_selected_to(id, cx)))
                    .child(div().truncate().child(f.display_name())),
            );
        }
        menu
    }
}
