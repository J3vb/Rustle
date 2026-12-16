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
use rustle_telemetry::{LogBuffer, LogEntry};
use tracing::Level;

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
mod outbox;
mod pdf_big;
mod pdf_preview;
use pdf_preview::PdfView;
#[cfg(test)]
use pdf_preview::{PDF_PAGE_W, PDF_THUMB_W, PdfShown};
mod picture_check;
mod quick_filter;
mod reader;
mod save_as;
pub use reader::{quit_from_anywhere, set_main_window};
mod reminders;
mod rules_host;
mod safe_link;
mod saved_searches;
mod sidebar;
mod snooze;
mod subject_line;
mod tags;
mod taskbar;
mod undo_send;
mod unsubscribe;
mod web;
mod web_calendars;
mod window_place;
mod zoom;

pub use away::Locked;
use message_row::{message_row, one_line, shown_subject};
pub use taskbar::show_unread_on_taskbar;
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

const ACTIVITY_ROWS: usize = 400;

/// A right-click menu: where it opened and what it is about.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ContextMenu {
    at: gpui::Point<gpui::Pixels>,
    about: MenuAbout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuAbout {
    /// The selected messages.
    Messages,
    Folder(FolderId),
    Account(AccountId),
    /// The columns of the mail list.
    Columns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuItem {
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
const TITLE_BAR_H: f32 = 36.0;
const STATUS_BAR_H: f32 = 24.0;
/// The window's title: the unread mail of all inboxes comes first, so it also shows on a narrow taskbar button.
pub fn window_title(unread: u32) -> String {
    if unread == 0 { "Rustle".into() } else { format!("({unread}) Rustle") }
}

/// How long an unread message must stay open before it counts as read.
const READ_DELAY: Duration = Duration::from_millis(1500);
/// A search starts this long after the last key, so typing a word is one search and not one per letter.
pub const SEARCH_DELAY: Duration = Duration::from_millis(150);
/// How often the clock is compared with the calendar's reminders.
const REMINDER_CHECK: Duration = Duration::from_secs(20);
const REMINDER_FIRST_CHECK: Duration = Duration::from_secs(2);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("MailView");
    // Plain letters must not fire while typing in a text field.
    let letters = Some("MailView && !TextInput && !TextArea");
    // Keys that write, delete or move mail: only where the mail is on screen, not on the
    // Calendar or Contacts screen. (`MailScreen` is set by `MailView::key_context`.)
    let mail = Some("MailView && MailScreen && !TextInput && !TextArea");
    vec![
        KeyBinding::new("f5", SyncAll, ctx),
        KeyBinding::new("ctrl-`", ToggleActivity, ctx),
        KeyBinding::new("ctrl-,", OpenSettings, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("j", SelectNext, letters),
        KeyBinding::new("up", SelectPrev, ctx),
        KeyBinding::new("k", SelectPrev, letters),
        KeyBinding::new("right", OpenThread, letters),
        KeyBinding::new("left", CloseThread, letters),
        KeyBinding::new("shift-down", ExtendDown, letters),
        KeyBinding::new("shift-up", ExtendUp, letters),
        KeyBinding::new("ctrl-a", SelectAll, letters),
        KeyBinding::new("home", SelectFirst, ctx),
        KeyBinding::new("end", SelectLast, ctx),
        KeyBinding::new("alt-down", NextFolder, ctx),
        KeyBinding::new("alt-up", PrevFolder, ctx),
        KeyBinding::new("u", ToggleRead, letters),
        KeyBinding::new("shift-u", MarkAllRead, letters),
        KeyBinding::new("f", ToggleFlag, letters),
        KeyBinding::new("n", NextUnread, letters),
        KeyBinding::new("shift-/", ShowKeys, letters),
        KeyBinding::new("?", ShowKeys, letters),
        KeyBinding::new("f1", ShowKeys, ctx),
        KeyBinding::new("ctrl-=", ZoomIn, ctx),
        KeyBinding::new("ctrl-+", ZoomIn, ctx),
        KeyBinding::new("ctrl--", ZoomOut, ctx),
        KeyBinding::new("ctrl-0", ZoomReset, ctx),
        KeyBinding::new("ctrl-n", NewMessage, ctx),
        KeyBinding::new("ctrl-o", OpenMailFile, ctx),
        KeyBinding::new("ctrl-u", ViewSource, ctx),
        KeyBinding::new("c", NewMessage, mail),
        KeyBinding::new("ctrl-r", Reply, ctx),
        KeyBinding::new("r", Reply, mail),
        KeyBinding::new("ctrl-shift-r", ReplyAll, ctx),
        KeyBinding::new("ctrl-f", Forward, ctx),
        KeyBinding::new("ctrl-z", UndoDelete, letters),
        KeyBinding::new("delete", DeleteMessage, mail),
        KeyBinding::new("ctrl-d", DeleteMessage, mail),
        KeyBinding::new("a", ArchiveMessage, mail),
        KeyBinding::new("enter", AnswerDeleteYes, Some("DeleteQuestion && !TextInput && !TextArea")),
        KeyBinding::new("escape", AnswerDeleteNo, Some("DeleteQuestion")),
        KeyBinding::new("e", ArchiveMessage, mail),
        KeyBinding::new("m", OpenMoveMenu, mail),
        KeyBinding::new("b", OpenSnoozeMenu, mail),
        KeyBinding::new("escape", CloseMenu, letters),
        KeyBinding::new("ctrl-c", CopyText, letters),
        KeyBinding::new("ctrl-e", FocusSearch, ctx),
        KeyBinding::new("ctrl-shift-k", quick_filter::FocusQuickFilter, ctx),
        KeyBinding::new("/", FocusSearch, letters),
        KeyBinding::new("escape", ClearSearch, Some("SearchBox")),
        KeyBinding::new("enter", SearchToList, Some("SearchBox")),
        KeyBinding::new("down", SearchToList, Some("SearchBox")),
        KeyBinding::new("ctrl-1", ShowMail, ctx),
        KeyBinding::new("ctrl-2", ShowCalendar, ctx),
        KeyBinding::new("ctrl-3", ShowContacts, ctx),
        KeyBinding::new("ctrl-q", Quit, None),
    ]
    .into_iter()
    .chain(pdf_big::key_bindings())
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

/// Which pane edge is being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    Sidebar,
    List,
    Activity,
    /// The right edge of a name column of the mail list.
    Column(Column),
}

/// Where the text lines of the open message are on screen: (line number, layout).
type BodyLayouts = Rc<RefCell<Vec<(usize, gpui::TextLayout)>>>;

/// A line of message text that reports where it was drawn, so the mouse can mark text in it.
struct TrackedText {
    inner: gpui::InteractiveText,
    line: usize,
    layout: gpui::TextLayout,
    seen: BodyLayouts,
}

impl gpui::Element for TrackedText {
    type RequestLayoutState = ();
    type PrepaintState = gpui::Hitbox;

    fn id(&self) -> Option<gpui::ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Hitbox {
        let hitbox = self.inner.prepaint(id, inspector_id, bounds, state, window, cx);
        // Only now does the layout know its place; before this, asking it would panic.
        self.seen.borrow_mut().push((self.line, self.layout.clone()));
        hitbox
    }

    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        state: &mut (),
        hitbox: &mut gpui::Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(id, inspector_id, bounds, state, hitbox, window, cx)
    }
}

/// One or more message rows being dragged onto a folder.
#[derive(Clone)]
pub struct DraggedMessage {
    ids: Vec<MessageId>,
    /// The subject, or "3 messages".
    subject: SharedString,
}

impl Render for DraggedMessage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .max_w(scaled(260.))
            .truncate()
            .rounded(px(3.))
            .bg(Theme::selected())
            .border_1()
            .border_color(Theme::accent())
            .text_xs()
            .text_color(Theme::bright())
            .font_family(Theme::font_family())
            .child(self.subject.clone())
    }
}

