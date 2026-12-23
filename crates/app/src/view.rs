//! The main window, "Night" design: title bar, folder sidebar, one-line message
//! list, reading pane, optional activity log and a status bar.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, Context, DragMoveEvent, Entity, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window, actions, div,
    prelude::FluentBuilder, px, uniform_list,
};
use rustle_domain::{
    AccountId, AttachmentInfo, AuthKind, BodyLine, DraftId, FolderId, FolderRole, MessageBody, MessageId,
    MessageSummary, SavedDraft,
};
use rustle_engine::Command;
use rustle_storage::Store;
use rustle_telemetry::LogBuffer;

use crate::account_form::{AccountForm, FormEvent, Mode};
use crate::body_window::Piece;
use crate::calendar_view::{CalendarView, ModeChanged, OpenEventForm};
use crate::columns::{self, Column};
use crate::compose::{ComposeEvent, ComposeView};
use crate::compose_logic::{ComposeKind, seed};
use crate::contacts_view::{ContactsEvent, ContactsView};
use crate::event_form::EventForm;
use crate::folder_dialog::{FolderAsk, FolderDialog, FolderDialogEvent};
use crate::folder_prefs::{FolderKey, FolderPrefs};
use crate::icons::{Icon, icon};
use crate::input::{Changed, TextInput};
use crate::layout::{HANDLE, Layout, LayoutFile};
use crate::link::EngineLink;
use crate::lock::{PasswordAsk, PasswordDialog, PasswordDialogEvent, Security};
use crate::selection::{self, TextPos, TextSelection};
use crate::settings::{Settings, SettingsFile};
use crate::settings_view::{SettingsEvent, SettingsView};
use crate::state::{BodyView, ListFooter, MailState, SpamAction, Status, ThreadRow};
use crate::theme::{Theme, scaled};

mod account_edits;
mod actions;
mod agenda;
mod away;
mod columns_row;
mod compose_window;
mod copy_text;
mod delete;
mod event_dialog;
mod forward_check;
mod invite;
mod keys;
mod mail_file;
mod message_row;
mod notice_buttons;
mod office;
mod open_view;
mod outbox;
mod overlays;
mod pdf_big;
mod pdf_preview;
use pdf_preview::PdfView;
#[cfg(test)]
use pdf_preview::{PDF_PAGE_W, PDF_THUMB_W, PdfShown};
mod picture_check;
mod print;
mod problem_card;
pub(crate) use problem_card::card_tile;
mod quick_filter;
mod read_aloud;
mod reader;
mod save_as;
pub use reader::{quit_from_anywhere, set_main_window};
mod activity;
mod body;
mod dialogs;
mod drag;
mod format;
mod frame;
mod link_hover;
mod list;
mod log_panel;
mod mail_actions;
mod menu;
mod menu_look;
mod reading_pane;
mod reminders;
mod remove_account;
mod rules_host;
mod safe_link;
mod saved_searches;
mod scam;
mod screens;
mod search;
mod search_bar;
mod search_panel;
mod search_suggest;
mod settings_host;
mod sidebar;
mod snooze;
mod subject_line;
mod support_bundle;
mod tags;
mod taskbar;
mod top_bar;
mod undo_send;
mod unsubscribe;
mod update_card;
mod web;
mod web_calendars;
mod window_place;
mod writing;
mod zoom;
pub(crate) use actions::tip_box;
use body::BodyLayouts;
use drag::DragGhost;
pub use drag::DraggedMessage;
use format::{format_date, format_date_long, image_format, is_pdf};
pub(crate) use format::{human_size, initials};
pub use frame::ResizeHandle;
pub use frame::window_title;
use frame::{STATUS_BAR_H, hint_button, resize_handle};
use menu::{ContextMenu, MenuAbout, MenuItem};
use open_view::Open;

pub use away::Locked;
pub(crate) use away::hide_deferred_window;
pub(crate) use copy_text::{clear_own_clipboard, write_clipboard};
use message_row::{message_row, one_line, shown_subject};
pub use read_aloud::{let_go_of_voice, stop_reading};
pub use taskbar::{remove_taskbar_badge, show_unread_on_taskbar};
pub use top_bar::OWN_TITLE_BAR;
pub use web::WebMaker;