/// Nothing is drawn under the cursor while resizing.
struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub struct MailView {
    state: MailState,
    engine: EngineLink,
    logs: LogBuffer,
    log_seen: u64,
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
    form: Option<Entity<AccountForm>>,
    _form_sub: Option<Subscription>,
    compose: Option<Entity<ComposeView>>,
    _compose_sub: Option<Subscription>,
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
    /// The reading pane shows the list of drafts.
    show_drafts: bool,
    /// The draft whose delete button was clicked once.
    confirm_draft_delete: Option<DraftId>,
    /// Mail that was sent off and is not out yet, oldest first.
    outbox: Vec<rustle_domain::OutboxItem>,
    /// The reading pane shows the outbox.
    show_outbox: bool,
    undo_send: Option<undo_send::UndoSend>,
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
    /// Decoded pictures of the open message, with their size in pixels.
    pictures: HashMap<String, (Arc<gpui::Image>, (f32, f32))>,
    /// Virus checks of the open message's pictures; only passed ones are drawn.
    picture_checks: picture_check::PictureChecks,
    picture_worker: Option<picture_check::PictureWorker>,
    /// Virus checks of the attachments forwards carry along, by original mail.
    forward_checks: forward_check::ForwardChecks,
    /// The page pictures the web view was last given (see `sync_web`).
    web_pictures: Vec<String>,
    /// PDF previews of the open message, by attachment index.
    pdfs: HashMap<(MessageId, usize), PdfView>,
    /// The PDF page that is shown big, over the window.
    pdf_big: Option<pdf_big::PdfBig>,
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
    /// Goes up with every change of the search text; a search that finishes for an older text is dropped.
    search_round: u64,
    /// Focus to move to on the next frame (render has the window, event handlers may not).
    pending_focus: Option<FocusHandle>,
    pub screen: Screen,
    calendar: Entity<CalendarView>,
    contacts: Entity<ContactsView>,
    _contacts_sub: Subscription,
    _calendar_sub: Subscription,
    _calendar_mode_sub: Subscription,
    /// The dialog to subscribe to a web calendar.
    web_form: Option<Entity<crate::web_calendar_form::WebCalendarForm>>,
    _web_form_sub: Option<Subscription>,
    _web_request_sub: Subscription,
    event_form: Option<Entity<EventForm>>,
    _event_form_sub: Option<Subscription>,
    pub settings: Settings,
    settings_file: SettingsFile,
    settings_view: Option<Entity<SettingsView>>,
    _settings_sub: Option<Subscription>,
    /// Redraws when Windows switches between light and dark mode.
    _appearance_sub: Option<Subscription>,
    /// The right-click menu that is open.
    menu: Option<ContextMenu>,
    /// The list of recent problems, opened from the status bar.
    notices_open: bool,
    /// The list of keys (`?`) is shown.
    keys_open: bool,
    /// How big the open mail is drawn (Ctrl and + / -).
    zoom: zoom::MailZoom,
    folder_dialog: Option<Entity<FolderDialog>>,
    /// A web link held back by the safe-links check, waiting for the user's choice.
    link_warning: Option<safe_link::LinkWarning>,
    /// Tests: web links land here instead of in the browser.
    #[cfg(test)]
    opened_links: Option<Vec<String>>,
    /// The Unsubscribe card: for which mail, and how.
    unsubscribe_ask: Option<(MessageId, unsubscribe::Way)>,
    _folder_dialog_sub: Option<Subscription>,
    rules_dialog: Option<(Entity<crate::rules_dialog::RulesDialog>, Subscription)>,
    /// The database key and where it is kept; `None` in the demo.
    security: Option<Security>,
    /// Lock when away (main window only).
    away: away::AwayWatch,
    password_dialog: Option<Entity<PasswordDialog>>,
    _password_dialog_sub: Option<Subscription>,
    /// The newest mail of each "new mail" notice still worth a click, by the notice's tag.
    noticed: HashMap<String, rustle_domain::NewMail>,
    /// The unread count the window title shows now.
    title_unread: Option<u32>,
    /// Calendar reminders: planned, on screen, snoozed and dismissed.
    reminders: crate::reminders::Reminders,
    /// How often the reminders were checked; the calendar is read again every so many checks.
    reminder_checks: u32,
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
        let search = cx.new(|cx| TextInput::new("Search all mail   Ctrl E", 0, cx).named("Search all mail"));
        let (quick_text, quick_sub) = quick_filter::text_box(cx);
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
            ContactsEvent::Write(to) => {
                this.show_screen(Screen::Mail, cx);
                this.start_compose_to(ComposeKind::New, Some(to.clone()), cx);
            }
            ContactsEvent::ShowMail(address) => {
                this.show_screen(Screen::Mail, cx);
                let address = address.clone();
                this.search.update(cx, |input, cx| input.set_text(address, cx));
            }
        });
        // Month or week: remembered for the next time.
        let calendar_mode_sub = cx.subscribe(&calendar, |this: &mut Self, _, ev: &ModeChanged, _| {
            this.settings.calendar_mode = ev.0;
            this.settings_file.save(&this.settings);
        });
        let web_request_sub = cx.subscribe(&calendar, |this: &mut Self, _, ev, cx| this.web_calendar_request(ev, cx));
        let (state, last_folder, can_save) = match only {
            Some(message) => (MailState::single(store.clone(), message), None, false),
            None => {
                let (FolderPrefs { collapsed, order, last_folder, hidden }, can_save) =
                    FolderPrefs::load(&store, layout_file.0.as_deref());
                (MailState::arranged(store.clone(), collapsed, order, hidden), last_folder, can_save)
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
            _form_sub: None,
            compose: None,
            _compose_sub: None,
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
            show_drafts: false,
            confirm_draft_delete: None,
            outbox: store.outbox_list().unwrap_or_default(),
            show_outbox: false,
            undo_send: None,
            confirm_outbox_delete: None,
            text_sel: None,
            text_dragging: false,
            body_layouts: BodyLayouts::default(),
            line_window: Rc::default(),
            draw_all_lines: std::env::var_os("RUSTLE_DRAW_ALL_LINES").is_some(),
            reading_scroll: gpui::ScrollHandle::new(),
            reading_shown: None,
            pictures: HashMap::new(),
            picture_checks: HashMap::new(),
            picture_worker: None,
            forward_checks: HashMap::new(),
            web_pictures: Vec::new(),
            pdfs: HashMap::new(),
            pdf_big: None,
            pdf_big_focus: cx.focus_handle(),
            saved_searches: Self::load_saved_searches(&store),
            search,
            _search_sub: search_sub,
            quick_text,
            _quick_sub: quick_sub,
            _quit_sub: quit_sub,
            quit_wanted: false,
            web_window: None,
            #[cfg(test)]
            has_quit: false,
            search_round: 0,
            pending_focus: None,
            screen: Screen::Mail,
            calendar,
            contacts,
            _contacts_sub: contacts_sub,
            _calendar_sub: calendar_sub,
            _calendar_mode_sub: calendar_mode_sub,
            web_form: None,
            _web_form_sub: None,
            _web_request_sub: web_request_sub,
            event_form: None,
            _event_form_sub: None,
            settings: Settings::default(),
            settings_file: SettingsFile::default(),
            settings_view: None,
            _settings_sub: None,
            _appearance_sub: None,
            menu: None,
            notices_open: false,
            keys_open: false,
            zoom: zoom::MailZoom::default(),
            folder_dialog: None,
            link_warning: None,
            #[cfg(test)]
            opened_links: Some(Vec::new()),
            unsubscribe_ask: None,
            _folder_dialog_sub: None,
            rules_dialog: None,
            security: None,
            away: Default::default(),
            password_dialog: None,
            _password_dialog_sub: None,
            noticed: HashMap::new(),
            title_unread: None,
            reminders: Self::stored_reminders(&store),
            reminder_checks: 0,
            fixed_now: None,
            invite_shown: RefCell::new(None),
            invite_confirm: Default::default(),
            reader: only.is_some(),
            readers: Vec::new(),
            text_windows: Vec::new(),
            main: None,
            told_main: false,
            web_maker: None,
            web: web::Web::default(),
            held_delete: None,
            web_shows: None,
            dark_page: None,
            look_choice: None,
        }
    }

    /// What only the main window does: listen to the engine, save the layout, watch the calendar's reminders.
    fn start_background_work(engine: &EngineLink, cx: &mut Context<Self>) {
        let events = engine.events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |view, cx| {
                    match &event {
                        rustle_engine::Event::Relocated { .. } => view.a_delete_ended(&[]),
                        rustle_engine::Event::RelocateFailed { messages, .. } => view.a_delete_ended(messages),
                        _ => {}
                    }
                    let edited = matches!(event, rustle_engine::Event::FolderEdited { .. })
                        .then(|| (view.state.hidden.clone(), view.state.selected_folder));
                    view.state.apply_event(&event);
                    if let Some((hidden, open)) = edited {
                        if hidden != view.state.hidden {
                            view.remember_sidebar(cx);
                        }
                        view.top_of_list_if_moved(open);
                    }
                    let cmds = view.state.take_pending();
                    view.send_all(cmds);
                    view.form_sees(&event, cx);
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

    fn toggle_activity(&mut self, _: &ToggleActivity, _: &mut Window, cx: &mut Context<Self>) {
        self.layout.show_activity = !self.layout.show_activity;
        self.layout_dirty = true;
        cx.notify();
    }

    pub fn open_form(&mut self, mode: Mode, cx: &mut Context<Self>) {
        let form = cx.new(|cx| AccountForm::new(mode, cx));
        self._form_sub = Some(cx.subscribe(&form, |this: &mut Self, _, ev: &FormEvent, cx| match ev {
            FormEvent::Send(cmd) => this.engine.send((**cmd).clone()),
            FormEvent::SaveSignature { account, text } => this.save_signature(*account, text, cx),
            FormEvent::SaveAliases { account, aliases } => this.save_aliases(*account, aliases, cx),
            FormEvent::SaveName { account, name } => this.save_account_name(*account, name, cx),
            FormEvent::SaveCalendarAddress { account, text } => {
                let result = rustle_engine::calendar::set_calendar_address(this.state.store(), *account, text);
                if result.is_ok() {
                    this.engine.send(Command::SyncAccount(*account));
                }
                if let Some(form) = &this.form {
                    form.update(cx, |f, cx| f.calendar_address_result(result, cx));
                }
            }
            FormEvent::Close => this.close_form(cx),
        }));
        self.pending_focus = Some(form.read(cx).first_field(cx));
        self.form = Some(form);
        cx.notify();
    }

    fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        self._form_sub = None;
        self.pending_focus = Some(self.focus.clone());
        cx.notify();
    }

    pub fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.invite_confirm.clear();
        if screen == Screen::Contacts && self.screen != Screen::Contacts {
            // People from mail that came in since the last look.
            let store = self.state.store().clone();
            self.contacts.update(cx, |c, cx| c.reload(&store, cx));
        }
        self.screen = screen;
        self.move_menu = false;
        self.pending_focus = Some(self.screen_focus(cx));
        cx.notify();
    }

    /// Where the keyboard goes on the screen that is shown.
    fn screen_focus(&self, cx: &gpui::App) -> FocusHandle {
        match self.screen {
            Screen::Mail => self.focus.clone(),
            Screen::Calendar => self.calendar.read(cx).focus_handle(cx),
            Screen::Contacts => self.contacts.read(cx).focus_handle(cx),
        }
    }

    fn show_contacts(&mut self, _: &ShowContacts, _: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(Screen::Contacts, cx);
    }

    /// The address books changed: show it when the contacts screen is open.
    fn contacts_see(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        let changed = matches!(event, Event::ContactsSynced { changed: true, .. } | Event::AccountRemoved { .. });
        if changed && self.screen == Screen::Contacts {
            let store = self.state.store().clone();
            self.contacts.update(cx, |c, cx| c.reload(&store, cx));
        }
    }

    fn show_mail(&mut self, _: &ShowMail, _: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(Screen::Mail, cx);
    }

    fn show_calendar(&mut self, _: &ShowCalendar, _: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(Screen::Calendar, cx);
    }

    fn form_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        let Some(form) = self.form.clone() else { return };
        match event {
            Event::AccountAdded { .. } | Event::SignedIn { .. } | Event::AccountRemoved { .. } => self.close_form(cx),
            Event::AccountSetupFailed { error, .. } => form.update(cx, |f, cx| f.set_failure(error.clone(), cx)),
            _ => {}
        }
    }

    /// Open the compose screen for a new message, or a reply/forward of the selected one.
    pub fn start_compose(&mut self, kind: ComposeKind, cx: &mut Context<Self>) {
        self.start_compose_to(kind, None, cx);
    }

    /// Read the saved drafts again after one was added, changed or removed.
    fn refresh_drafts(&mut self, cx: &mut Context<Self>) {
        self.drafts = self.state.store().list_drafts().unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not read the drafts");
            Vec::new()
        });
        if self.drafts.is_empty() {
            self.show_drafts = false;
        }
        self.confirm_draft_delete = None;
        cx.notify();
    }

    /// The Drafts button: show or hide the list of drafts.
    fn toggle_drafts(&mut self, cx: &mut Context<Self>) {
        self.refresh_drafts(cx);
        self.show_drafts = !self.show_drafts && !self.drafts.is_empty();
        self.show_outbox = false;
        self.show_screen(Screen::Mail, cx);
    }

    /// Go on writing a saved draft.
    fn resume_draft(&mut self, id: DraftId, cx: &mut Context<Self>) {
        if self.compose.is_some() || self.raise_popped(id, cx) {
            return;
        }
        let Some(draft) = self.drafts.iter().find(|d| d.id == id).cloned() else { return };
        let senders = self.senders();
        if senders.is_empty() {
            return;
        }
        tracing::info!(draft = id.0, "draft opened again");
        let store = self.state.store().clone();
        let view = cx.new(|cx| ComposeView::resume(&draft, senders, cx).with_store(store));
        self.show_drafts = false;
        self.show_outbox = false;
        self.show_compose(view, cx);
    }

    /// The × on a draft: the first click asks, the second deletes.
    fn delete_draft(&mut self, id: DraftId, cx: &mut Context<Self>) {
        if self.raise_popped(id, cx) {
            // It is being written in its own window: Discard is there.
            self.state.status = Status::Error("That draft is open in its own window. Discard it there.".into());
            return;
        }
        if self.confirm_draft_delete != Some(id) {
            self.confirm_draft_delete = Some(id);
            cx.notify();
            return;
        }
        // Its copy in the server's Drafts folder goes too.
        let copy = self
            .state
            .store()
            .get_draft(id)
            .ok()
            .flatten()
            .and_then(|d| Some((d.content.server_account.unwrap_or(d.account), d.content.server_token?)));
        match self.state.store().delete_draft(id) {
            Ok(()) => {
                if let Some((account, token)) = copy {
                    self.engine.send(Command::DeleteDraftOnServer { account, token });
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not delete the draft");
                self.state.status = Status::Error(format!("Could not delete the draft: {e}"));
            }
        }
        self.refresh_drafts(cx);
    }

    fn show_compose(&mut self, view: Entity<ComposeView>, cx: &mut Context<Self>) {
        self._compose_sub =
            Some(cx.subscribe(&view, |this: &mut Self, from, ev: &ComposeEvent, cx| this.compose_event(&from, ev, cx)));
        let line_px = self.settings.line_spacing.line_px();
        view.update(cx, |v, cx| v.set_line_px(line_px, cx));
        if self.reader {
            // A one-mail window is a window of its own already.
            view.update(cx, |v, cx| v.set_popped(cx));
        }
        self.pending_focus = Some(view.read(cx).first_field(cx));
        self.check_forwarded(&view, cx);
        self.compose = Some(view);
        cx.notify();
    }

    /// Use the settings stored in this file, and save later changes there.
    pub fn use_settings(&mut self, file: SettingsFile, cx: &mut Context<Self>) {
        self.settings = file.load();
        self.settings_file = file;
        let cmds = self.state.set_ask_before_web_pictures(self.settings.ask_before_web_pictures);
        self.send_all(cmds);
        self.state.set_conversations(self.settings.conversations);
        self.state.set_list_order(self.settings.list_order);
        let (mode, week_numbers) = (self.settings.calendar_mode, self.settings.calendar_week_numbers);
        self.calendar.update(cx, |c, cx| {
            c.use_mode(mode, cx);
            c.set_week_numbers(week_numbers, cx);
        });
        cx.notify();
    }

    fn open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.show_settings(cx);
    }

    pub fn show_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_view.is_some() || self.form.is_some() || self.event_form.is_some() || self.web_form.is_some() {
            return;
        }
        self.move_menu = false;
        let (settings, fonts) = (self.settings.clone(), crate::settings_view::fonts_to_offer(cx));
        let trusted = self.state.store().picture_sender_count().unwrap_or(0);
        // A slot that cannot be read right now: show what the lock watch last knew.
        let lock = self.security.as_ref().map(|s| s.password_known().unwrap_or(self.away.away.password_set));
        // Not in the demo: that would make Windows start the demo.
        let autostart = self.security.as_ref().and_then(|_| crate::autostart::current());
        let own_folder_order = !self.state.order.folders.is_empty();
        let own_account_order = !self.state.order.accounts.is_empty();
        let view = cx.new(|cx| {
            let mut view = SettingsView::new(settings, fonts, trusted, cx).with_lock(lock);
            view.own_folder_order = own_folder_order;
            view.own_account_order = own_account_order;
            view.autostart = autostart;
            view
        });
        self._settings_sub = Some(cx.subscribe(&view, |this: &mut Self, _, ev: &SettingsEvent, cx| match ev {
            SettingsEvent::Changed(new) => this.apply_settings(new.clone(), cx),
            SettingsEvent::StandardFolderOrder => this.reset_folder_order(cx),
            SettingsEvent::StandardAccountOrder => this.reset_account_order(cx),
            SettingsEvent::ForgetPictureSenders => {
                match this.state.store().forget_picture_senders() {
                    Ok(n) => tracing::info!(senders = n, "always-show-pictures list emptied"),
                    Err(e) => tracing::error!(error = %e, "could not empty the always-show-pictures list"),
                }
                cx.notify();
            }
            SettingsEvent::Password(ask) => {
                this.close_settings(cx);
                this.ask_password(*ask, cx);
            }
            SettingsEvent::LockNow => {
                this.close_settings(cx);
                this.lock_now(crate::away::Why::Asked, cx);
            }
            SettingsEvent::Close => this.close_settings(cx),
        }));
        self.pending_focus = Some(view.read(cx).focus_handle(cx));
        self.settings_view = Some(view);
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_view = None;
        self._settings_sub = None;
        self.pending_focus = Some(match &self.compose {
            Some(compose) => compose.read(cx).first_field(cx),
            None => self.screen_focus(cx),
        });
        cx.notify();
    }

    /// Put new settings to work and save them.
    pub fn apply_settings(&mut self, new: Settings, cx: &mut Context<Self>) {
        if new == self.settings {
            return;
        }
        tracing::info!(settings = ?new, "settings changed");
        if new.sync_minutes != self.settings.sync_minutes {
            self.engine.send(Command::SetSyncInterval(new.sync_interval()));
        }
        if let Some(compose) = &self.compose {
            let line_px = new.line_spacing.line_px();
            compose.update(cx, |v, cx| v.set_line_px(line_px, cx));
        }
        self.popped_take_settings(&new, cx);
        let cmds = self.state.set_ask_before_web_pictures(new.ask_before_web_pictures);
        self.send_all(cmds);
        self.state.set_conversations(new.conversations);
        self.state.set_list_order(new.list_order);
        self.settings_file.save(&new);
        let reminders_on = new.calendar_reminders && !self.settings.calendar_reminders;
        let week_numbers = new.calendar_week_numbers;
        self.calendar.update(cx, |c, cx| c.set_week_numbers(week_numbers, cx));
        if new.mail_look != self.settings.mail_look {
            // The new choice counts for the open mail too, whatever was picked on it.
            self.look_choice = None;
        }
        self.settings = new;
        if reminders_on {
            self.plan_reminders(cx);
            self.check_reminders(cx);
        }
        // Other text size, font or spacing: the measured line heights no longer fit.
        self.line_window.borrow_mut().forget();
        self.readers_take_settings(cx);
        cx.notify();
    }

    /// The font for the whole window.
    fn font_family(&self) -> SharedString {
        if self.settings.font.is_empty() { Theme::font_family().into() } else { self.settings.font.clone().into() }
    }

    /// Dark or light, as chosen (or as Windows is). A change redraws every window of Rustle.
    fn use_colours(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._appearance_sub.is_none() {
            self._appearance_sub = Some(cx.observe_window_appearance(window, |_, _, cx| cx.notify()));
        }
        if crate::theme::use_appearance(self.settings.appearance, window.appearance()) {
            tracing::info!(light = crate::theme::is_light(), "colours changed");
            cx.defer(|cx| cx.refresh_windows());
        }
    }

    /// How much bigger (or smaller) than Normal everything is drawn.
    fn text_scale(&self) -> f32 {
        self.settings.text_size.base_px() / 16.
    }

    fn start_compose_to(&mut self, kind: ComposeKind, to: Option<String>, cx: &mut Context<Self>) {
        if self.compose.is_some() {
            return;
        }
        let senders = self.senders();
        // Reply and forward need exactly one message.
        let message = self.state.selected().filter(|_| self.state.selection_len() == 1).cloned();
        if kind != ComposeKind::New && message.is_none() {
            return;
        }
        let account = self.state.sender_account(message.as_ref());
        let Some(account) = account else {
            self.state.status = Status::Error("Add an account first.".into());
            cx.notify();
            return;
        };
        let raw = message.as_ref().and_then(|m| self.state.store().get_body(m.id).ok().flatten());
        let (text, names) = match &raw {
            Some(r) => {
                let b = rustle_protocol::mime::parse_body(r);
                (b.text, b.attachments.into_iter().map(|a| a.filename).collect())
            }
            None => (String::new(), Vec::new()),
        };
        let thread = raw.as_deref().map(rustle_protocol::mime::thread_info).unwrap_or_default();
        // Mail sent to one of the account's other addresses (in To or Cc) is answered from that address.
        let to_alias = message.as_ref().and_then(|m| {
            let got = |e: &str| {
                m.to.iter().any(|a| a.email.eq_ignore_ascii_case(e))
                    || thread.cc.iter().any(|c| crate::compose_logic::email_of(c).eq_ignore_ascii_case(e))
            };
            senders.iter().find(|s| s.account == account && s.alias && got(&s.email)).map(|s| s.email.clone())
        });
        // All of the account's addresses stay out of reply-all.
        let mine: Vec<&str> = senders.iter().filter(|s| s.account == account).map(|s| s.email.as_str()).collect();
        let mut seed = seed(kind, message.as_ref(), &text, &thread, names, &mine);
        if let Some(to) = to {
            seed.to = to;
        }
        tracing::info!(?kind, %account, "compose opened");
        let store = self.state.store().clone();
        let view = cx.new(|cx| {
            ComposeView::new(kind, seed, senders, account, cx).with_store(store).prefer_sender(to_alias.as_deref())
        });
        self.show_drafts = false;
        self.show_outbox = false;
        self.show_compose(view, cx);
    }

    fn close_compose(&mut self, cx: &mut Context<Self>) {
        self.compose = None;
        self._compose_sub = None;
        self.pending_focus = Some(self.focus.clone());
        self.refresh_drafts(cx);
    }

    /// New mail: show the system's notice (on Windows a toast).
    fn notice_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        let rustle_engine::Event::NewMail { account, mail } = event else { return };
        if !self.settings.notify_new_mail {
            return;
        }
        let notice = if self.hide_notice_details() {
            crate::notify::private_notice(*account, mail.len())
        } else {
            let label = (self.state.accounts.len() > 1).then(|| self.state.account_email(*account));
            crate::notify::notice(*account, label.as_deref(), mail)
        };
        let Some(notice) = notice else { return };
        if let Some(newest) = mail.last() {
            self.noticed.insert(notice.tag.to_string(), newest.clone());
        }
        tracing::info!(account = account.0, count = mail.len(), "new mail notice shown");
        cx.show_system_notification(notice);
    }

    /// Sender, subject and event titles stay out of notices (see `NoticeDetails`).
    fn hide_notice_details(&self) -> bool {
        let password_set = self.security.as_ref().is_some_and(Security::may_have_password);
        self.settings.notice_details.hide(password_set)
    }

    /// The user clicked a "new mail" notice: show that mail.
    pub fn open_from_notice(&mut self, tag: &str, action: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.reminder_notice_clicked(tag, action, cx) {
            return;
        }
        let Some(mail) = self.noticed.remove(tag) else { return };
        self.show_screen(Screen::Mail, cx);
        self.move_menu = false;
        if !self.search.read(cx).text().is_empty() {
            self.search.update(cx, |input, cx| input.set_text("", cx));
        }
        self.clear_quick_filter_for(cx);
        self.state.reload();
        if self.state.show_message(mail.folder, mail.message) {
            let ix = self.state.selected_message;
            self.list_scroll.scroll_to_item(ix.unwrap_or(0), ScrollStrategy::Top);
            self.after_selection(ix, cx);
        } else {
            // Nothing selected, and the list may be another one now: start at its top.
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        if self.compose.is_none() && self.form.is_none() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn compose_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        if matches!(event, Event::SendQueued { .. } | Event::SendFailed { kept: rustle_engine::Kept::No, .. }) {
            compose_window::set_sending(false, cx);
        }
        // The one that was sent: in the main window, or in a window of its own.
        let Some(view) =
            self.compose.iter().chain(self.popped.iter().map(|p| &p.compose)).find(|c| c.read(cx).busy).cloned()
        else {
            return;
        };
        match event {
            Event::SendQueued { .. } => {
                // It is in the outbox now and goes out from there; the draft has done its job.
                if let Some(cmd) = view.update(cx, |v, _| v.drop_draft()) {
                    self.engine.send(cmd);
                }
                self.close_compose_of(&view, cx);
            }
            // It did not pass the checks: the screen stays open to put it right.
            Event::SendFailed { error, kept: rustle_engine::Kept::No, .. } => {
                view.update(cx, |v, cx| v.set_error(error.clone(), cx))
            }
            _ => {}
        }
    }

    fn new_message(&mut self, _: &NewMessage, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::New, cx);
    }

    fn reply(&mut self, _: &Reply, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::Reply, cx);
    }

    fn reply_all(&mut self, _: &ReplyAll, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::ReplyAll, cx);
    }

    fn forward(&mut self, _: &Forward, _: &mut Window, cx: &mut Context<Self>) {
        self.start_compose(ComposeKind::Forward, cx);
    }

    fn open_account(&mut self, account: rustle_domain::AccountId, cx: &mut Context<Self>) {
        let Some(t) = self.state.accounts.iter().find(|t| t.account.id == account) else { return };
        let mode = Mode::Existing {
            account,
            email: t.account.config.email.clone(),
            auth: t.account.config.auth,
            provider: t.account.config.provider,
        };
        let config = t.account.config.clone();
        self.open_form(mode, cx);
        let signature = self.state.store().signature(account).unwrap_or_default();
        let aliases = self.state.store().aliases(account).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the send-as addresses");
            Vec::new()
        });
        let calendar = rustle_engine::calendar::calendar_address(self.state.store(), account);
        if let Err(e) = &calendar {
            tracing::warn!(error = %e, "could not read the calendar address");
        }
        if let Some(form) = &self.form {
            form.update(cx, |f, cx| {
                f.set_current(&config, cx);
                f.set_signature(signature, cx);
                f.set_aliases(&aliases, cx);
                match calendar {
                    Ok(url) => f.set_calendar_address(url.unwrap_or_default(), cx),
                    Err(e) => f.calendar_address_unreadable(format!("Could not read the calendar address: {e}"), cx),
                }
            });
        }
    }

    fn send_all(&self, cmds: Vec<Command>) {
        for c in cmds {
            self.engine.send(c);
        }
    }

    fn after_selection(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        if let Some(ix) = ix {
            self.list_scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        let cmds = self.state.open_selected();
        self.send_all(cmds);
        if let Some(id) = self.state.read_later.take() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(READ_DELAY).await;
                let _ = this.update(cx, |view, cx| {
                    let cmds = view.state.mark_read_if_still_open(id);
                    if !cmds.is_empty() {
                        view.send_all(cmds);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.tell_main_when_gone(cx);
        cx.notify();
    }

    fn toggle_read(&mut self, _: &ToggleRead, _: &mut Window, cx: &mut Context<Self>) {
        let cmds = self.state.toggle_read();
        self.send_all(cmds);
        cx.notify();
    }

    fn toggle_flag(&mut self, _: &ToggleFlag, _: &mut Window, cx: &mut Context<Self>) {
        let cmds = self.state.toggle_flag();
        self.send_all(cmds);
        cx.notify();
    }

    fn archive_message(&mut self, _: &ArchiveMessage, _: &mut Window, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.archive_selected();
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    fn toggle_spam(&mut self, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.toggle_spam();
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    fn open_move_menu(&mut self, _: &OpenMoveMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.selection_len() > 0 {
            self.move_menu = !self.move_menu;
            self.snooze_menu = false;
            cx.notify();
        }
    }

    /// Esc: close the move list; if none is open, go back from several selected rows to one.
    fn open_menu(&mut self, at: gpui::Point<gpui::Pixels>, about: MenuAbout, cx: &mut Context<Self>) {
        self.move_menu = false;
        self.menu = Some(ContextMenu { at, about });
        cx.notify();
    }

    /// Right-click on a message: the menu is about the selection. A row outside the
    /// selection becomes the selection first.
    fn row_menu(&mut self, ix: usize, at: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.state.is_selected(ix) {
            self.state.select_message(ix);
            self.after_selection(None, cx);
        }
        self.open_menu(at, MenuAbout::Messages, cx);
    }

    /// The lines of a right-click menu: what each does, its test name and its text.
    fn menu_items(&self, about: MenuAbout) -> Vec<(MenuItem, &'static str, &'static str)> {
        let mut items = Vec::new();
        match about {
            MenuAbout::Messages => {
                if self.state.selection_len() == 1 {
                    items.push((MenuItem::Reply, "menu-reply", "Reply"));
                    items.push((MenuItem::ReplyAll, "menu-reply-all", "Reply all"));
                    items.push((MenuItem::Forward, "menu-forward", "Forward"));
                    if !self.reader {
                        items.push((MenuItem::OpenWindow, "menu-open-window", "Open in its own window"));
                    }
                    items.push((MenuItem::SaveEml, "menu-save-eml", "Save as .eml…"));
                    items.push((MenuItem::ViewSource, "menu-view-source", "View source"));
                }
                let all_read = self.state.selection_all(|m| m.flags.seen);
                let all_flagged = self.state.selection_all(|m| m.flags.flagged);
                items.push((MenuItem::ToggleRead, "menu-read", if all_read { "Mark unread" } else { "Mark read" }));
                items.push((MenuItem::ToggleFlag, "menu-flag", if all_flagged { "Unflag" } else { "Flag" }));
                if self.state.selection_len() == 1 && matches!(self.state.body, BodyView::Ready(..)) {
                    items.push((MenuItem::CopyText, "menu-copy-text", "Copy text"));
                }
                if self.state.archive_target().is_some() {
                    items.push((MenuItem::Archive, "menu-archive", "Archive"));
                }
                match self.state.spam_action() {
                    Some(SpamAction::Spam(_)) => items.push((MenuItem::Spam, "menu-spam", "Spam")),
                    Some(SpamAction::NotSpam(_)) => items.push((MenuItem::Spam, "menu-spam", "Not spam")),
                    None => {}
                }
                items.push((MenuItem::Snooze, "menu-snooze", "Snooze…"));
                items.push((MenuItem::Move, "menu-move", "Move to…"));
                items.push((MenuItem::Delete, "menu-delete", "Delete"));
                items.extend(self.make_rule_item());
            }
            MenuAbout::Folder(id) => {
                let Some(f) = self.state.folder(id) else { return items };
                if f.selectable && f.unread > 0 {
                    items.push((MenuItem::MarkFolderRead(id), "menu-mark-all-read", "Mark all read"));
                }
                items.push((MenuItem::NewFolder(f.account_id, Some(id)), "menu-new-folder", "New folder inside…"));
                // Inbox, Sent, Trash and the like belong to the mail account.
                if f.role.is_none() {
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

    fn run_menu_item(&mut self, item: MenuItem, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match item {
            MenuItem::Reply => self.start_compose(ComposeKind::Reply, cx),
            MenuItem::ReplyAll => self.start_compose(ComposeKind::ReplyAll, cx),
            MenuItem::Forward => self.start_compose(ComposeKind::Forward, cx),
            MenuItem::ToggleRead => self.toggle_read(&ToggleRead, window, cx),
            MenuItem::ToggleFlag => self.toggle_flag(&ToggleFlag, window, cx),
            MenuItem::Archive => self.archive_message(&ArchiveMessage, window, cx),
            MenuItem::Spam => self.toggle_spam(cx),
            MenuItem::Snooze => self.snooze_menu = true,
            MenuItem::Move => self.move_menu = true,
            MenuItem::Delete => self.delete_message(&DeleteMessage, window, cx),
            MenuItem::OpenWindow => self.pop_out_selected(cx),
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
                if let Some(f) = self.state.folder(folder) {
                    self.ask_folder(FolderAsk::Rename { folder, name: f.display_name() }, cx);
                }
            }
            MenuItem::DeleteFolder(folder) => {
                if let Some(f) = self.state.folder(folder) {
                    let ask = FolderAsk::Delete { folder, name: f.display_name(), to_trash: self.goes_to_trash(f) };
                    self.ask_folder(ask, cx);
                }
            }
            MenuItem::SyncAccount(account) => self.engine.send(Command::SyncAccount(account)),
            MenuItem::AccountSettings(account) => self.open_account(account, cx),
        }
        cx.notify();
    }

    /// Does mail of this folder go to Trash when the folder is deleted? Not when the
    /// account has no Trash, or the folder already sits inside it.
    fn goes_to_trash(&self, folder: &rustle_domain::Folder) -> bool {
        let Some(tree) = self.state.accounts.iter().find(|t| t.account.id == folder.account_id) else { return false };
        tree.folders.iter().find(|f| f.role == Some(FolderRole::Trash)).is_some_and(|trash| {
            let delimiter = trash.delimiter.clone().unwrap_or_default();
            delimiter.is_empty() || !folder.path.starts_with(&format!("{}{delimiter}", trash.path))
        })
    }

    pub fn use_security(&mut self, security: Option<Security>, cx: &mut Context<Self>) {
        self.security = security;
        self.watch_away(cx);
    }

    fn ask_password(&mut self, ask: PasswordAsk, cx: &mut Context<Self>) {
        let Some(security) = self.security.clone() else { return };
        if self.password_dialog.is_some() || self.form.is_some() || self.settings_view.is_some() {
            return;
        }
        let dialog = cx.new(|cx| PasswordDialog::new(ask, security, cx));
        self._password_dialog_sub = Some(cx.subscribe(&dialog, |this: &mut Self, _, ev: &PasswordDialogEvent, cx| {
            if let PasswordDialogEvent::Done(line) = ev {
                this.state.status = Status::Ok((*line).into());
                this.password_changed();
            }
            this.password_dialog = None;
            this._password_dialog_sub = None;
            this.pending_focus = Some(this.focus.clone());
            cx.notify();
        }));
        self.pending_focus = Some(dialog.read(cx).first_field(cx));
        self.password_dialog = Some(dialog);
        cx.notify();
    }

    fn ask_folder(&mut self, ask: FolderAsk, cx: &mut Context<Self>) {
        if self.folder_dialog.is_some() || self.form.is_some() || self.settings_view.is_some() {
            return;
        }
        let dialog = cx.new(|cx| FolderDialog::new(ask, cx));
        self._folder_dialog_sub = Some(cx.subscribe(&dialog, |this: &mut Self, _, ev: &FolderDialogEvent, cx| {
            if let FolderDialogEvent::Do(command) = ev {
                if let Command::RenameFolder { folder, .. } | Command::DeleteFolder(folder) = command.as_ref() {
                    this.state.note_folder_edit(*folder);
                }
                this.engine.send(command.as_ref().clone());
            }
            this.close_folder_dialog(cx);
        }));
        self.pending_focus = Some(dialog.read(cx).first_field(cx));
        self.folder_dialog = Some(dialog);
        cx.notify();
    }

    fn close_folder_dialog(&mut self, cx: &mut Context<Self>) {
        self.folder_dialog = None;
        self._folder_dialog_sub = None;
        self.pending_focus = Some(self.focus.clone());
        cx.notify();
    }

    fn render_menu(&self, menu: ContextMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("context-menu")
            .debug_selector(|| "context-menu".into())
            .occlude()
            .flex()
            .flex_col()
            .min_w(scaled(190.))
            .p_1()
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::bar())
            .shadow_lg()
            .text_sm();
        for (item, name, text) in self.menu_items(menu.about) {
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
                    .h(scaled(26.))
                    .px_2()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_color(Theme::text())
                    .hover(|s| s.bg(Theme::hover()))
                    .when_some(mark, |d, on| {
                        d.child(
                            div()
                                .debug_selector(move || format!("{name}-{}", if on { "on" } else { "off" }))
                                .flex_none()
                                .w(scaled(18.))
                                .text_color(Theme::accent())
                                .child(if on { "✓" } else { "" }),
                        )
                    })
                    .child(text)
                    .on_click(cx.listener(move |this, _, window, cx| this.run_menu_item(item, window, cx))),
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

    fn close_menu(&mut self, _: &CloseMenu, _: &mut Window, cx: &mut Context<Self>) {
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

    /// The place in the message text closest to a point in the window.
    fn body_pos_at(&self, point: Point<Pixels>) -> Option<TextPos> {
        let layouts = self.body_layouts.borrow();
        let mut last = None;
        for (line, layout) in layouts.iter() {
            let bounds = layout.bounds();
            if point.y < bounds.top() {
                return Some(TextPos { line: *line, offset: 0 });
            }
            if point.y < bounds.bottom() {
                let Some(row) = layout.line_layouts().into_iter().next() else { continue };
                let inside = gpui::point(point.x - bounds.left(), point.y - bounds.top());
                let offset = match row.closest_index_for_position(inside, layout.line_height()) {
                    Ok(ix) | Err(ix) => ix,
                };
                return Some(TextPos { line: *line, offset });
            }
            last = Some(TextPos { line: *line, offset: layout.len() });
        }
        last
    }

    fn body_mouse_down(&mut self, id: MessageId, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(pos) = self.body_pos_at(event.position) else { return };
        let line_text = match &self.state.body {
            BodyView::Ready(b, body) if *b == id => body.lines.get(pos.line).map(|l| l.text()).unwrap_or_default(),
            _ => return,
        };
        let earlier = self.text_sel.filter(|(m, _)| *m == id).map(|(_, s)| s);
        let sel = match (event.click_count, earlier) {
            (_, Some(s)) if event.modifiers.shift => TextSelection { anchor: s.anchor, head: pos },
            (2, _) => {
                let word = selection::word_at(&line_text, pos.offset);
                TextSelection {
                    anchor: TextPos { line: pos.line, offset: word.start },
                    head: TextPos { line: pos.line, offset: word.end },
                }
            }
            (n, _) if n >= 3 => TextSelection {
                anchor: TextPos { line: pos.line, offset: 0 },
                head: TextPos { line: pos.line, offset: line_text.len() },
            },
            _ => TextSelection::at(pos),
        };
        self.text_sel = Some((id, sel));
        self.text_dragging = event.click_count == 1;
        cx.notify();
    }

    fn body_mouse_move(&mut self, id: MessageId, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.text_dragging {
            return;
        }
        if !event.dragging() {
            self.text_dragging = false;
            return;
        }
        let Some(pos) = self.body_pos_at(event.position) else { return };
        if let Some((m, sel)) = &mut self.text_sel
            && *m == id
            && sel.head != pos
        {
            sel.head = pos;
            cx.notify();
        }
    }

    fn extend_down(&mut self, _: &ExtendDown, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.extend_selection(1);
        self.after_selection(ix, cx);
    }

    fn extend_up(&mut self, _: &ExtendUp, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.extend_selection(-1);
        self.after_selection(ix, cx);
    }

    fn mark_all_read(&mut self, _: &MarkAllRead, _: &mut Window, cx: &mut Context<Self>) {
        let cmds = self.state.mark_all_read();
        self.send_all(cmds);
        cx.notify();
    }

    fn empty_folder(&mut self, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.empty_folder();
        self.send_all(cmds);
        self.after_selection(None, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.state.select_all();
        self.after_selection(None, cx);
    }

    /// A click on a message row: plain selects it, Ctrl adds or removes it, Shift selects up to it.
    fn click_row(&mut self, ix: usize, modifiers: gpui::Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.move_menu = false;
        if modifiers.shift {
            self.state.select_range_to(ix);
        } else if modifiers.secondary(cx) {
            self.state.toggle_marked(ix);
        } else {
            self.state.select_message(ix);
        }
        self.after_selection(None, cx);
    }

    /// A double-click, or the menu: the one chosen mail gets a window of its own.
    fn pop_out_selected(&mut self, cx: &mut Context<Self>) {
        if self.state.selection_len() != 1 {
            return;
        }
        if let Some(id) = self.state.selected().map(|m| m.id) {
            self.pop_out(id, cx);
        }
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.search.update(cx, |input, cx| input.select_everything(cx));
    }

    fn clear_search(&mut self, _: &ClearSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| input.set_text("", cx));
        window.focus(&self.focus, cx);
    }

    /// Leave the search box and walk the results with the arrow keys.
    /// The search text changed. Wait for a pause in typing, then search off the UI
    /// thread, so the window never stalls on a big mailbox.
    fn search_typed(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_round += 1;
        let round = self.search_round;
        let wanted = query.trim().to_string();
        if wanted.is_empty() {
            // Back to the folder: nothing to wait for.
            self.state.set_search("");
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
            return;
        }
        let store = self.state.store().clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            if !this.read_with(cx, |view, _| view.search_round == round).unwrap_or(false) {
                return;
            }
            let found = cx
                .background_spawn({
                    let query = wanted.clone();
                    async move { store.search(&query, crate::state::MESSAGE_PAGE + 1) }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                // Typed on meanwhile: a newer search is on its way.
                if view.search_round != round {
                    return;
                }
                let found = found.unwrap_or_else(|e| {
                    tracing::error!(error = %e, "search failed");
                    Vec::new()
                });
                view.state.show_search(&wanted, found);
                view.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            });
        })
        .detach();
    }

    /// Search for what is in the box right now, without waiting for a pause in typing.
    fn search_now(&mut self, cx: &mut Context<Self>) {
        self.search_round += 1;
        let query = self.search.read(cx).text().to_string();
        self.state.set_search(&query);
    }

    fn search_to_list(&mut self, _: &SearchToList, window: &mut Window, cx: &mut Context<Self>) {
        self.search_now(cx);
        window.focus(&self.focus, cx);
        if self.state.selected_message.is_none() {
            let ix = self.state.select_first();
            self.after_selection(ix, cx);
        }
    }

    fn move_selected_to(&mut self, to: rustle_domain::FolderId, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.move_selected(to);
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    fn drop_on_folder(&mut self, dragged: &DraggedMessage, to: rustle_domain::FolderId, cx: &mut Context<Self>) {
        let cmds = self.state.move_messages(&dragged.ids, to);
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    fn retry_body(&mut self, cx: &mut Context<Self>) {
        let cmds = self.state.retry_body();
        self.send_all(cmds);
        cx.notify();
    }

    /// Save an attachment to Downloads and open it with its default app, off the UI thread.
    /// Programs and scripts are saved but never opened.
    fn open_attachment(&mut self, message: MessageId, att: AttachmentInfo, cx: &mut Context<Self>) {
        if self.refuse_if_flagged(message, &att, cx) {
            return;
        }
        let Some(dir) = crate::attachments::download_dir() else {
            self.state.status = Status::Error("no Downloads folder found".into());
            cx.notify();
            return;
        };
        let store = self.state.store().clone();
        let span = self.attachment_span("open", message, Some(att.index));
        let task = crate::scan::on_own_thread(move || {
            let _span = span.entered();
            let (path, checked) = crate::attachments::save(&store, message, att.index, &att.filename, &dir)?;
            let opened = crate::attachments::safe_to_open(&path);
            if opened {
                let _starting = crate::spawn::lock();
                open::that_detached(&path)?;
            } else {
                tracing::warn!(index = att.index, "attachment can run code; saved but not opened");
            }
            anyhow::Ok((path, opened, checked))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|| Err(anyhow::anyhow!("the save stopped")));
            let _ = this.update(cx, |view, cx| {
                view.state.status = match result {
                    Ok((path, true, checked)) => Status::Ok(crate::scan::saved_status(&path, checked)),
                    Ok((path, false, checked)) => Status::Ok(format!(
                        "Saved {} but did not open it: this kind of file can run programs.{}",
                        path.display(),
                        crate::scan::not_checked_note(checked)
                    )),
                    Err(e) => {
                        tracing::warn!(error = %e, "could not open attachment");
                        Status::Error(format!("Attachment: {e}"))
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.move_selection(1);
        self.after_selection(ix, cx);
    }

    /// N: the next unread message, from the top again after the last one.
    fn next_unread(&mut self, _: &NextUnread, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.select_next_unread();
        if ix.is_none() {
            self.state.status = Status::Ok("No unread mail in this list".into());
            cx.notify();
            return;
        }
        self.after_selection(ix, cx);
    }

    /// ? or F1: show or hide the list of keys.
    fn show_keys(&mut self, _: &ShowKeys, _: &mut Window, cx: &mut Context<Self>) {
        self.keys_open = !self.keys_open;
        cx.notify();
    }

    fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.move_selection(-1);
        self.after_selection(ix, cx);
    }

    /// Right arrow: show every mail of the selected conversation.
    fn open_thread(&mut self, _: &OpenThread, _: &mut Window, cx: &mut Context<Self>) {
        self.set_thread_open(self.state.selected_message, true, cx);
    }

    /// Left arrow: fold the selected conversation back into one row.
    fn close_thread(&mut self, _: &CloseThread, _: &mut Window, cx: &mut Context<Self>) {
        self.set_thread_open(self.state.selected_message, false, cx);
    }

    fn set_thread_open(&mut self, row: Option<usize>, open: bool, cx: &mut Context<Self>) {
        let Some(row) = row else { return };
        if self.state.set_thread_open(row, open) {
            self.after_selection(self.state.selected_message, cx);
        }
    }

    /// Click on the arrow in front of a conversation.
    fn toggle_thread(&mut self, row: usize, cx: &mut Context<Self>) {
        if self.state.toggle_thread(row) {
            self.after_selection(self.state.selected_message, cx);
        }
    }

    fn select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.select_first();
        self.after_selection(ix, cx);
    }

    fn select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.state.select_last();
        self.after_selection(ix, cx);
    }

    fn next_folder(&mut self, _: &NextFolder, _: &mut Window, cx: &mut Context<Self>) {
        // A folder key leaves the search, also one still waiting for a pause in typing.
        if self.state.move_folder(1) {
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.clear_search_box(cx);
        cx.notify();
    }

    fn prev_folder(&mut self, _: &PrevFolder, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.move_folder(-1) {
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.clear_search_box(cx);
        cx.notify();
    }

    /// A folder change ends the search: the box is emptied too, so it does not run again.
    fn clear_search_box(&mut self, cx: &mut Context<Self>) {
        if !self.search.read(cx).text().is_empty() {
            self.search.update(cx, |input, cx| input.set_text("", cx));
        }
    }

    fn on_resize(&mut self, e: &DragMoveEvent<ResizeHandle>, window: &mut Window, cx: &mut Context<Self>) {
        let pos = e.event.position;
        let size = window.viewport_size();
        let before = self.layout.clone();
        match e.drag(cx) {
            ResizeHandle::Sidebar => self.layout.drag_sidebar(pos.x.into(), size.width.into()),
            ResizeHandle::List => self.layout.drag_list(pos.x.into(), size.width.into()),
            ResizeHandle::Activity => {
                let k = self.text_scale();
                let bottom: f32 = f32::from(size.height) - STATUS_BAR_H * k;
                self.layout.drag_activity(pos.y.into(), bottom, TITLE_BAR_H * k)
            }
            ResizeHandle::Column(column) => self.drag_column(*column, pos.x.into()),
        }
        if self.layout != before {
            self.layout_dirty = true;
            cx.notify();
        }
    }

    fn folder_title(&self) -> String {
        if self.state.search.is_some() {
            return "Search results".into();
        }
        if self.state.all_inboxes {
            return "All inboxes".into();
        }
        self.state
            .selected_folder
            .and_then(|id| self.state.folder(id))
            .map(|f| f.display_name())
            .unwrap_or_else(|| "No folder".into())
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(scaled(TITLE_BAR_H))
            .px_3()
            .bg(Theme::bar())
            .border_b_1()
            .border_color(Theme::border())
            .text_xs()
            .child(gpui::img(app_icon()).debug_selector(|| "app-icon".into()).size(scaled(18.)).flex_none())
            .child(
                div()
                    .font_family(Theme::mono_family())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Theme::accent())
                    .child("rustle"),
            )
            .child(
                div()
                    .flex()
                    .h_full()
                    .child(
                        screen_tab("screen-mail", Icon::Envelope, "Mail", self.screen == Screen::Mail)
                            .on_click(cx.listener(|this, _, _, cx| this.show_screen(Screen::Mail, cx))),
                    )
                    .child(
                        screen_tab("screen-calendar", Icon::Calendar, "Calendar", self.screen == Screen::Calendar)
                            .on_click(cx.listener(|this, _, _, cx| this.show_screen(Screen::Calendar, cx))),
                    )
                    .child(
                        screen_tab("screen-contacts", Icon::Person, "Contacts", self.screen == Screen::Contacts)
                            .on_click(cx.listener(|this, _, _, cx| this.show_screen(Screen::Contacts, cx))),
                    ),
            )
            .when(self.screen == Screen::Mail, |d| d.child(div().text_color(Theme::muted()).child(self.folder_title())))
            .child(div().flex_1())
            .when(self.screen == Screen::Mail, |d| {
                d.child(
                    div()
                        .id("search")
                        .key_context("SearchBox")
                        .on_action(cx.listener(Self::clear_search))
                        .on_action(cx.listener(Self::search_to_list))
                        .w(scaled(280.))
                        .child(self.search.clone()),
                )
                .children(self.render_save_search(cx))
            })
            // On the mail screen the orange New mail button of the folder list does this.
            .when(self.screen != Screen::Mail, |d| {
                d.child(
                    hint_button("new-message", "New mail", "")
                        .debug_selector(|| "new-message".into())
                        .on_click(cx.listener(|this, _, _, cx| this.start_compose(ComposeKind::New, cx))),
                )
            })
            .children(self.snoozed_button(cx))
            .when(!self.drafts.is_empty(), |d| {
                d.child(
                    hint_button("drafts-button", "Drafts", "")
                        .debug_selector(|| "drafts-button".into())
                        .when(self.show_drafts, |d| d.bg(Theme::selected()))
                        .child(
                            div()
                                .font_family(Theme::mono_family())
                                .text_color(Theme::accent())
                                .child(self.drafts.len().to_string()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_drafts(cx))),
                )
            })
            .when(!self.outbox.is_empty(), |d| {
                d.child(
                    hint_button("outbox-button", "Outbox", "")
                        .debug_selector(|| "outbox-button".into())
                        .when(self.show_outbox, |d| d.bg(Theme::selected()))
                        .child(
                            div()
                                .font_family(Theme::mono_family())
                                .text_color(Theme::accent())
                                .child(self.outbox.len().to_string()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_outbox(cx))),
                )
            })
            .child(
                hint_button("sync", "Sync", "F5")
                    .on_click(cx.listener(|this, _, w, cx| this.sync_all(&SyncAll, w, cx))),
            )
            .child(
                hint_button("settings", "Settings", "Ctrl ,")
                    .debug_selector(|| "settings-button".into())
                    .on_click(cx.listener(|this, _, _, cx| this.show_settings(cx))),
            )
            .child(
                hint_button("activity", if self.layout.show_activity { "Hide activity" } else { "Activity" }, "Ctrl `")
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_activity(&ToggleActivity, w, cx))),
            )
    }

    /// The next page of stored mail, asked for when the end of the list came into view.
    fn show_more_messages(&mut self, cx: &mut Context<Self>) {
        self.more_scheduled = false;
        if self.state.show_more() {
            cx.notify();
        }
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let cmds = self.state.load_older();
        self.send_all(cmds);
        cx.notify();
    }

    fn render_message_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Rows on screen; a closed conversation is one row for several messages.
        let rows = self.state.messages.len();
        let count = self.state.loaded_len();
        let footer = self.state.footer();
        let rows = rows + usize::from(footer != ListFooter::None);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .h(scaled(34.))
            .px_3()
            .border_b_1()
            .border_color(Theme::border())
            .text_xs()
            .text_color(Theme::muted())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(Theme::text())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.folder_title()),
            )
            .child(div().flex_1())
            .when(self.state.can_mark_all_read(), |d| {
                d.child(
                    hint_button("mark-all-read", "Mark all read", "")
                        .flex_none()
                        .debug_selector(|| "mark-all-read".into())
                        .on_click(cx.listener(|this, _, w, cx| this.mark_all_read(&MarkAllRead, w, cx))),
                )
            })
            .when(self.state.can_empty_folder(), |d| {
                d.child(
                    hint_button("empty-folder", "Empty", "")
                        .flex_none()
                        .debug_selector(|| "empty-folder".into())
                        .on_click(cx.listener(|this, _, _, cx| this.empty_folder(cx))),
                )
            })
            .child(div().debug_selector(|| "message-count".into()).font_family(Theme::mono_family()).child(
                match (count, footer) {
                    (_, ListFooter::MoreHere) => format!("{count}+ messages"),
                    (1, _) => "1 message".to_string(),
                    _ => format!("{count} messages"),
                },
            ));

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.fitted.1))
            .h_full()
            .child(header)
            .children(self.render_quick_filter(cx))
            .child(self.render_columns_row(cx))
            .children((rows == 0).then(|| self.render_empty_list()))
            .when(rows > 0, |d| {
                d.child(
                    uniform_list(
                        "messages",
                        rows,
                        cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                            range
                                .map(|ix| {
                                    // The row after the last message offers more mail.
                                    if ix >= this.state.messages.len() {
                                        let footer = this.state.footer();
                                        if footer == ListFooter::MoreHere && !this.more_scheduled {
                                            this.more_scheduled = true;
                                            cx.defer_in(window, |this, _, cx| this.show_more_messages(cx));
                                        }
                                        return footer_row(ix, footer)
                                            .on_click(cx.listener(|this, _, _, cx| this.load_older(cx)));
                                    }
                                    let m = &this.state.messages[ix];
                                    let ids = this.state.drag_ids(ix);
                                    let dragged = DraggedMessage {
                                        subject: if ids.len() > 1 {
                                            format!("{} messages", ids.len()).into()
                                        } else {
                                            shown_subject(&m.subject).into()
                                        },
                                        ids,
                                    };
                                    message_row(this, ix, cx)
                                        .on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()))
                                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                            this.click_row(ix, ev.modifiers(), window, cx);
                                            let plain = !ev.modifiers().shift && !ev.modifiers().secondary(cx);
                                            if ev.click_count() == 2 && plain {
                                                this.pop_out_selected(cx);
                                            }
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                                this.row_menu(ix, ev.position, window, cx)
                                            }),
                                        )
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.list_scroll)
                    .flex_1(),
                )
            })
    }

    fn render_reading_pane(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let pane = match &self.compose {
            Some(c) => div().flex().flex_col().flex_1().min_w_0().h_full().child(c.clone()).into_any_element(),
            None if self.show_drafts => self.render_drafts(cx).into_any_element(),
            None if self.show_outbox => self.render_outbox(cx).into_any_element(),
            None if self.show_snoozed => self.render_snoozed(cx).into_any_element(),
            None => self.render_message_pane(cx).into_any_element(),
        };
        self.invite_confirm.pane_drawn();
        pane
    }

    /// The list of messages that were started and not sent.
    fn render_drafts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut pane = div()
            .id("drafts")
            .debug_selector(|| "drafts".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(14.))
            .gap_1()
            .text_sm()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child("Drafts"))
            .child(div().pb_2().text_xs().text_color(Theme::muted()).child(
                "Messages you started and did not send. Click one to go on writing. They are kept on this computer only.",
            ));
        for (ix, draft) in self.drafts.iter().enumerate() {
            let id = draft.id;
            let c = &draft.content;
            let subject = if c.subject.trim().is_empty() { "(no subject)".to_string() } else { c.subject.clone() };
            let to = if c.to.trim().is_empty() { "(no recipient yet)".to_string() } else { format!("To: {}", c.to) };
            let asking = self.confirm_draft_delete == Some(id);
            pane = pane.child(
                div()
                    .id(("draft", id.0 as u64))
                    .debug_selector(move || format!("draft-{ix}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .h(scaled(46.))
                    .px_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(Theme::border())
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.resume_draft(id, cx)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_color(Theme::bright()).child(subject))
                            .child(div().truncate().text_xs().text_color(Theme::muted()).child(to)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(Theme::mono_family())
                            .text_xs()
                            .text_color(Theme::muted())
                            .child(format_date(draft.updated_at)),
                    )
                    .child(
                        div()
                            .id(("draft-delete", id.0 as u64))
                            .debug_selector(move || format!("draft-delete-{ix}"))
                            .flex_none()
                            .px_2()
                            .text_xs()
                            .text_color(if asking { Theme::error() } else { Theme::muted() })
                            .hover(|s| s.text_color(Theme::error()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.delete_draft(id, cx);
                            }))
                            .child(if asking { "Delete? Click again" } else { "Delete" }),
                    ),
            );
        }
        pane
    }

    fn render_message_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = div()
            .id("reading")
            .debug_selector(|| "reading".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.reading_scroll);
        let count = self.state.selection_len();
        if count > 1 {
            return pane
                .items_center()
                .justify_center()
                .gap_4()
                .child(
                    div()
                        .debug_selector(|| "selection-count".into())
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Theme::bright())
                        .child(format!("{} messages selected", self.state.selection().len())),
                )
                .child(self.render_actions("selection-actions", cx))
                .when(self.move_menu, |d| d.child(self.render_move_menu(cx)))
                .when(self.snooze_menu, |d| d.child(self.render_snooze_menu(cx)))
                .child(
                    div()
                        .text_xs()
                        .text_color(Theme::muted())
                        .child("Ctrl+click adds a message, Shift+click selects a range, Esc goes back to one."),
                );
        }
        let Some(m) = self.state.selected() else {
            return pane.items_center().justify_center().text_sm().text_color(Theme::muted()).child("Select a message");
        };

        let (name, email) = match &m.from {
            Some(a) => (one_line(a.display()), a.email.clone()),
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
            format!("to {}", one_line(&m.to.iter().map(|a| a.display().to_string()).collect::<Vec<_>>().join(", ")))
        };

        let head = div()
            .flex()
            .flex_col()
            .gap_4()
            .px(px(28.))
            .py(px(22.))
            .child(self.render_subject(m, cx))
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
                            .size(scaled(32.))
                            .rounded(px(4.))
                            .bg(Theme::initials_bg())
                            .text_color(Theme::initials_text())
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
                                    .debug_selector(|| "mail-from".into())
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(name),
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
            .child(self.render_actions("message-actions", cx))
            .when(self.move_menu, |d| d.child(self.render_move_menu(cx)))
            .when(self.snooze_menu, |d| d.child(self.render_snooze_menu(cx)))
            .children(self.render_thread_note(cx))
            .child(self.render_body(m.id, cx));
        if !self.shows_page(m.id) {
            return pane.child(head);
        }
        // The original look: the header keeps its place at the top (it scrolls by itself
        // when it is long) and the page of the mail fills the rest and scrolls in itself.
        div()
            .id("reading")
            .debug_selector(|| "reading".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id("reading-top")
                    .debug_selector(|| "reading-top".into())
                    .flex()
                    .flex_col()
                    .flex_none()
                    .max_h(gpui::relative(0.6))
                    .overflow_y_scroll()
                    .track_scroll(&self.reading_scroll)
                    .child(head.pb(px(6.))),
            )
            .child(self.render_page_slot(m.id))
    }

    /// Under the buttons of a closed conversation: this is its newest mail, and the
    /// buttons act on all of it.
    fn render_thread_note(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let row = self.state.selected_message?;
        let ThreadRow::Lead { count, open: false, .. } = self.state.thread_row(row) else { return None };
        Some(
            div()
                .debug_selector(|| "thread-note".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(Theme::muted())
                .child(format!(
                    "Newest of {count} messages in this conversation. Delete, Move, Flag and Mark read act on all {count}."
                ))
                .child(
                    hint_button("thread-show-all", "Show all", "→")
                        .debug_selector(|| "thread-show-all".into())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_thread_open(Some(row), true, cx))),
                ),
        )
    }

    /// The folder list under "Move to…".
    fn render_move_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

    fn render_body(&self, id: MessageId, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.invite_confirm.seen(id);
        let muted = |text: String| div().text_sm().text_color(Theme::muted()).child(text);
        match &self.state.body {
            BodyView::Ready(b, body) if *b == id => self.render_body_text(id, body, cx).into_any_element(),
            BodyView::Failed(b, err) if *b == id => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().text_color(Theme::error()).child(format!("Could not load this message: {err}")))
                .child(
                    hint_button("retry-body", "Try again", "")
                        .debug_selector(|| "retry-body".into())
                        .on_click(cx.listener(|this, _, _, cx| this.retry_body(cx))),
                )
                .into_any_element(),
            _ => muted("Loading…".into()).debug_selector(|| "body-loading".into()).into_any_element(),
        }
    }

    fn render_body_text(&self, id: MessageId, body: &MessageBody, cx: &mut Context<Self>) -> impl IntoElement {
        let z = self.zoom.factor();
        let mut col = div()
            .flex()
            .flex_col()
            .max_w(scaled(760. * z))
            .text_size(zoom::mail_text(z))
            .text_color(Theme::text())
            .debug_selector(|| "body".into())
            .on_scroll(cx.listener(Self::zoom_by_wheel))
            .children(self.render_invite(id, body, cx));
        if !body.attachments.is_empty() {
            let mut chips = div().flex().flex_wrap().gap_2().pb_3();
            for att in &body.attachments {
                let a = att.clone();
                let save_as = att.clone();
                let ix = att.index;
                let flagged = self.flagged_by(id, ix).is_some();
                chips = chips.child(
                    div()
                        .id(("attachment", att.index))
                        .debug_selector({
                            let ix = att.index;
                            move || format!("attachment-{ix}")
                        })
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(scaled(26.))
                        .px_2()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if flagged { Theme::error() } else { Theme::border() })
                        .bg(Theme::sidebar())
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .text_xs()
                        .child(div().text_color(Theme::bright()).child(crate::attachments::display_name(&att.filename)))
                        .child(
                            div()
                                .font_family(Theme::mono_family())
                                .text_color(Theme::muted())
                                .child(human_size(att.size)),
                        )
                        .child(
                            div()
                                .id(("attachment-save", ix))
                                .debug_selector(move || format!("attachment-save-{ix}"))
                                .pl_2()
                                .border_l_1()
                                .border_color(Theme::border())
                                .text_color(Theme::muted())
                                .hover(|s| s.text_color(Theme::bright()))
                                .child("Save as…")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.save_attachment_as(id, save_as.clone(), cx);
                                })),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(id, a.clone(), cx))),
                );
            }
            col = col.child(chips);
            for att in body.attachments.iter().filter(|a| is_pdf(a)) {
                if let Some(preview) = self.render_pdf_preview(id, att, cx) {
                    col = col.child(preview);
                }
            }
            for att in &body.attachments {
                let Some((img, (w, h))) = self.pictures.get(&crate::state::attachment_key(att.index)) else { continue };
                // Fit inside 680 x 360 without stretching.
                let scale = (680. / w.max(1.)).min(360. / h.max(1.)).min(1.);
                let (w, h) = (w * scale, h * scale);
                let a = att.clone();
                let ix = att.index;
                col = col.child(
                    div().flex().flex_none().pb_3().child(
                        div()
                            .id(("attachment-preview", ix))
                            .debug_selector(move || format!("attachment-preview-{ix}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(id, a.clone(), cx)))
                            .child(
                                gpui::img(img.clone())
                                    .object_fit(gpui::ObjectFit::Contain)
                                    .rounded(px(3.))
                                    .when(w > 0. && h > 0., |i| i.w(px(w)).h(px(h))),
                            ),
                    ),
                );
            }
        }
        if self.state.pictures_blocked {
            let sender = self.state.blocked_pictures_sender();
            col = col.child(
                div()
                    .debug_selector(|| "pictures-bar".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .mb_3()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(if sender.is_some() {
                        "Pictures from the web are not loaded yet."
                    } else {
                        "Pictures from the web are not loaded for mail in Junk."
                    })
                    .child(
                        hint_button("show-pictures", "Show pictures", "")
                            .debug_selector(|| "show-pictures".into())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let cmds = this.state.show_blocked_pictures();
                                this.send_all(cmds);
                                cx.notify();
                            })),
                    )
                    .when_some(sender, |bar, email| {
                        bar.child(
                            div()
                                .id("always-show-pictures")
                                .debug_selector(|| "always-show-pictures".into())
                                .flex()
                                .items_center()
                                .h(scaled(24.))
                                .px_2()
                                .rounded(px(3.))
                                .text_color(Theme::text())
                                .cursor_pointer()
                                .hover(|s| s.bg(Theme::hover()))
                                .child(format!("Always show from {email}"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let cmds = this.state.always_show_pictures_from_sender();
                                    this.send_all(cmds);
                                    cx.notify();
                                })),
                        )
                    }),
            );
        }
        col = col.children(self.render_unsubscribe_bar(id, body, cx));
        col = col.children(self.render_look_switch(id, cx));
        if self.shows_page(id) {
            // The web view draws the mail itself, under this.
            return col;
        }
        if body.lines.is_empty() {
            return col.child(div().text_color(Theme::muted()).child("(this message has no text)"));
        }
        let sel = self.text_sel.filter(|(m, _)| *m == id).map(|(_, s)| s);
        let text = div()
            .id("body-text")
            .debug_selector(|| "body-text".into())
            .flex()
            .flex_col()
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e, _, cx| this.body_mouse_down(id, e, cx)))
            .on_mouse_move(cx.listener(move |this, e, _, cx| this.body_mouse_move(id, e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.text_dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.text_dragging = false));
        // A long message draws only the lines near the screen; the rest is empty
        // space of the height those lines had when they were last drawn.
        let count = body.lines.len();
        let pieces: Vec<Piece> = if self.draw_all_lines {
            (0..count).map(Piece::Line).collect()
        } else {
            let viewport = self.reading_scroll.bounds();
            // A scroll past the end is cut back to the end before this frame is painted.
            let furthest = f32::from(self.reading_scroll.max_offset().y).max(0.);
            let scrolled = (-f32::from(self.reading_scroll.offset().y)).clamp(0., furthest);
            let screen = f32::from(viewport.size.height);
            let margin = screen.max(600.);
            let visible = scrolled - margin..scrolled + screen + margin;
            self.line_window.borrow().plan(id, count, visible, |ix| body.lines[ix].image.is_some())
        };
        let mut lines = div().flex().flex_col();
        for piece in &pieces {
            lines = match piece {
                Piece::Line(ix) => lines.child(self.render_body_line(*ix, &body.lines[*ix], sel, cx)),
                Piece::Gap { height, .. } => lines.child(div().flex_none().h(px(*height))),
            };
        }
        let measured = self.line_window.clone();
        let scroll = self.reading_scroll.clone();
        let lines = lines.on_children_prepainted(move |children, window, _| {
            let viewport = scroll.bounds();
            // From window coordinates to "pixels below the top of everything that scrolls".
            let shift = f32::from(viewport.top()) + f32::from(scroll.offset().y);
            let drawn: Vec<(f32, f32)> =
                children.iter().map(|b| (f32::from(b.top()) - shift, f32::from(b.size.height))).collect();
            let width = children.first().map(|b| f32::from(b.size.width)).unwrap_or(0.);
            let top = -f32::from(scroll.offset().y);
            let on_screen = top..top + f32::from(viewport.size.height);
            if measured.borrow_mut().record(id, count, &pieces, &drawn, width, on_screen) {
                window.request_animation_frame();
            }
        });
        col.child(text.child(lines))
    }

    /// Turn stored picture bytes into drawable images, once per picture, after
    /// their virus check. The bytes decide the type; SVG and pictures too big to
    /// decode are never drawn.
    fn sync_pictures(&mut self, cx: &mut Context<Self>) {
        self.sync_picture_checks(cx);
        let keep: Vec<String> = self.pictures.keys().filter(|src| self.picture_allowed(src)).cloned().collect();
        self.pictures.retain(|src, _| keep.contains(src));
        for (src, pic) in &self.state.pictures {
            if self.pictures.contains_key(src) || !self.picture_allowed(src) {
                continue;
            }
            let Some(format) = rustle_engine::images::drawable(&pic.data).and_then(image_format) else { continue };
            let size = imagesize::blob_size(&pic.data).map(|s| (s.width as f32, s.height as f32)).unwrap_or((0., 0.));
            self.pictures.insert(src.clone(), (Arc::new(gpui::Image::from_bytes(format, pic.data.to_vec())), size));
        }
    }

    fn render_body_line(
        &self,
        ix: usize,
        line: &BodyLine,
        sel: Option<TextSelection>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let content: gpui::AnyElement = if let Some(image) = &line.image {
            self.render_picture(ix, image, cx)
        } else if line.is_blank() {
            div().h(zoom::blank_line(self.zoom.factor())).into_any_element()
        } else {
            let marked = sel.and_then(|s| s.in_line(ix, line.spans.iter().map(|s| s.text.len()).sum()));
            let mut text = String::new();
            let mut highlights = Vec::new();
            let mut links = Vec::new();
            let mut targets = Vec::new();
            for span in &line.spans {
                let start = text.len();
                text.push_str(&span.text);
                let range = start..text.len();
                let mut style = gpui::HighlightStyle::default();
                if span.bold {
                    style.font_weight = Some(FontWeight::BOLD);
                }
                if span.italic {
                    style.font_style = Some(gpui::FontStyle::Italic);
                }
                if let Some(url) = &span.link {
                    style.color = Some(Theme::link());
                    style.underline = Some(gpui::UnderlineStyle { thickness: px(1.), color: None, wavy: false });
                    links.push(range.clone());
                    targets.push(url.clone());
                }
                for (part, is_marked) in selection::split_by(range, marked.as_ref()) {
                    let mut style = style;
                    if is_marked {
                        style.background_color = Some(Theme::text_marked());
                    }
                    if style != gpui::HighlightStyle::default() {
                        highlights.push((part, style));
                    }
                }
            }
            let styled = gpui::StyledText::new(text).with_highlights(highlights);
            let layout = styled.layout().clone();
            let view = cx.entity().downgrade();
            let interactive = gpui::InteractiveText::new(("body-line", ix), styled).on_click(links, move |i, _, cx| {
                if let Some(url) = targets.get(i) {
                    let url = url.clone();
                    let _ = view.update(cx, |this, cx| this.open_link(&url, cx));
                }
            });
            let tracked = TrackedText { inner: interactive, line: ix, layout, seen: self.body_layouts.clone() };
            let z = self.zoom.factor();
            let line_px = self.settings.line_spacing.line_px() * z;
            let row = div().min_h(scaled(line_px)).line_height(scaled(line_px)).child(tracked);
            if line.heading {
                // Padding, not a margin: line heights must add up (see `body_window`).
                row.text_size(gpui::rems(z))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .pt_1()
                    .into_any_element()
            } else {
                row.into_any_element()
            }
        };
        let mut el = content;
        for _ in 0..line.quote.min(6) {
            el = div()
                .border_l_2()
                .border_color(Theme::quote_bar())
                .pl_3()
                .text_color(Theme::muted())
                .child(el)
                .into_any_element();
        }
        el
    }

    fn render_picture(&self, ix: usize, image: &rustle_domain::BodyImage, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some((img, (w, h))) = self.pictures.get(&image.src) else {
            // Not loaded (yet, or not at all): show its description if it has one.
            return if image.alt.is_empty() {
                div().into_any_element()
            } else {
                div().text_xs().text_color(Theme::muted()).child(format!("[{}]", image.alt)).into_any_element()
            };
        };
        let max_w = 680.;
        let (w, h) = if *w > max_w { (max_w, h * max_w / w) } else { (*w, *h) };
        let el = gpui::img(img.clone())
            .max_w_full()
            .object_fit(gpui::ObjectFit::Contain)
            .when(w > 0. && h > 0., |i| i.w(px(w)).h(px(h)));
        let mut wrap = div().id(("picture-box", ix)).py_1().debug_selector(move || format!("picture-{ix}")).child(el);
        if let Some(link) = &image.link {
            let link = link.clone();
            wrap = wrap.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.open_link(&link, cx)));
        }
        wrap.into_any_element()
    }

    /// Web links open in the browser; mail links start a new message here.
    pub(crate) fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let lower = url.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("mailto:").map(|_| &url[7..]) {
            let address = rest.split('?').next().unwrap_or("").to_string();
            tracing::info!("mail link opened in compose");
            self.start_compose_to(ComposeKind::New, Some(address), cx);
        } else if (lower.starts_with("https://") || lower.starts_with("http://"))
            && let Some(open) = self.checked_link(url, cx)
        {
            self.open_web_link(&open, cx);
        }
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
            .h(px(self.layout.activity_h))
            .bg(Theme::sidebar())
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

    /// The update button in the status bar: download, progress, or restart.
    fn render_update(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (label, clickable) = match &self.state.update {
            crate::state::Update::None => return None,
            crate::state::Update::Available(v) => (format!("Rustle {v} is available · Download"), true),
            crate::state::Update::Downloading(v) => (format!("Downloading Rustle {v}…"), false),
            crate::state::Update::Ready { version, .. } => (format!("Restart to update to {version}"), true),
        };
        Some(
            div()
                .id("update")
                .debug_selector(|| "update".into())
                .px_2()
                .rounded(px(3.))
                .text_color(Theme::accent())
                .when(clickable, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .on_click(cx.listener(|this, _, _, cx| this.update_clicked(cx)))
                })
                .child(label)
                .into_any_element(),
        )
    }

    fn update_clicked(&mut self, cx: &mut Context<Self>) {
        match self.state.update.clone() {
            crate::state::Update::Available(_) => {
                let cmds = self.state.download_update();
                self.send_all(cmds);
            }
            crate::state::Update::Ready { path, .. } => {
                if self.compose.iter().chain(self.popped.iter().map(|p| &p.compose)).any(|c| {
                    let c = c.read(cx);
                    c.busy || c.is_edited(cx)
                }) {
                    self.state.status = Status::Error("Send or discard your message first, then restart.".into());
                } else if cfg!(test) {
                    tracing::info!("update install skipped in tests");
                } else {
                    match crate::installer::install_and_restart(&path) {
                        // The new version is starting: stop at once, without waiting for
                        // a web view that is being made (two Rustles would run side by side).
                        Ok(()) => {
                            self.before_quit(cx);
                            cx.quit();
                        }
                        Err(e) => {
                            tracing::error!(error = %e, "update install failed");
                            self.state.status = Status::Error(format!("Update: {e}"));
                        }
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// "⚠ 3" in the status bar when problems were noted; a click opens the list above it.
    fn render_notices_chip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let notices = &self.state.notices;
        if notices.is_empty() {
            return None;
        }
        let unseen = notices.unseen();
        let label = if unseen > 0 { format!("⚠ {unseen} new") } else { format!("⚠ {}", notices.len()) };
        let chip = div()
            .id("notices")
            .debug_selector(|| "notices".into())
            .relative()
            .px_1()
            .rounded_sm()
            .cursor_pointer()
            .hover(|s| s.bg(Theme::selected()))
            .text_color(if unseen > 0 { Theme::error() } else { Theme::muted() })
            .child(label)
            .on_click(cx.listener(|view, _, _, cx| {
                view.notices_open = !view.notices_open;
                view.state.notices.mark_seen();
                cx.notify();
            }));
        Some(chip.when(self.notices_open, |chip| chip.child(gpui::deferred(self.render_notices_list(cx)))))
    }

    fn render_notices_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.state.notices.iter().map(|n| {
            div()
                .flex()
                .gap_2()
                .py_1()
                .child(div().flex_none().text_color(Theme::muted()).child(n.at.format("%H:%M").to_string()))
                .child(div().text_color(Theme::text()).child(n.text.clone()))
        });
        div()
            .id("notices-list")
            .debug_selector(|| "notices-list".into())
            .absolute()
            .bottom(scaled(STATUS_BAR_H))
            .left_0()
            .w(px(460.))
            .max_h(px(320.))
            .overflow_y_scroll()
            .p_2()
            .bg(Theme::bar())
            .border_1()
            .border_color(Theme::border())
            .rounded_md()
            .shadow_lg()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .pb_1()
                    .child(div().flex_1().text_color(Theme::bright()).child("Recent problems"))
                    .child(
                        div()
                            .id("notices-clear")
                            .debug_selector(|| "notices-clear".into())
                            .px_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(Theme::selected()))
                            .child("Clear")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.notices.clear();
                                if matches!(view.state.status, Status::Error(_)) {
                                    view.state.status = Status::Ok("Problems cleared".into());
                                }
                                view.notices_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .children(rows)
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .h(scaled(STATUS_BAR_H))
            .px_3()
            .bg(Theme::bar())
            .border_t_1()
            .border_color(Theme::border())
            .font_family(Theme::mono_family())
            .text_xs()
            .text_color(Theme::muted())
            .child(div().flex().gap_1().child(div().text_color(dot).child("●")).child(div().truncate().child(text)))
            .when(matches!(self.state.status, Status::Error(_)) && self.state.syncing_accounts() > 0, |bar| {
                bar.child(format!("syncing {} account(s)", self.state.syncing_accounts()))
            })
            .children(self.render_notices_chip(cx))
            .children(self.render_undo_button(cx))
            .child(last)
            .child(div().flex_1())
            .children(self.render_update(cx))
            .child(format!("{} unread", self.state.total_unread()))
            .child(kinds)
    }
}

/// A thin draggable edge between panes.
fn resize_handle(id: &'static str, handle: ResizeHandle) -> impl IntoElement {
    let vertical = handle != ResizeHandle::Activity;
    let line = div().bg(Theme::border());
    let line = if vertical { line.w(px(1.)).h_full() } else { line.h(px(1.)).w_full() };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .when(vertical, |d| d.w(px(HANDLE)).h_full().cursor_col_resize())
        .when(!vertical, |d| d.h(px(HANDLE)).w_full().cursor_row_resize())
        .hover(|s| s.bg(Theme::selected()))
        .child(line)
        .on_drag(handle, |_, _, _, cx| cx.new(|_| DragGhost))
}

/// The row under the last message: more mail here, or older mail on the server.
fn footer_row(ix: usize, footer: ListFooter) -> gpui::Stateful<gpui::Div> {
    let (text, clickable) = match footer {
        ListFooter::None => (String::new(), false),
        ListFooter::MoreHere => ("Loading more messages…".to_string(), false),
        ListFooter::LoadingOlder => ("Getting older mail from the server…".to_string(), false),
        ListFooter::OlderOnServer(1) => ("1 older message on the server. Click to load it.".to_string(), true),
        ListFooter::OlderOnServer(n) => (format!("{n} older messages on the server. Click to load more."), true),
    };
    div()
        .id(ix)
        .debug_selector(|| "list-footer".into())
        .w_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .h(scaled(32.))
        .px_3()
        .text_xs()
        .text_color(if clickable { Theme::accent() } else { Theme::muted() })
        .when(clickable, |d| d.cursor_pointer().hover(|s| s.bg(Theme::hover())))
        .child(div().truncate().child(text))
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
fn screen_tab(id: &'static str, picture: Icon, label: &'static str, chosen: bool) -> gpui::Stateful<gpui::Div> {
    let color = if chosen { Theme::text() } else { Theme::muted() };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .gap(px(6.))
        .h_full()
        .px(px(12.))
        .cursor_pointer()
        .text_color(color)
        // The chosen screen has an orange line under it.
        .border_b_2()
        .border_color(if chosen { Theme::accent() } else { gpui::transparent_black() })
        .when(!chosen, |d| d.hover(|s| s.text_color(Theme::text())))
        .child(icon(picture, 14., color))
        .child(label)
}

fn hint_button(id: impl Into<gpui::ElementId>, label: &'static str, key: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(scaled(24.))
        .px_2()
        .rounded(px(3.))
        .text_color(Theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(Theme::hover()))
        .child(label)
        .child(div().font_family(Theme::mono_family()).text_color(Theme::muted()).child(key))
}

/// The Rustle icon for the title bar, decoded once.
fn app_icon() -> Arc<gpui::Image> {
    static ICON: std::sync::OnceLock<Arc<gpui::Image>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../../assets/icons/rustle-icon-32.png");
        Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png.to_vec()))
    })
    .clone()
}