actions!(
    rustle,
    [
        OpenMailFile,
        ViewSource,
        SyncAll,
        ToggleActivity,
        OpenSettings,
        Quit,
        SelectNext,
        SelectPrev,
        OpenThread,
        CloseThread,
        SelectFirst,
        SelectLast,
        ExtendDown,
        ExtendUp,
        SelectAll,
        MarkAllRead,
        NextFolder,
        PrevFolder,
        ToggleRead,
        ToggleFlag,
        NewMessage,
        Reply,
        ReplyAll,
        Forward,
        DeleteMessage,
        UndoDelete,
        AnswerDeleteYes,
        AnswerDeleteNo,
        KeepRustleOpen,
        ArchiveMessage,
        OpenMoveMenu,
        OpenSnoozeMenu,
        CloseMenu,
        CopyText,
        FocusSearch,
        ClearSearch,
        SearchToList,
        ShowMail,
        ShowCalendar,
        ShowContacts,
        NextUnread,
        ShowKeys,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

/// How often the clock is compared with the calendar's reminders.
const REMINDER_CHECK: Duration = Duration::from_secs(20);
const REMINDER_FIRST_CHECK: Duration = Duration::from_secs(2);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("MailView");
    // Plain letters and list arrows must not fire while typing in a text field.
    let letters = Some("MailView && !TextInput && !TextArea");
    // Keys that write, delete or move mail: only where the mail is on screen, not on the
    // Calendar or Contacts screen. (`MailScreen` is set by `MailView::key_context`.)
    let mail = Some("MailView && MailScreen && !TextInput && !TextArea");
    let mail_ctrl = Some("MailView && MailScreen");
    vec![
        KeyBinding::new("f5", SyncAll, ctx),
        KeyBinding::new("ctrl-`", ToggleActivity, ctx),
        KeyBinding::new("escape", log_panel::ClearLogSearch, Some("LogSearch")),
        KeyBinding::new("ctrl-,", OpenSettings, ctx),
        KeyBinding::new("down", SelectNext, mail),
        KeyBinding::new("j", SelectNext, mail),
        KeyBinding::new("up", SelectPrev, mail),
        KeyBinding::new("k", SelectPrev, mail),
        KeyBinding::new("right", OpenThread, mail),
        KeyBinding::new("left", CloseThread, mail),
        KeyBinding::new("shift-down", ExtendDown, mail),
        KeyBinding::new("shift-up", ExtendUp, mail),
        KeyBinding::new("ctrl-a", SelectAll, mail),
        KeyBinding::new("home", SelectFirst, mail),
        KeyBinding::new("end", SelectLast, mail),
        KeyBinding::new("alt-down", NextFolder, mail_ctrl),
        KeyBinding::new("alt-up", PrevFolder, mail_ctrl),
        KeyBinding::new("u", ToggleRead, mail),
        KeyBinding::new("shift-u", MarkAllRead, mail),
        KeyBinding::new("f", ToggleFlag, mail),
        KeyBinding::new("n", NextUnread, mail),
        KeyBinding::new("shift-/", ShowKeys, letters),
        KeyBinding::new("?", ShowKeys, letters),
        KeyBinding::new("f1", ShowKeys, ctx),
        KeyBinding::new("shift-/", ShowKeys, Some("KeyList")),
        KeyBinding::new("?", ShowKeys, Some("KeyList")),
        KeyBinding::new("f1", ShowKeys, Some("KeyList")),
        KeyBinding::new("escape", CloseMenu, Some("KeyList")),
        KeyBinding::new("escape", CloseMenu, Some("MailOverlay")),
        KeyBinding::new("ctrl-=", ZoomIn, ctx),
        KeyBinding::new("ctrl-+", ZoomIn, ctx),
        KeyBinding::new("ctrl--", ZoomOut, ctx),
        KeyBinding::new("ctrl-0", ZoomReset, ctx),
        KeyBinding::new("ctrl-n", NewMessage, ctx),
        KeyBinding::new("ctrl-o", OpenMailFile, ctx),
        KeyBinding::new("ctrl-u", ViewSource, mail_ctrl),
        KeyBinding::new("c", NewMessage, mail),
        KeyBinding::new("ctrl-r", Reply, mail_ctrl),
        KeyBinding::new("r", Reply, mail),
        KeyBinding::new("ctrl-shift-r", ReplyAll, mail_ctrl),
        KeyBinding::new("ctrl-f", Forward, mail_ctrl),
        KeyBinding::new("ctrl-z", UndoDelete, mail),
        KeyBinding::new("delete", DeleteMessage, mail),
        KeyBinding::new("ctrl-d", DeleteMessage, mail),
        KeyBinding::new("a", ArchiveMessage, mail),
        KeyBinding::new("enter", AnswerDeleteYes, Some("DeleteQuestion && !TextInput && !TextArea")),
        KeyBinding::new("escape", AnswerDeleteNo, Some("DeleteQuestion")),
        KeyBinding::new("escape", KeepRustleOpen, Some("CloseQuestion")),
        KeyBinding::new("e", ArchiveMessage, mail),
        KeyBinding::new("m", OpenMoveMenu, mail),
        KeyBinding::new("b", OpenSnoozeMenu, mail),
        KeyBinding::new("escape", CloseMenu, letters),
        KeyBinding::new("ctrl-c", CopyText, mail),
        KeyBinding::new("ctrl-e", FocusSearch, ctx),
        KeyBinding::new("ctrl-shift-k", quick_filter::FocusQuickFilter, mail_ctrl),
        KeyBinding::new("/", FocusSearch, letters),
        KeyBinding::new("escape", ClearSearch, Some("SearchBox")),
        KeyBinding::new("enter", SearchToList, Some("SearchBox")),
        KeyBinding::new("down", search_suggest::SuggestDown, Some("SearchBox")),
        KeyBinding::new("up", search_suggest::SuggestUp, Some("SearchBox")),
        KeyBinding::new("ctrl-1", ShowMail, ctx),
        KeyBinding::new("ctrl-2", ShowCalendar, ctx),
        KeyBinding::new("ctrl-3", ShowContacts, ctx),
        KeyBinding::new("ctrl-q", Quit, None),
    ]
    .into_iter()
    .chain(pdf_big::key_bindings())
    .chain(read_aloud::key_bindings())
    .chain(remove_account::key_bindings())
    .chain(tags::key_bindings(mail))
    .collect()
}

/// The big screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Mail,
    Calendar,
    Contacts,
}

pub struct MailView {
    state: MailState,
    engine: EngineLink,
    logs: LogBuffer,
    log_seen: u64,
    log_filter: log_panel::LogFilter,
    layout: Layout,
    /// Sidebar and list widths that fit the current window (see `Layout::fit`).
    fitted: (f32, f32),
    /// The columns of the mail list that fit the list as it is now.
    list_fit: columns::Fit,
    /// The mail whose subject is shown whole above it (see `view/subject_line.rs`).
    whole_subject: Option<MessageId>,
    layout_file: LayoutFile,
    layout_dirty: bool,
    /// The folder that was open last time (kept in the store with the folder list, `folder_prefs.rs`).
    last_folder: Option<FolderKey>,
    folder_list_save: sidebar::FolderListSave,
    list_scroll: UniformListScrollHandle,
    focus: FocusHandle,
    form: Option<Open<AccountForm>>,
    form_attempt: Option<rustle_engine::setup::SetupAttempt>,
    compose: Option<Open<ComposeView>>,
    /// Messages written in windows of their own.
    popped: Vec<compose_window::Popped>,
    move_menu: bool,
    /// How much of the row of buttons above a mail fits in the reading pane.
    action_shape: actions::Shape,
    /// The row of buttons of this frame.
    action_row: Vec<actions::Group>,
    /// The button the mouse is on, and the button whose tip is showing.
    action_hover: Option<&'static str>,
    action_tip: Option<&'static str>,
    /// The rest of the mouse on a button that ends with its tip. Dropping it ends the wait.
    action_tip_wait: Option<gpui::Task<()>>,
    /// The Snooze button's list of return times is open.
    snooze_menu: bool,
    /// Snoozed mail and when each comes back (Unix seconds), soonest first.
    snoozed: Vec<(MessageSummary, i64)>,
    /// The reading pane shows the snoozed mail.
    show_snoozed: bool,
    /// The next page of the list is asked for and not shown yet.
    more_scheduled: bool,
    /// Messages started and not sent, newest first.
    drafts: Vec<SavedDraft>,
    local_only_drafts: std::collections::HashSet<DraftId>,
    /// The reading pane shows the list of drafts.
    show_drafts: bool,
    /// The draft whose delete button was clicked once.
    confirm_draft_delete: Option<DraftId>,
    /// Mail that was sent off and is not out yet, oldest first.
    outbox: Vec<rustle_domain::OutboxItem>,
    /// The reading pane shows the outbox.
    show_outbox: bool,
    /// Rustle draws the title bar and the window buttons itself (Windows).
    own_title_bar: bool,
    undo_send: Option<undo_send::UndoSend>,
    /// Admission to the Outbox belongs to one window, even when Undo is off.
    reader_send: Option<(AccountId, reader::Submission)>,
    reader_rejection: Option<Status>,
    confirm_outbox_delete: Option<rustle_domain::OutboxId>,
    /// Text marked with the mouse in the open message.
    text_sel: Option<(MessageId, TextSelection)>,
    /// The mouse went down on the message text and is still held.
    text_dragging: bool,
    /// Where each text line of the open message was drawn in the last frame.
    body_layouts: BodyLayouts,
    /// Line heights of the open message, for drawing only the lines near the screen.
    line_window: Rc<RefCell<crate::body_window::Measured>>,
    /// `RUSTLE_DRAW_ALL_LINES=1`: always draw every line of a message.
    pub draw_all_lines: bool,
    reading_scroll: gpui::ScrollHandle,
    /// The message the reading pane showed last, to start a new one at its top.
    reading_shown: Option<MessageId>,
    read_timer: Option<(MessageId, gpui::Task<()>)>,
    minimized: bool,
    /// Decoded pictures of the open message, with their size in pixels.
    pictures: HashMap<String, (Arc<gpui::Image>, (f32, f32))>,
    /// Pictures already checked and found undrawable (SVG, bomb, bad bytes), keyed by bytes Arc.
    undrawable_pictures: HashMap<String, Arc<Vec<u8>>>,
    /// Virus checks of the open message's pictures; only passed ones are drawn.
    picture_checks: picture_check::PictureChecks,
    picture_worker: Option<picture_check::PictureWorker>,
    /// Virus checks of the attachments forwards carry along, by original mail.
    forward_checks: forward_check::ForwardChecks,
    /// The page pictures the web view was last given (see `sync_web`).
    web_pictures: Vec<String>,
    /// Cached `Page` sent to the web view so steady-state frames avoid rebuilding `Page.files`.
    web_page_cache: Option<web::CachedPage>,
    /// PDF previews of the open message, by attachment index.
    pdfs: HashMap<(MessageId, usize), PdfView>,
    /// Previews of Word and Excel attachments of the open message.
    office: HashMap<(MessageId, usize), office::OfficeView>,
    /// Single sequential background worker for Office attachment previews of the open mail.
    office_task: Option<office::OfficeTask>,
    /// The PDF page that is shown big, over the window.
    pdf_big: Option<pdf_big::PdfBig>,
    /// How far the big PDF page is scrolled.
    pdf_big_scroll: gpui::ScrollHandle,
    /// Holds the keyboard while a PDF page is shown big.
    pdf_big_focus: FocusHandle,
    search: Entity<TextInput>,
    _search_sub: Subscription,
    /// The words box of the quick filter bar.
    quick_text: Entity<TextInput>,
    _quick_sub: Subscription,
    _quit_sub: Subscription,
    /// Quit was asked for while a web view was still being made: the app stops right after.
    quit_wanted: bool,
    /// The window the web view sits in, for closing it once the web view is there.
    web_window: Option<gpui::AnyWindowHandle>,
    /// The app was told to stop from here (tests look at this).
    #[cfg(test)]
    pub(crate) has_quit: bool,
    /// Searches kept in the folder list.
    saved_searches: Vec<rustle_storage::SavedSearch>,
    search_panel: search_panel::SearchPanel,
    /// Goes up with every change of the search text; a search that finishes for an older text is dropped.
    search_round: u64,
    /// Goes up with every change of the quick filter; stale background filter results are dropped.
    quick_filter_round: u64,
    /// Focus to move to on the next frame (render has the window, event handlers may not).
    pending_focus: Option<FocusHandle>,
    pub screen: Screen,
    calendar: Entity<CalendarView>,
    contacts: Entity<ContactsView>,
    _contacts_sub: Subscription,
    _calendar_sub: Subscription,
    _calendar_mode_sub: Subscription,
    /// The dialog to subscribe to a web calendar.
    web_form: Option<Open<crate::web_calendar_form::WebCalendarForm>>,
    _web_request_sub: Subscription,
    event_form: Option<Open<EventForm>>,
    pub settings: Settings,
    settings_file: SettingsFile,
    /// Where the log files are, for a support bundle. `None` in tests.
    log_dir: Option<std::path::PathBuf>,
    /// `oauth_clients.toml`, for the sign-in boxes in Settings (not in the demo).
    oauth_file: Option<std::path::PathBuf>,
    settings_view: Option<Open<SettingsView>>,
    /// Redraws when Windows switches between light and dark mode.
    _appearance_sub: Option<Subscription>,
    /// Hides the web link tooltip when the window loses focus (Alt+Tab).
    _activation_sub: Option<Subscription>,
    /// The right-click menu that is open.
    menu: Option<ContextMenu>,
    menu_targets: Vec<MessageId>,
    /// The list of recent problems, opened from the status bar.
    notices_open: bool,
    /// The list of keys (`?`) is shown.
    keys_open: bool,
    /// How big the open mail is drawn (Ctrl and + / -).
    zoom: zoom::Zoom,
    folder_dialog: Option<Open<FolderDialog>>,
    /// A web link held back by the safe-links check, waiting for the user's choice.
    link_warning: Option<safe_link::LinkWarning>,
    /// Tests: web links land here instead of in the browser.
    #[cfg(test)]
    opened_links: Option<Vec<String>>,
    problems: problem_card::Problems,
    removal: remove_account::Removal,
    /// The Unsubscribe card: for which mail, and how.
    unsubscribe_ask: Option<(MessageId, unsubscribe::Way)>,
    /// Mail whose scam warning the user hid with "Not a scam" (until Rustle restarts).
    scam_dismissed: Rc<RefCell<std::collections::HashSet<MessageId>>>,
    rules_dialog: Option<Open<crate::rules_dialog::RulesDialog>>,
    /// The database key and where it is kept; `None` in the demo.
    security: Option<Security>,
    /// Lock when away (main window only).
    away: away::AwayWatch,
    password_dialog: Option<Open<PasswordDialog>>,
    /// The newest mail of each "new mail" notice still worth a click, by the notice's tag.
    noticed: HashMap<String, rustle_domain::NewMail>,
    /// Every mail a new-mail notice is about, for its buttons.
    notice_mail: HashMap<String, (u64, Vec<MessageId>)>,
    /// The unread count the window title shows now.
    title_unread: Option<u32>,
    /// Calendar reminders: planned, on screen, snoozed and dismissed.
    reminders: crate::reminders::Reminders,
    /// How often the reminders were checked; the calendar is read again every so many checks.
    reminder_checks: u32,
    /// Generation counter for background reminder planning so stale scans are ignored.
    reminder_plan_gen: u64,
    /// Tests set the time here. `None` means the computer's clock.
    pub fixed_now: Option<chrono::NaiveDateTime>,
    /// The invitation card of the open mail, read once per mail.
    invite_shown: RefCell<Option<(MessageId, Option<invite::InviteShown>)>>,
    invite_confirm: invite::InviteConfirm,
    /// This is a window for one mail (opened with a double-click), not the main window.
    reader: bool,
    /// The one-mail windows that are open. The main window passes engine events on to them.
    readers: Vec<(MessageId, gpui::WindowHandle<MailView>)>,
    /// Windows that show a mail's source or an opened mail file.
    text_windows: Vec<gpui::WindowHandle<mail_file::TextWindow>>,
    /// Waiting for an approved picture download or scan before taking the print snapshot.
    pending_print: Option<MessageId>,
    before_print: Option<Status>,
    print_timer: Option<gpui::Task<()>>,
    /// Open print preview windows, closed on quit or lock.
    print_windows: Vec<gpui::WindowHandle<print::PrintView>>,
    /// In a one-mail window: the main window, to tell it when the mail was deleted or moved here.
    main: Option<gpui::WeakEntity<MailView>>,
    /// This one-mail window has told the main window that its mail is gone.
    told_main: bool,
    /// Makes the web view that shows HTML mail in its original look. `None`: clean view only.
    web_maker: Option<WebMaker>,
    web: web::Web,
    held_delete: Option<delete::HeldDelete>,
    /// The mail the web view shows in this frame (the reading pane then draws no text for it).
    web_shows: Option<MessageId>,
    /// The dark version of the page last shown, made once: (mail, page it came from, dark page).
    dark_page: Option<(MessageId, std::sync::Arc<str>, std::sync::Arc<str>)>,
    /// The look the user picked on the open mail itself; it counts for that mail only.
    look_choice: Option<(MessageId, crate::settings::MailLook)>,
    /// True while an update binary swap is running in the background.
    updating: bool,
    installing: activity::Installing,
}