fn is_pdf(att: &AttachmentInfo) -> bool {
    att.mime == "application/pdf" || att.filename.to_ascii_lowercase().ends_with(".pdf")
}

/// A link from a mail as a clean http(s) address, or None. Only what the URL
/// parser wrote goes to the shell (spaces and quotes encoded), never the mail's raw text.
fn image_format(mime: &str) -> Option<gpui::ImageFormat> {
    use gpui::ImageFormat::*;
    Some(match mime {
        "image/png" => Png,
        "image/jpeg" | "image/jpg" | "image/pjpeg" => Jpeg,
        "image/gif" => Gif,
        "image/webp" => Webp,
        "image/bmp" => Bmp,
        "image/tiff" => Tiff,
        "image/x-icon" | "image/vnd.microsoft.icon" => Ico,
        _ => return None,
    })
}

pub(crate) fn human_size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.check_pdf_big();
        self.state.settle_delete_question();
        self.body_layouts.borrow_mut().clear();
        // Problems the view itself put on the status line (an attachment that would
        // not save, a link that would not open) go in the notice list too.
        self.state.note_problem();
        // Another message starts at its top, not where the last one was scrolled to.
        let shown = match &self.state.body {
            BodyView::Ready(id, _) | BodyView::Loading(id) | BodyView::Failed(id, _) => Some(*id),
            BodyView::Nothing => None,
        };
        if shown != self.reading_shown {
            self.reading_shown = shown;
            self.reading_scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
        if let Some(handle) = self.pending_focus.take() {
            window.focus(&handle, cx);
        }
        self.use_colours(window, cx);
        // Pictures first: their checks decide what the web view may show.
        self.sync_page_pictures();
        self.sync_pictures(cx);
        self.sync_web(window, cx);
        self.sync_pdfs(cx);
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
            .aria_label("Rustle")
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
            .child(self.render_title_bar(cx))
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
                d.child(resize_handle("activity-handle", ResizeHandle::Activity)).child(self.render_activity())
            })
            .children(self.render_undo_send(cx))
            .child(self.render_status_bar(cx));

        div()
            .relative()
            .size_full()
            .font_family(self.font_family())
            .text_color(Theme::text())
            .child(main)
            // A mail file dropped on the window opens; other files only count in a message being written.
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                if this.compose.is_none() {
                    this.open_mail_files(paths.paths().to_vec(), cx);
                }
            }))
            .children(self.render_pdf_big(f32::from(window.viewport_size().width), cx))
            .when_some(self.menu, |d, menu| d.child(self.render_menu(menu, cx)))
            .children(self.render_rules_dialog())
            .when(self.keys_open, |d| d.child(self.render_key_list(cx)))
            .when_some(self.folder_dialog.clone(), |d, dialog| {
                d.child(
                    div()
                        .id("folder-dialog-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .bg(gpui::hsla(0., 0., 0., 0.55))
                        .child(dialog),
                )
            })
            .when_some(self.password_dialog.clone(), |d, dialog| {
                d.child(
                    div()
                        .id("password-dialog-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .bg(gpui::hsla(0., 0., 0., 0.55))
                        .child(dialog),
                )
            })
            .when_some(self.settings_view.clone(), |d, view| {
                d.child(
                    div()
                        .id("settings-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .bg(gpui::hsla(0., 0., 0., 0.55))
                        .child(view),
                )
            })
            .when_some(self.web_form.clone(), |d, form| d.child(web_calendars::overlay(form)))
            .when_some(self.event_form.clone(), |d, form| {
                d.child(
                    div()
                        .id("event-form-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::hsla(0., 0., 0., 0.55))
                        .child(form),
                )
            })
            .when_some(self.form.clone(), |d, form| {
                d.child(
                    div()
                        .id("form-overlay")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::hsla(0., 0., 0., 0.55))
                        .child(form),
                )
            })
            .children(self.render_link_warning(cx))
            .children(self.render_delete_question(cx))
            .children(self.render_unsubscribe_card(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