impl MailView {
    pub fn new(
        store: Store,
        engine: EngineLink,
        logs: LogBuffer,
        layout_file: LayoutFile,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(store, engine, logs, layout_file, None, cx)
    }

    #[expect(clippy::too_many_lines, reason = "sets up every part of the window once; split when it next grows")]
    fn build(
        store: Store,
        engine: EngineLink,
        logs: LogBuffer,
        layout_file: LayoutFile,
        only: Option<MessageId>,
        cx: &mut Context<Self>,
    ) -> Self {
        if only.is_none() {
            Self::start_background_work(&engine, cx);
        } else {
            Self::follow_main_lock(cx);
        }
        let layout = layout_file.0.as_deref().map(Layout::load).unwrap_or_default();
        let search = cx.new(|cx| TextInput::new("Search all mail", 0, cx).named("Search all mail").bare());
        let (quick_text, quick_sub) = quick_filter::text_box(cx);
        let log_filter = log_panel::LogFilter::new(cx);
        let search_sub = cx.subscribe(&search, |this: &mut Self, input, _: &Changed, cx| {
            let query = input.read(cx).text().to_string();
            this.move_menu = false;
            this.search_typed(query, cx);
        });
        // Ctrl+Q and the restart after an update do not ask the windows whether they may close.
        let quit_sub = cx.on_app_quit(|this: &mut Self, cx| {
            this.before_quit(cx);
            async {}
        });
        let calendar = cx.new(|cx| CalendarView::new(store.clone(), cx));
        let calendar_sub = cx
            .subscribe(&calendar, |this: &mut Self, _, ev: &OpenEventForm, cx| this.open_event_form(ev.0.clone(), cx));
        let contacts = cx.new(|cx| ContactsView::new(store.clone(), cx));
        let contacts_sub = cx.subscribe(&contacts, |this: &mut Self, _, ev: &ContactsEvent, cx| match ev {
            ContactsEvent::BookChanged => {
                this.state.refresh_contact_filter();
                cx.notify();
            }
            ContactsEvent::Write(to, account) => {
                let blocked = this.compose.is_some();
                this.contacts.update(cx, |c, cx| c.set_write_blocked_by_draft(blocked, cx));
                if blocked {
                    return;
                }
                this.show_screen(Screen::Mail, cx);
                this.compose_from(ComposeKind::New, Some(to.clone()), *account, cx);
            }
            ContactsEvent::ShowMail(address) => {
                this.show_screen(Screen::Mail, cx);
                this.state.set_search_place(crate::state::SearchPlace::All);
                let address = format!("with:{address}");
                this.search.update(cx, |input, cx| input.set_text(address, cx));
            }
        });
        // Month or week: remembered for the next time.
        let calendar_mode_sub = cx.subscribe(&calendar, |this: &mut Self, _, ev: &ModeChanged, cx| {
            this.settings.calendar_mode = ev.0;
            this.save_settings(cx);
        });
        let web_request_sub = cx.subscribe(&calendar, |this: &mut Self, _, ev, cx| this.web_calendar_request(ev, cx));
        let (state, last_folder, can_save) = match only {
            Some(message) => (MailState::single(store.clone(), message), None, false),
            None => {
                let (FolderPrefs { collapsed, order, last_folder, hidden, colours }, can_save) =
                    FolderPrefs::load(&store, layout_file.0.as_deref());
                contacts.update(cx, |c, cx| c.set_colours(colours.clone(), cx));
                let mut state = MailState::arranged(store.clone(), collapsed, order, hidden);
                state.colours = colours;
                (state, last_folder, can_save)
            }
        };
        Self {
            state,
            engine,
            logs,
            log_seen: 0,
            fitted: (layout.sidebar_w, layout.list_w),
            layout,
            layout_file,
            list_fit: columns::Fit::default(),
            whole_subject: None,
            layout_dirty: false,
            last_folder,
            folder_list_save: if can_save { Default::default() } else { sidebar::FolderListSave::Never },
            list_scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            form: None,
            form_attempt: None,
            compose: None,
            popped: Vec::new(),
            move_menu: false,
            action_shape: actions::Shape::default(),
            action_row: Vec::new(),
            action_hover: None,
            action_tip: None,
            action_tip_wait: None,
            snooze_menu: false,
            snoozed: store.snoozed().unwrap_or_default(),
            show_snoozed: false,
            more_scheduled: false,
            drafts: store.list_drafts().unwrap_or_default(),
            local_only_drafts: store.local_only_drafts().unwrap_or_default(),
            show_drafts: false,
            confirm_draft_delete: None,
            outbox: store.outbox_list().unwrap_or_default(),
            show_outbox: false,
            own_title_bar: top_bar::OWN_TITLE_BAR,
            undo_send: None,
            reader_send: None,
            reader_rejection: None,
            confirm_outbox_delete: None,
            text_sel: None,
            text_dragging: false,
            body_layouts: BodyLayouts::default(),
            line_window: Rc::default(),
            draw_all_lines: std::env::var_os("RUSTLE_DRAW_ALL_LINES").is_some(),
            reading_scroll: gpui::ScrollHandle::new(),
            reading_shown: None,
            read_timer: None,
            minimized: false,
            pictures: HashMap::new(),
            undrawable_pictures: HashMap::new(),
            picture_checks: HashMap::new(),
            picture_worker: None,
            forward_checks: HashMap::new(),
            web_pictures: Vec::new(),
            web_page_cache: None,
            pdfs: HashMap::new(),
            office: HashMap::new(),
            office_task: None,
            pdf_big: None,
            pdf_big_scroll: gpui::ScrollHandle::new(),
            pdf_big_focus: cx.focus_handle(),
            saved_searches: Self::load_saved_searches(&store),
            search_panel: search_panel::SearchPanel { empty: true, ..Default::default() },
            search,
            _search_sub: search_sub,
            quick_text,
            log_filter,
            _quick_sub: quick_sub,
            _quit_sub: quit_sub,
            quit_wanted: false,
            web_window: None,
            #[cfg(test)]
            has_quit: false,
            search_round: 0,
            quick_filter_round: 0,
            pending_focus: None,
            screen: Screen::Mail,
            calendar,
            contacts,
            _contacts_sub: contacts_sub,
            _calendar_sub: calendar_sub,
            _calendar_mode_sub: calendar_mode_sub,
            web_form: None,
            _web_request_sub: web_request_sub,
            event_form: None,
            settings: Settings::default(),
            settings_file: SettingsFile::default(),
            log_dir: None,
            oauth_file: None,
            settings_view: None,
            _appearance_sub: None,
            _activation_sub: None,
            menu: None,
            menu_targets: Vec::new(),
            notices_open: false,
            keys_open: false,
            zoom: zoom::Zoom::default(),
            folder_dialog: None,
            link_warning: None,
            #[cfg(test)]
            opened_links: Some(Vec::new()),
            unsubscribe_ask: None,
            problems: problem_card::Problems::new(&store),
            removal: Default::default(),
            scam_dismissed: Default::default(),
            rules_dialog: None,
            security: None,
            away: Default::default(),
            password_dialog: None,
            noticed: HashMap::new(),
            notice_mail: HashMap::new(),
            title_unread: None,
            reminders: Self::stored_reminders(&store),
            reminder_checks: 0,
            reminder_plan_gen: 0,
            fixed_now: None,
            invite_shown: RefCell::new(None),
            invite_confirm: Default::default(),
            reader: only.is_some(),
            readers: Vec::new(),
            text_windows: Vec::new(),
            pending_print: None,
            before_print: None,
            print_timer: None,
            print_windows: Vec::new(),
            main: None,
            told_main: false,
            web_maker: None,
            web: web::Web::default(),
            held_delete: None,
            web_shows: None,
            dark_page: None,
            look_choice: None,
            updating: false,
            installing: Default::default(),
        }
    }

    /// What only the main window does: listen to the engine, save the layout, watch the calendar's reminders.
    fn start_background_work(engine: &EngineLink, cx: &mut Context<Self>) {
        let events = engine.events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |view, cx| {
                    // Locked: no new notices, nothing written; the unlocked app starts afresh.
                    if view.away.away.locking {
                        return;
                    }
                    let Some(event) = view.current_event(event, cx) else { return };
                    match &event {
                        rustle_engine::Event::ImagesReady { message } => view.engine.images_ready(*message),
                        rustle_engine::Event::Unsubscribed { message, .. } => view.engine.unsubscribed(*message),
                        rustle_engine::Event::Relocated { .. } => view.a_delete_ended(&[]),
                        rustle_engine::Event::RelocateFailed { messages, .. } => view.a_delete_ended(messages),
                        _ => {}
                    }
                    let edited = matches!(event, rustle_engine::Event::FolderEdited { .. })
                        .then_some(view.state.selected_folder);
                    view.state.apply_event(&event);
                    if let Some(open) = edited {
                        view.remember_sidebar(cx);
                        view.top_of_list_if_moved(open);
                    }
                    let cmds = view.state.take_pending();
                    view.send_all(cmds);
                    view.form_sees(&event, cx);
                    if matches!(event, rustle_engine::Event::AccountRemoved { .. }) {
                        view.refresh_drafts(cx);
                        view.refresh_outbox(cx);
                    }
                    if matches!(
                        event,
                        rustle_engine::Event::AccountRemoved { .. }
                            | rustle_engine::Event::SyncFinished { .. }
                            | rustle_engine::Event::FoldersRefreshed { .. }
                            | rustle_engine::Event::OlderLoaded { .. }
                    ) {
                        view.refresh_snoozed();
                    }
                    view.calendar_sees(&event, cx);
                    view.compose_sees(&event, cx);
                    view.outbox_sees(&event, cx);
                    view.undo_send_sees(&event, cx);
                    view.notice_sees(&event, cx);
                    view.reminders_see(&event, cx);
                    view.invite_sees(&event);
                    view.web_calendars_see(&event, cx);
                    view.contacts_see(&event, cx);
                    view.readers_see(&event, cx);
                    view.settings_see_update(cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Redraw the activity panel when new log lines arrive, and save the layout after a resize.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                let alive = this.update(cx, |view, cx| {
                    view.save_layout_now();
                    let latest = view.logs.latest_seq();
                    if view.layout.show_activity && latest != view.log_seen {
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

        // Calendar reminders: a first look soon after start, then every 20 seconds.
        cx.spawn(async move |this, cx| {
            let mut wait = REMINDER_FIRST_CHECK;
            loop {
                cx.background_executor().timer(wait).await;
                wait = REMINDER_CHECK;
                let beat = this.update(cx, |view, cx| {
                    if view.away.away.locking {
                        return;
                    }
                    view.reminder_beat(cx);
                    view.wake_snoozed(cx);
                });
                if beat.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn focus_handle_clone(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn sync_all(&mut self, _: &SyncAll, _: &mut Window, cx: &mut Context<Self>) {
        tracing::info!("manual sync requested");
        self.engine.send(Command::SyncAll);
        cx.notify();
    }

    fn send_all(&self, cmds: Vec<Command>) {
        for c in cmds {
            self.engine.send(c);
        }
    }
}

impl Focusable for MailView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.away.away.locking {
            self.pending_print = None;
            self.before_print = None;
            self.print_timer = None;
            self.clear_web_for_lock();
            return div().size_full().bg(Theme::bg()).into_any_element();
        }
        self.check_pdf_big();
        self.state.settle_delete_question();
        self.body_layouts.borrow_mut().clear();
        // A refresh or filter can reduce a multi-selection to one without a click.
        if self.screen == Screen::Mail && self.state.selection_len() == 1 && self.state.body == BodyView::Nothing {
            let cmds = self.state.open_selected();
            self.send_all(cmds);
        }
        // Problems the view itself put on the status line (an attachment that would
        // not save, a link that would not open) go in the notice list too.
        self.state.note_problem();
        // Another message starts at its top, not where the last one was scrolled to.
        let shown = match &self.state.body {
            BodyView::Ready(id, _) | BodyView::Loading(id) | BodyView::Failed(id, _) => Some(*id),
            BodyView::Nothing => None,
        };
        self.sync_read_timer(window, cx);
        self.sync_reading(shown, cx);
        if shown != self.reading_shown {
            self.reading_shown = shown;
            self.reading_scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
        if let Some(handle) = self.pending_focus.take() {
            window.focus(&handle, cx);
        }
        self.focus_remove_question(window, cx);
        self.focus_close_question(window, cx);
        self.use_colours(window, cx);
        // Pictures first: their checks decide what the web view may show.
        self.sync_page_pictures();
        self.sync_pictures(cx);
        self.sync_print(cx);
        self.sync_web(window, cx);
        self.sync_pdfs(cx);
        self.sync_office(cx);
        self.fitted = self.layout.fit(f32::from(window.viewport_size().width));
        let base = px(self.settings.text_size.base_px());
        if window.rem_size() != base {
            window.set_rem_size(base);
        }
        self.list_fit = self.layout.columns.fit(self.fitted.1, self.text_scale());
        self.fit_actions(window);
        if self.reader {
            // Mouse moves here count as "here" for the main window's lock, like in the main window.
            return div()
                .size_full()
                .on_mouse_move(cx.listener(|view, _, _, cx| view.mouse_seen(cx)))
                .on_scroll(cx.listener(|view, _, _, cx| view.mouse_seen(cx)))
                .on_any_mouse_down(cx.listener(|view, _, _, cx| view.mouse_seen(cx)))
                .child(self.render_reader(window, cx))
                .into_any_element();
        }
        let unread = self.state.total_unread();
        if self.title_unread != Some(unread) {
            self.title_unread = Some(unread);
            window.set_window_title(&window_title(unread));
        }
        let main = Self::tag_actions(div(), cx)
            .id("mail-view")
            .role(gpui::Role::Application)
            .aria_label(self.mail_focus_label())
            .key_context(self.key_context())
            .on_action(cx.listener(Self::answer_delete_yes))
            .on_action(cx.listener(Self::answer_delete_no))
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|view, _, _, cx| view.mouse_seen(cx)))
            .on_scroll(cx.listener(|view, _, _, cx| view.mouse_seen(cx)))
            .on_any_mouse_down(cx.listener(|view, _, _, cx| view.mouse_seen(cx)))
            .on_action(cx.listener(Self::sync_all))
            .on_action(cx.listener(Self::toggle_activity))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::next_unread))
            .on_action(cx.listener(Self::show_keys))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::zoom_reset))
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::open_thread))
            .on_action(cx.listener(Self::close_thread))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::extend_down))
            .on_action(cx.listener(Self::extend_up))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::mark_all_read))
            .on_action(cx.listener(Self::next_folder))
            .on_action(cx.listener(Self::prev_folder))
            .on_action(cx.listener(Self::toggle_read))
            .on_action(cx.listener(Self::toggle_flag))
            .on_action(cx.listener(Self::new_message))
            .on_action(cx.listener(Self::reply))
            .on_action(cx.listener(Self::reply_all))
            .on_action(cx.listener(Self::forward))
            .on_action(cx.listener(Self::delete_message))
            .on_action(cx.listener(Self::undo_delete))
            .on_action(cx.listener(Self::archive_message))
            .on_action(cx.listener(Self::open_move_menu))
            .on_action(cx.listener(Self::open_snooze_menu))
            .on_action(cx.listener(Self::close_menu))
            .on_action(cx.listener(Self::copy_text))
            .on_action(cx.listener(Self::read_aloud_key))
            .on_action(cx.listener(Self::focus_search))
            .on_action(cx.listener(Self::focus_quick_filter))
            .on_action(cx.listener(Self::show_mail))
            .on_action(cx.listener(Self::show_calendar))
            .on_action(cx.listener(Self::show_contacts))
            .on_action(cx.listener(Self::view_source))
            .on_action(cx.listener(Self::pick_mail_file))
            .on_drag_move(cx.listener(Self::on_resize))
            .flex()
            .flex_col()
            .size_full()
            .bg(Theme::bg())
            .child(self.render_title_bar(window, cx))
            .children(self.render_reminders(window, cx))
            .when(self.screen == Screen::Mail, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_side_column(cx))
                        .child(resize_handle("sidebar-handle", ResizeHandle::Sidebar))
                        .child(self.render_message_list(cx))
                        .child(resize_handle("list-handle", ResizeHandle::List))
                        .child(self.render_reading_pane(cx)),
                )
            })
            .when(self.screen == Screen::Calendar, |d| d.child(self.calendar.clone()))
            .when(self.screen == Screen::Contacts, |d| d.child(self.contacts.clone()))
            .when(self.layout.show_activity, |d| {
                d.child(resize_handle("activity-handle", ResizeHandle::Activity)).child(self.render_activity(cx))
            })
            .children(self.render_undo_send(cx))
            .child(self.render_status_bar(cx))
            .into_any_element();

        self.render_overlays(main, window, cx)
    }
}

#[cfg(test)]
mod tests;
