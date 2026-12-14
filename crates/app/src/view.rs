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
use crate::compose::{ComposeEvent, ComposeView, Sender};
use crate::compose_logic::{ComposeKind, seed};
use crate::contacts_view::{ContactsEvent, ContactsView};
use crate::event_form::{EventForm, EventFormEvent};
use crate::folder_dialog::{FolderAsk, FolderDialog, FolderDialogEvent};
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

mod actions;
mod columns_row;
mod compose_window;
mod invite;
mod keys;
mod mail_file;
mod message_row;
mod outbox;
mod pdf_big;
mod reader;
pub use reader::{quit_from_anywhere, set_main_window};
mod reminders;
mod safe_link;
mod sidebar;
mod web;
mod window_place;
mod zoom;

use message_row::{MEMBER_STEP, message_row};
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
        ArchiveMessage,
        OpenMoveMenu,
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
    Move,
    Delete,
    OpenWindow,
    CopyText,
    SaveEml,
    ViewSource,
    ToggleColumn(Column),
    MarkFolderRead(FolderId),
    NewFolder(AccountId, Option<FolderId>),
    RenameFolder(FolderId),
    DeleteFolder(FolderId),
    SyncAccount(AccountId),
    AccountSettings(AccountId),
    /// One place up (-1) or down (+1) in the folder list.
    StepFolder(FolderId, isize),
    StepAccount(AccountId, isize),
}
const TITLE_BAR_H: f32 = 36.0;
const STATUS_BAR_H: f32 = 24.0;
/// The window's title: the unread mail of all inboxes comes first, so it also shows on a narrow taskbar button.
pub fn window_title(unread: u32) -> String {
    if unread == 0 { "Rustle".into() } else { format!("({unread}) Rustle") }
}

/// How long an unread message must stay open before it counts as read.
const READ_DELAY: Duration = Duration::from_millis(1500);
/// A delete waits this long before it goes to the mail server, so it can be undone.
pub(crate) const UNDO_TIME: Duration = Duration::from_secs(5);

/// A delete that has not gone to the mail server yet.
struct HeldDelete {
    cmds: Vec<Command>,
    ids: Vec<MessageId>,
    /// Sends it when the time is up. Dropped (and so stopped) when it is undone or sent earlier.
    _timer: gpui::Task<()>,
}
/// A search starts this long after the last key, so typing a word is one search and not one per letter.
pub const SEARCH_DELAY: Duration = Duration::from_millis(150);
/// How often the clock is compared with the calendar's reminders.
const REMINDER_CHECK: Duration = Duration::from_secs(20);
const REMINDER_FIRST_CHECK: Duration = Duration::from_secs(2);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("MailView");
    // Plain letters must not fire while typing in a text field.
    let letters = Some("MailView && !TextInput && !TextArea");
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
        KeyBinding::new("c", NewMessage, letters),
        KeyBinding::new("ctrl-r", Reply, ctx),
        KeyBinding::new("r", Reply, letters),
        KeyBinding::new("ctrl-shift-r", ReplyAll, ctx),
        KeyBinding::new("ctrl-f", Forward, ctx),
        KeyBinding::new("ctrl-z", UndoDelete, letters),
        KeyBinding::new("delete", DeleteMessage, letters),
        KeyBinding::new("ctrl-d", DeleteMessage, letters),
        KeyBinding::new("a", ArchiveMessage, letters),
        KeyBinding::new("e", ArchiveMessage, letters),
        KeyBinding::new("m", OpenMoveMenu, letters),
        KeyBinding::new("escape", CloseMenu, letters),
        KeyBinding::new("ctrl-c", CopyText, letters),
        KeyBinding::new("ctrl-e", FocusSearch, ctx),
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
    layout_file: LayoutFile,
    layout_dirty: bool,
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
    /// PDF previews of the open message, by attachment index.
    pdfs: HashMap<(MessageId, usize), PdfView>,
    /// The PDF page that is shown big, over the window.
    pdf_big: Option<pdf_big::PdfBig>,
    /// Holds the keyboard while a PDF page is shown big.
    pdf_big_focus: FocusHandle,
    search: Entity<TextInput>,
    _search_sub: Subscription,
    _quit_sub: Subscription,
    /// Quit was asked for while a web view was still being made: the app stops right after.
    quit_wanted: bool,
    /// The window the web view sits in, for closing it once the web view is there.
    web_window: Option<gpui::AnyWindowHandle>,
    /// The app was told to stop from here (tests look at this).
    #[cfg(test)]
    pub(crate) has_quit: bool,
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
    _folder_dialog_sub: Option<Subscription>,
    /// The database key and where it is kept; `None` in the demo.
    security: Option<Security>,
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
    held_delete: Option<HeldDelete>,
    /// The mail the web view shows in this frame (the reading pane then draws no text for it).
    web_shows: Option<MessageId>,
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
        }
        let layout = layout_file.0.as_deref().map(Layout::load).unwrap_or_default();
        let search = cx.new(|cx| TextInput::new("Search all mail   Ctrl E", 0, cx));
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
        let state = match only {
            Some(message) => MailState::single(store.clone(), message),
            None => MailState::arranged(store.clone(), layout.collapsed.clone(), layout.order.clone()),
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
            layout_dirty: false,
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
            more_scheduled: false,
            drafts: store.list_drafts().unwrap_or_default(),
            show_drafts: false,
            confirm_draft_delete: None,
            outbox: store.outbox_list().unwrap_or_default(),
            show_outbox: false,
            confirm_outbox_delete: None,
            text_sel: None,
            text_dragging: false,
            body_layouts: BodyLayouts::default(),
            line_window: Rc::default(),
            draw_all_lines: std::env::var_os("RUSTLE_DRAW_ALL_LINES").is_some(),
            reading_scroll: gpui::ScrollHandle::new(),
            reading_shown: None,
            pictures: HashMap::new(),
            pdfs: HashMap::new(),
            pdf_big: None,
            pdf_big_focus: cx.focus_handle(),
            search,
            _search_sub: search_sub,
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
            _folder_dialog_sub: None,
            security: None,
            password_dialog: None,
            _password_dialog_sub: None,
            noticed: HashMap::new(),
            title_unread: None,
            reminders: Self::stored_reminders(&store),
            reminder_checks: 0,
            fixed_now: None,
            invite_shown: RefCell::new(None),
            reader: only.is_some(),
            readers: Vec::new(),
            text_windows: Vec::new(),
            main: None,
            told_main: false,
            web_maker: None,
            web: web::Web::default(),
            held_delete: None,
            web_shows: None,
            look_choice: None,
        }
    }

    /// What only the main window does: listen to the engine, save the layout, watch the calendar's reminders.
    fn start_background_work(engine: &EngineLink, cx: &mut Context<Self>) {
        let events = engine.events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |view, cx| {
                    if matches!(event, rustle_engine::Event::RelocateFailed { .. }) {
                        // The mail is still on the server: show it again (not what still waits for an undo).
                        let waiting = view.held_delete.as_ref().map(|h| h.ids.clone()).unwrap_or_default();
                        view.state.stop_holding_except(&waiting);
                    }
                    view.state.apply_event(&event);
                    let cmds = view.state.take_pending();
                    view.send_all(cmds);
                    view.form_sees(&event, cx);
                    view.calendar_sees(&event, cx);
                    view.compose_sees(&event, cx);
                    view.outbox_sees(&event, cx);
                    view.notice_sees(&event, cx);
                    view.reminders_see(&event, cx);
                    view.invite_sees(&event);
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
                if this.update(cx, |view, cx| view.reminder_beat(cx)).is_err() {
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

    fn save_signature(&mut self, account: rustle_domain::AccountId, text: &str, cx: &mut Context<Self>) {
        match self.state.store().set_signature(account, text) {
            Ok(()) => {
                self.state.status = Status::Ok("Signature saved".into());
                if let Some(form) = &self.form {
                    form.update(cx, |f, cx| f.signature_was_saved(cx));
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not save the signature");
                self.state.status = Status::Error(format!("Could not save the signature: {e}"));
            }
        }
        cx.notify();
    }

    fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        self._form_sub = None;
        self.pending_focus = Some(self.focus.clone());
        cx.notify();
    }

    pub fn open_event_form(&mut self, target: crate::event_form::Target, cx: &mut Context<Self>) {
        let (calendars, zone, today) = {
            let c = self.calendar.read(cx);
            (c.state.calendars.clone(), c.state.zone(), c.state.today)
        };
        let form = cx.new(|cx| EventForm::new(target, calendars, zone, today, cx));
        self._event_form_sub = Some(cx.subscribe(&form, |this: &mut Self, _, ev: &EventFormEvent, cx| match ev {
            EventFormEvent::Send(cmd) => this.engine.send((**cmd).clone()),
            EventFormEvent::Close => this.close_event_form(cx),
        }));
        self.pending_focus = Some(form.read(cx).first_field(cx));
        self.event_form = Some(form);
        cx.notify();
    }

    fn close_event_form(&mut self, cx: &mut Context<Self>) {
        self.event_form = None;
        self._event_form_sub = None;
        self.pending_focus = Some(self.calendar.read(cx).focus_handle(cx));
        cx.notify();
    }

    /// Close the dialog when its job is done, or show why it failed.
    fn calendar_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        match event {
            Event::CalendarSynced { changed, .. } => self.calendar.update(cx, |c, cx| {
                c.problems.clear();
                if *changed || !c.state.has_calendars() {
                    c.reload(cx);
                }
            }),
            Event::AccountRemoved { .. } => self.calendar.update(cx, |c, cx| c.reload(cx)),
            Event::EventSaved { .. } => {
                self.calendar.update(cx, |c, cx| c.reload(cx));
                if self.event_form.is_some() {
                    self.close_event_form(cx);
                }
            }
            Event::EventFailed { error, needs_sign_in } => {
                let text = if *needs_sign_in {
                    "The calendar server refused the login. Sign in to this account again, then retry.".to_string()
                } else {
                    format!("Not saved: {error}")
                };
                if let Some(form) = &self.event_form {
                    form.update(cx, |f, cx| f.set_error(text, cx));
                }
            }
            Event::CalendarFailed { account, error, needs_sign_in } => {
                let email = self.state.account_email(*account);
                let text = if let Some(advice) = self.state.permission_advice(*account, error) {
                    format!("{email}: {advice}")
                } else if *needs_sign_in {
                    format!("{email}: sign in again to allow calendar access.")
                } else {
                    format!("{email}: {error}")
                };
                self.calendar.update(cx, |c, cx| {
                    c.problems.retain(|p| !p.starts_with(&format!("{email}:")));
                    c.problems.push(text);
                    cx.notify();
                });
            }
            _ => {}
        }
    }

    pub fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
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

    /// The accounts a message can be sent from.
    fn senders(&self) -> Vec<Sender> {
        self.state
            .accounts
            .iter()
            .map(|t| Sender {
                account: t.account.id,
                name: t.account.config.display_name.clone(),
                email: t.account.config.email.clone(),
                signature: self.state.store().signature(t.account.id).unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "could not read the signature");
                    String::new()
                }),
            })
            .collect()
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
        if let Err(e) = self.state.store().delete_draft(id) {
            tracing::error!(error = %e, "could not delete the draft");
            self.state.status = Status::Error(format!("Could not delete the draft: {e}"));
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
        if self.settings_view.is_some() || self.form.is_some() || self.event_form.is_some() {
            return;
        }
        self.move_menu = false;
        let (settings, fonts) = (self.settings.clone(), crate::settings_view::fonts_to_offer(cx));
        let trusted = self.state.store().picture_sender_count().unwrap_or(0);
        let lock = self.security.as_ref().map(Security::password_set);
        let own_folder_order = !self.state.order.folders.is_empty();
        let own_account_order = !self.state.order.accounts.is_empty();
        let view = cx.new(|cx| {
            let mut view = SettingsView::new(settings, fonts, trusted, cx).with_lock(lock);
            view.own_folder_order = own_folder_order;
            view.own_account_order = own_account_order;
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
        let owner = |folder| self.state.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder));
        let account = message
            .as_ref()
            .and_then(|m| owner(m.folder_id))
            .or_else(|| self.state.selected_folder.and_then(owner))
            .or(self.state.accounts.first())
            .map(|t| t.account.id);
        let Some(account) = account else {
            self.state.status = Status::Error("Add an account first.".into());
            cx.notify();
            return;
        };
        let me = senders.iter().find(|s| s.account == account).map(|s| s.email.clone()).unwrap_or_default();
        let raw = message.as_ref().and_then(|m| self.state.store().get_body(m.id).ok().flatten());
        let (text, names) = match &raw {
            Some(r) => {
                let b = rustle_protocol::mime::parse_body(r);
                (b.text, b.attachments.into_iter().map(|a| a.filename).collect())
            }
            None => (String::new(), Vec::new()),
        };
        let thread = raw.as_deref().map(rustle_protocol::mime::thread_info).unwrap_or_default();
        let mut seed = seed(kind, message.as_ref(), &text, &thread, names, &me);
        if let Some(to) = to {
            seed.to = to;
        }
        tracing::info!(?kind, %account, "compose opened");
        let store = self.state.store().clone();
        let view = cx.new(|cx| ComposeView::new(kind, seed, senders, account, cx).with_store(store));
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
        let password_set = self.security.as_ref().is_some_and(Security::password_set);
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
        self.state.reload();
        if self.state.show_message(mail.folder, mail.message) {
            let ix = self.state.selected_message;
            self.list_scroll.scroll_to_item(ix.unwrap_or(0), ScrollStrategy::Top);
            self.after_selection(ix, cx);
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
                view.update(cx, |v, _| v.drop_draft());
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
        self.open_form(mode, cx);
        let signature = self.state.store().signature(account).unwrap_or_default();
        let calendar = rustle_engine::calendar::calendar_address(self.state.store(), account);
        if let Err(e) = &calendar {
            tracing::warn!(error = %e, "could not read the calendar address");
        }
        if let Some(form) = &self.form {
            form.update(cx, |f, cx| {
                f.set_signature(signature, cx);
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

    fn delete_message(&mut self, _: &DeleteMessage, _: &mut Window, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.delete_selected();
        if self.state.single_id().is_some() || cmds.is_empty() {
            // A one-mail window closes with its mail: nothing to undo from. (Or nothing was deleted yet.)
            self.send_all(cmds);
        } else {
            self.hold_delete(cmds, cx);
        }
        self.after_selection(self.state.selected_message, cx);
    }

    /// Keep a delete back for [`UNDO_TIME`]. The mail is out of the list already; Undo brings it
    /// back without the mail server ever hearing of it. A delete that was still waiting goes out now.
    fn hold_delete(&mut self, cmds: Vec<Command>, cx: &mut Context<Self>) {
        self.send_held_delete();
        let ids: Vec<MessageId> =
            cmds.iter().flat_map(|c| if let Command::Delete(ids) = c { ids.clone() } else { Vec::new() }).collect();
        self.state.hold_back(&ids);
        let noun = if ids.len() == 1 { "message" } else { "messages" };
        self.state.status = Status::Ok(format!("Deleted {} {noun}", ids.len()));
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_TIME).await;
            let _ = this.update(cx, |view, cx| {
                view.send_held_delete();
                cx.notify();
            });
        });
        self.held_delete = Some(HeldDelete { cmds, ids, _timer: timer });
    }

    /// Send the delete that waits for a possible undo, if there is one. Also called when the window closes.
    pub fn send_held_delete(&mut self) {
        if let Some(held) = self.held_delete.take() {
            tracing::debug!(count = held.ids.len(), "held delete sent");
            self.send_all(held.cmds);
        }
    }

    fn undo_delete(&mut self, _: &UndoDelete, _: &mut Window, cx: &mut Context<Self>) {
        let Some(held) = self.held_delete.take() else { return };
        self.state.bring_back(&held.ids);
        self.after_selection(self.state.selected_message, cx);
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
                items.push((MenuItem::Move, "menu-move", "Move to…"));
                items.push((MenuItem::Delete, "menu-delete", "Delete"));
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
            }
            MenuAbout::Columns => {
                items.push((MenuItem::ToggleColumn(Column::From), "menu-column-from", "From"));
                items.push((MenuItem::ToggleColumn(Column::To), "menu-column-to", "To"));
                items.push((MenuItem::ToggleColumn(Column::Size), "menu-column-size", "Size"));
                items.push((MenuItem::ToggleColumn(Column::Date), "menu-column-date", "Date"));
            }
            MenuAbout::Account(id) => {
                items.push((MenuItem::NewFolder(id, None), "menu-new-folder", "New folder…"));
                items.push((MenuItem::SyncAccount(id), "menu-sync", "Sync now"));
                items.push((MenuItem::AccountSettings(id), "menu-account", "Account and signature…"));
                if self.state.can_step_account(id, -1) {
                    items.push((MenuItem::StepAccount(id, -1), "menu-account-up", "Move up"));
                }
                if self.state.can_step_account(id, 1) {
                    items.push((MenuItem::StepAccount(id, 1), "menu-account-down", "Move down"));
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
            MenuItem::MarkFolderRead(folder) => self.engine.send(Command::MarkFolderRead(folder)),
            MenuItem::StepFolder(folder, by) => self.step_folder(folder, by, cx),
            MenuItem::StepAccount(account, by) => self.step_account(account, by, cx),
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

    pub fn use_security(&mut self, security: Option<Security>) {
        self.security = security;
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
        } else if self.keys_open {
            self.keys_open = false;
            cx.notify();
        } else if self.menu.take().is_some() {
            cx.notify();
        } else if self.move_menu {
            self.move_menu = false;
            cx.notify();
        } else if self.text_sel.take().is_some() {
            cx.notify();
        } else if self.state.clear_marks() {
            self.after_selection(None, cx);
        }
    }

    /// The marked text of the open message, if any is marked.
    fn marked_text(&self) -> Option<String> {
        let BodyView::Ready(id, body) = &self.state.body else { return None };
        let (_, sel) = self.text_sel.filter(|(m, s)| m == id && !s.is_empty())?;
        Some(sel.text(&body.lines)).filter(|t| !t.is_empty())
    }

    /// Ctrl+C: the marked text goes to the clipboard, or the whole message if nothing is marked.
    fn copy_text(&mut self, _: &CopyText, _: &mut Window, cx: &mut Context<Self>) {
        let BodyView::Ready(_, body) = &self.state.body else { return };
        if self.state.selection_len() != 1 {
            return;
        }
        let (text, what) = match self.marked_text() {
            Some(text) => (text, "Copied the marked text"),
            None => (selection::whole_text(&body.lines), "Copied the text of this message"),
        };
        if text.is_empty() {
            return;
        }
        tracing::info!(chars = text.chars().count(), "message text copied");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.state.status = Status::Ok(what.into());
        cx.notify();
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
        let Some(dir) = crate::attachments::download_dir() else {
            self.state.status = Status::Error("no Downloads folder found".into());
            cx.notify();
            return;
        };
        let store = self.state.store().clone();
        let task = cx.background_spawn(async move {
            let path = crate::attachments::save(&store, message, att.index, &att.filename, &dir)?;
            let opened = crate::attachments::safe_to_open(&path);
            if opened {
                open::that_detached(&path)?;
            } else {
                tracing::warn!(index = att.index, "attachment can run code; saved but not opened");
            }
            anyhow::Ok((path, opened))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                view.state.status = match result {
                    Ok((path, true)) => Status::Ok(format!("Saved {}", path.display())),
                    Ok((path, false)) => Status::Ok(format!(
                        "Saved {} but did not open it: this kind of file can run programs",
                        path.display()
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

    /// Ask where to save an attachment, then write it there. The file is not opened.
    fn save_attachment_as(&mut self, message: MessageId, att: AttachmentInfo, cx: &mut Context<Self>) {
        let dir = crate::attachments::download_dir().unwrap_or_default();
        let name = crate::attachments::safe_file_name(&att.filename);
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        let store = self.state.store().clone();
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(path))) => {
                    cx.background_spawn(async move {
                        crate::attachments::save_to(&store, message, att.index, &path)?;
                        anyhow::Ok(path)
                    })
                    .await
                }
                // The save window was closed without picking a place.
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => Err(e),
            };
            let _ = this.update(cx, |view, cx| {
                view.state.status = match result {
                    Ok(path) => Status::Ok(format!("Saved {}", path.display())),
                    Err(e) => {
                        tracing::warn!(error = %e, "could not save attachment");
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
        self.state.move_folder(1);
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn prev_folder(&mut self, _: &PrevFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.state.move_folder(-1);
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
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
            })
            // On the mail screen the orange New mail button of the folder list does this.
            .when(self.screen != Screen::Mail, |d| {
                d.child(
                    hint_button("new-message", "New mail", "")
                        .debug_selector(|| "new-message".into())
                        .on_click(cx.listener(|this, _, _, cx| this.start_compose(ComposeKind::New, cx))),
                )
            })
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
            .child(self.render_columns_row(cx))
            .when(rows == 0, |d| {
                d.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(Theme::muted())
                        .child(if self.state.search.is_some() { "Nothing found" } else { "No messages" }),
                )
            })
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
                                    let selected = this.state.is_selected(ix);
                                    let m = &this.state.messages[ix];
                                    let ids = this.state.drag_ids(ix);
                                    let dragged = DraggedMessage {
                                        subject: if ids.len() > 1 {
                                            format!("{} messages", ids.len()).into()
                                        } else if m.subject.is_empty() {
                                            "(no subject)".into()
                                        } else {
                                            m.subject.clone().into()
                                        },
                                        ids,
                                    };
                                    // Search results and sent answers in a conversation say where they live.
                                    let folder = (this.state.search.is_some() || this.state.lives_elsewhere(m))
                                        .then(|| this.state.folder(m.folder_id))
                                        .flatten()
                                        .map(|f| f.display_name());
                                    let thread = this.state.thread_row(ix);
                                    let arrow = matches!(thread, ThreadRow::Lead { .. }).then(|| {
                                        let open = matches!(thread, ThreadRow::Lead { open: true, .. });
                                        div()
                                            .id(("thread-arrow", ix))
                                            .debug_selector(move || format!("thread-arrow-{ix}"))
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .size_full()
                                            .rounded(px(3.))
                                            .text_xs()
                                            .hover(|s| s.bg(Theme::hover()).text_color(Theme::bright()))
                                            .child(if open { "▾" } else { "▸" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.toggle_thread(ix, cx);
                                            }))
                                            .into_any_element()
                                    });
                                    let columns = if thread == ThreadRow::Member {
                                        this.list_fit.stepped(MEMBER_STEP * this.text_scale())
                                    } else {
                                        this.list_fit
                                    };
                                    message_row(m, ix, selected, folder, thread, arrow, columns)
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
        match &self.compose {
            Some(c) => div().flex().flex_col().flex_1().min_w_0().h_full().child(c.clone()).into_any_element(),
            None if self.show_drafts => self.render_drafts(cx).into_any_element(),
            None if self.show_outbox => self.render_outbox(cx).into_any_element(),
            None => self.render_message_pane(cx).into_any_element(),
        }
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

        let head = div()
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
                        .border_color(Theme::border())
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

    /// Turn stored picture bytes into drawable images, once per picture. The bytes
    /// decide the type; SVG and pictures too big to decode are never drawn.
    fn sync_pictures(&mut self) {
        self.pictures.retain(|src, _| self.state.pictures.contains_key(src));
        for (src, pic) in &self.state.pictures {
            if self.pictures.contains_key(src) {
                continue;
            }
            let Some(format) = rustle_engine::images::drawable(&pic.data).and_then(image_format) else { continue };
            let size = imagesize::blob_size(&pic.data).map(|s| (s.width as f32, s.height as f32)).unwrap_or((0., 0.));
            self.pictures.insert(src.clone(), (Arc::new(gpui::Image::from_bytes(format, pic.data.to_vec())), size));
        }
    }

    /// Start drawing previews for the PDFs of the open message; forget the others.
    fn sync_pdfs(&mut self, cx: &mut Context<Self>) {
        let BodyView::Ready(id, body) = &self.state.body else {
            self.pdfs.clear();
            return;
        };
        let id = *id;
        self.pdfs.retain(|(m, _), _| *m == id);
        let wanted: Vec<AttachmentInfo> = body
            .attachments
            .iter()
            .filter(|a| is_pdf(a) && a.size <= crate::pdf::MAX_BYTES && !self.pdfs.contains_key(&(id, a.index)))
            .cloned()
            .collect();
        for att in wanted {
            self.pdfs.insert((id, att.index), PdfView::Loading);
            let store = self.state.store().clone();
            let index = att.index;
            let task = cx.background_spawn(async move {
                let raw = store.get_body(id).map_err(|e| e.to_string())?.ok_or("message is not downloaded")?;
                let data = rustle_protocol::mime::attachment_bytes(&raw, index).ok_or("attachment not found")?;
                crate::pdf::render_preview(data, PDF_PAGE_W)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |view, cx| {
                    let Some(slot) = view.pdfs.get_mut(&(id, index)) else { return };
                    *slot = match result {
                        Ok(p) => PdfView::Ready {
                            pages: p
                                .pages
                                .into_iter()
                                .map(|pg| PdfShown {
                                    image: Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, pg.png)),
                                    width: pg.width,
                                    height: pg.height,
                                    number: pg.number,
                                })
                                .collect(),
                            total: p.total_pages,
                        },
                        Err(e) => {
                            tracing::warn!(message_id = id.0, error = %e, "PDF preview failed");
                            PdfView::Failed(e)
                        }
                    };
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// A PDF attachment: a bar with its name and an "Open in PDF app" button, then its first pages.
    fn render_pdf_preview(
        &self,
        id: MessageId,
        att: &AttachmentInfo,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self.pdfs.get(&(id, att.index))?;
        let ix = att.index;
        let a = att.clone();
        let note = match state {
            PdfView::Loading => "Drawing preview…".to_string(),
            PdfView::Failed(e) => format!("No preview: {e}"),
            PdfView::Ready { pages, total } if *total > pages.len() => {
                format!(
                    "Pages 1–{} of {total}. Click a page to see it bigger; open the file to see the rest.",
                    pages.len()
                )
            }
            PdfView::Ready { total, .. } => {
                if *total == 1 {
                    "1 page. Click it to see it bigger.".into()
                } else {
                    format!("{total} pages. Click a page to see it bigger.")
                }
            }
        };
        let bar = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .child(div().text_color(Theme::bright()).child(crate::attachments::display_name(&att.filename)))
            .child(div().flex_1().min_w_0().truncate().text_color(Theme::muted()).child(note))
            .child(
                hint_button(("open-pdf", ix), "Open in PDF app", "")
                    .debug_selector(move || format!("open-pdf-{ix}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(id, a.clone(), cx))),
            );
        let mut col = div()
            .id(("pdf-preview", ix))
            .debug_selector(move || format!("pdf-preview-{ix}"))
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .pb_3()
            .child(bar);
        if let PdfView::Ready { pages, .. } = state {
            let mut strip = div().flex().flex_wrap().gap_2();
            for (n, page) in pages.iter().enumerate() {
                let height = PDF_THUMB_W * page.height / page.width.max(1.);
                strip = strip.child(
                    div()
                        .id(("pdf-page", ix * 100 + n))
                        .debug_selector(move || format!("pdf-{ix}-page-{n}"))
                        .flex_none()
                        .border_1()
                        .border_color(Theme::border())
                        .cursor_pointer()
                        .hover(|s| s.border_color(Theme::accent()))
                        .child(
                            gpui::img(page.image.clone())
                                .w(px(PDF_THUMB_W))
                                .h(px(height))
                                .object_fit(gpui::ObjectFit::Contain),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.show_pdf_big(id, ix, n, cx))),
                );
            }
            col = col.child(strip);
        }
        Some(col.into_any_element())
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

    fn open_web_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some(url) = rustle_protocol::safelink::clean_web_address(url) else {
            tracing::info!("a web link that is no clean address was not opened");
            return;
        };
        let url = url.as_str();
        tracing::info!("web link opened in browser");
        #[cfg(test)]
        if let Some(opened) = &mut self.opened_links {
            opened.push(url.to_string());
            return;
        }
        if let Err(e) = open::that_detached(url) {
            self.state.status = Status::Error(format!("Could not open the link: {e}"));
            cx.notify();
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
            .when(self.held_delete.is_some(), |d| {
                d.child(
                    div()
                        .id("undo-delete")
                        .debug_selector(|| "undo-delete".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(Theme::accent())
                        .text_color(Theme::bright())
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .child("Undo")
                        .child(div().text_color(Theme::muted()).child("Ctrl+Z"))
                        .on_click(cx.listener(|this, _, w, cx| this.undo_delete(&UndoDelete, w, cx))),
                )
            })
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

/// Width a PDF page is drawn at: its size when it is shown big.
const PDF_PAGE_W: f32 = 640.;
/// Width of a PDF page in the reading pane: a small picture to click.
const PDF_THUMB_W: f32 = 120.;

enum PdfView {
    Loading,
    Ready { pages: Vec<PdfShown>, total: usize },
    Failed(String),
}

/// One drawn page of a PDF.
struct PdfShown {
    image: Arc<gpui::Image>,
    /// The size it has when it is shown big.
    width: f32,
    height: f32,
    /// Its page number in the file, counted from 1.
    number: usize,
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
        self.sync_web(window, cx);
        self.sync_pictures();
        self.sync_pdfs(cx);
        self.fitted = self.layout.fit(f32::from(window.viewport_size().width));
        let base = px(self.settings.text_size.base_px());
        if window.rem_size() != base {
            window.set_rem_size(base);
        }
        self.list_fit = self.layout.columns.fit(self.fitted.1, self.text_scale());
        self.fit_actions(window);
        if self.reader {
            return self.render_reader(window, cx);
        }
        let unread = self.state.total_unread();
        if self.title_unread != Some(unread) {
            self.title_unread = Some(unread);
            window.set_window_title(&window_title(unread));
        }
        let main = div()
            .key_context("MailView")
            .track_focus(&self.focus)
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
            .on_action(cx.listener(Self::close_menu))
            .on_action(cx.listener(Self::copy_text))
            .on_action(cx.listener(Self::focus_search))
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
                        .child(self.render_sidebar(cx))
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
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use rustle_accounts::{MemorySecrets, OAuthClients, StoredCredentials, preset};
    use rustle_domain::{Address, Flags, FolderRole, MessageHeaders, Provider};
    use rustle_engine::fake::FakeBackend;
    use rustle_engine::{Event, SyncOptions};

    use super::*;

    /// The usual test mail, in an account that has a Trash, so Delete doesn't ask first.
    fn store_with_mail_and_trash() -> Store {
        let store = store_with_mail();
        let acc = store.list_accounts().unwrap()[0].id;
        store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        store
    }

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
                has_attachments: false,
                references: Vec::new(),
            })
            .collect();
        store.upsert_messages(inbox, &msgs).unwrap();
        store
    }

    fn store_headers(count: u32) -> Vec<MessageHeaders> {
        (1..=count)
            .map(|uid| MessageHeaders {
                uid,
                subject: format!("Deleted {uid}"),
                from: None,
                to: vec![],
                date: uid as i64,
                flags: Flags { seen: true, ..Default::default() },
                size: 1,
                message_id_header: None,
                has_attachments: false,
                references: Vec::new(),
            })
            .collect()
    }

    fn open(cx: &mut TestAppContext) -> (gpui::Entity<MailView>, &mut VisualTestContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        (view, cx)
    }

    fn open_with(
        cx: &mut TestAppContext,
        store: Store,
    ) -> (gpui::Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
        open_with_layout(cx, store, LayoutFile::default())
    }

    fn open_with_layout(
        cx: &mut TestAppContext,
        store: Store,
        layout: LayoutFile,
    ) -> (gpui::Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
        let (link, rec) = EngineLink::recording();
        cx.update(|cx| {
            cx.bind_keys(key_bindings());
            cx.bind_keys(crate::input::key_bindings());
            cx.bind_keys(crate::account_form::key_bindings());
            cx.bind_keys(crate::event_form::key_bindings());
            cx.bind_keys(crate::compose::key_bindings());
            cx.bind_keys(crate::textarea::key_bindings());
            cx.bind_keys(crate::settings_view::key_bindings());
            cx.bind_keys(crate::folder_dialog::key_bindings());
            cx.bind_keys(crate::lock::key_bindings());
            cx.bind_keys(crate::contacts_view::key_bindings());
        });
        let (view, cx) = cx.add_window_view(move |_, cx| MailView::new(store, link, LogBuffer::new(50), layout, cx));
        cx.update(|window, cx| {
            let handle = view.read(cx).focus_handle_clone();
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        (view, rec, cx)
    }

    fn center(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Point<gpui::Pixels> {
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).center()
    }

    fn open_calendar(
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        let (view, rec, cx) = open_with(cx, store);
        cx.update(|_, cx| cx.bind_keys(crate::calendar_view::key_bindings()));
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        calendar.update(cx, |c, cx| {
            c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
            c.state.go_today();
            cx.notify();
        });
        let tab = center(cx, "screen-calendar");
        cx.simulate_click(tab, Modifiers::none());
        cx.run_until_parked();
        (view, rec, cx)
    }

    fn day_titles(view: &Entity<MailView>, cx: &mut VisualTestContext, y: i32, m: u32, d: u32) -> Vec<String> {
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        calendar.read_with(cx, |c, _| {
            c.state
                .day(chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap())
                .iter()
                .map(|e| e.occurrence.summary.clone())
                .collect()
        })
    }

    #[gpui::test]
    fn calendar_tab_shows_the_month_and_the_chosen_day(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_calendar(cx);
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Calendar);
        assert!(cx.debug_bounds("month-title").is_some());
        assert!(cx.debug_bounds("message-0").is_none(), "mail list is hidden");
        assert!(cx.debug_bounds("calendar-0").is_some() && cx.debug_bounds("calendar-1").is_some());
        // Nothing on the 12th; click the 14th, which has the standup.
        assert!(cx.debug_bounds("day-event-0").is_none());
        let day = center(cx, "day-2026-12-14");
        cx.simulate_click(day, Modifiers::none());
        assert!(cx.debug_bounds("day-event-0").is_some(), "the 14th's event is listed");
        assert!(cx.debug_bounds("day-event-1").is_none());
        // Keyboard: ten days on lands on the 24th (holiday).
        cx.simulate_keystrokes("right right right down");
        let selected = view.read_with(cx, |v, cx| v.calendar.read(cx).state.selected);
        assert_eq!(selected, chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap());
        assert_eq!(day_titles(&view, cx, 2026, 12, 24), vec!["Holiday"]);
        // ctrl-2 / ctrl-1 switch screens.
        cx.simulate_keystrokes("ctrl-1");
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Mail);
        cx.simulate_keystrokes("ctrl-2");
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Calendar);
    }

    #[gpui::test]
    fn month_buttons_and_hiding_a_calendar(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_calendar(cx);
        let next = center(cx, "next-month");
        cx.simulate_click(next, Modifiers::none());
        let month = view.read_with(cx, |v, cx| v.calendar.read(cx).state.month);
        assert_eq!(month, chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        let today = center(cx, "today");
        cx.simulate_click(today, Modifiers::none());
        let month = view.read_with(cx, |v, cx| v.calendar.read(cx).state.month);
        assert_eq!(month, chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());

        assert_eq!(day_titles(&view, cx, 2026, 12, 7), vec!["Standup"]);
        // Calendars are listed by account then name: Home (0), Work (1).
        let work = center(cx, "calendar-1");
        cx.simulate_click(work, Modifiers::none());
        assert!(day_titles(&view, cx, 2026, 12, 7).is_empty(), "Work is hidden");
        cx.simulate_click(work, Modifiers::none());
        assert_eq!(day_titles(&view, cx, 2026, 12, 7), vec!["Standup"]);
    }

    /// Review: "Calendar week view. Today: month view only."
    /// Jeroen: a click on 1 January, shown grey in December, jumped to January.
    #[gpui::test]
    fn a_click_on_a_day_of_the_next_month_shows_that_day_and_keeps_the_month(cx: &mut TestAppContext) {
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        crate::reminders::tests::add_event(&store, "ny", "New Year lunch", "20270101T120000", "20270101T140000", "");
        let (view, _rec, cx) = open_with(cx, store);
        cx.update(|_, cx| cx.bind_keys(crate::calendar_view::key_bindings()));
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        calendar.update(cx, |c, cx| {
            c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
            c.state.go_today();
            cx.notify();
        });
        let tab = center(cx, "screen-calendar");
        cx.simulate_click(tab, Modifiers::none());
        let shown = |cx: &mut VisualTestContext| calendar.read_with(cx, |c, _| (c.title(), c.state.selected));
        let day = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();

        let new_year = center(cx, "day-2027-01-01");
        cx.simulate_click(new_year, Modifiers::none());
        assert_eq!(shown(cx), ("December 2026".to_string(), day(2027, 1, 1)), "the day is chosen, December stays");
        assert!(cx.debug_bounds("day-2026-12-07").is_some(), "the same six weeks are on screen");
        assert!(cx.debug_bounds("day-event-0").is_some(), "the day's events are listed");
        assert!(day_titles(&view, cx, 2027, 1, 1).contains(&"New Year lunch".to_string()));

        let november = center(cx, "day-2026-11-30");
        cx.simulate_click(november, Modifiers::none());
        assert_eq!(shown(cx), ("December 2026".to_string(), day(2026, 11, 30)));

        // The arrows at the top and the arrow keys still change the month.
        let new_year = center(cx, "day-2027-01-01");
        cx.simulate_click(new_year, Modifiers::none());
        cx.simulate_keystrokes("right");
        assert_eq!(shown(cx), ("January 2027".to_string(), day(2027, 1, 2)));
    }

    #[gpui::test]
    fn week_numbers_show_in_the_month_and_the_week_view_and_can_be_switched_off(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile(Some(dir.path().join("settings.json")));
        let (view, _rec, cx) = open_calendar(cx);
        view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
        cx.run_until_parked();
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        // December 2026 on screen: six weeks, from Monday 30 November (week 49).
        for monday in ["week-number-2026-11-30", "week-number-2026-12-07", "week-number-2027-01-04"] {
            assert!(cx.debug_bounds(monday).is_some(), "{monday}");
        }
        let number = cx.debug_bounds("week-number-2026-12-07").unwrap();
        let monday = cx.debug_bounds("day-2026-12-07").unwrap();
        assert!(number.right() <= monday.left() && number.top() == monday.top(), "in front of its week");
        let week = center(cx, "mode-week");
        cx.simulate_click(week, Modifiers::none());
        assert_eq!(calendar.read_with(cx, |c, _| c.title()), "7 – 13 December 2026 · week 50");

        open_settings_dialog(&view, cx);
        pick(cx, "week-numbers-off");
        assert!(!file.load().calendar_week_numbers, "saved");
        cx.simulate_keystrokes("escape");
        assert_eq!(calendar.read_with(cx, |c, _| c.title()), "7 – 13 December 2026");
        let month = center(cx, "mode-month");
        cx.simulate_click(month, Modifiers::none());
        assert!(cx.debug_bounds("week-number-2026-12-07").is_none());
        assert!(cx.debug_bounds("day-2026-12-07").is_some());

        // It is on again after a restart only if the setting says so.
        view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("week-number-2026-12-07").is_none());
    }

    #[gpui::test]
    fn the_week_view_shows_seven_days_with_events_at_their_hours(cx: &mut TestAppContext) {
        use crate::calendar_state::CalendarMode;
        let (view, _rec, cx) = open_calendar(cx);
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        let title = |cx: &mut VisualTestContext| calendar.read_with(cx, |c, _| c.state.title());
        assert!(cx.debug_bounds("day-2026-12-07").is_some(), "the month to begin with");
        // A window too low for all 24 hours, as on a laptop.
        cx.simulate_resize(gpui::size(px(1300.), px(700.)));
        let week = center(cx, "mode-week");
        cx.simulate_click(week, Modifiers::none());
        assert!(cx.debug_bounds("week-hours").is_some());
        assert!(cx.debug_bounds("day-2026-12-07").is_none(), "the month grid is gone");
        assert_eq!(title(cx), "7 – 13 December 2026", "the week of Saturday the 12th");
        for day in 7..=13 {
            assert!(cx.debug_bounds(Box::leak(format!("week-day-2026-12-{day:02}").into_boxed_str())).is_some());
        }

        // The standup sits in Monday's column, at the height of its own hour
        // (09:30 in Brussels; the hour here follows the clock of this computer).
        let monday = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let block = calendar.read_with(cx, |c, _| c.state.blocks(monday)[0]);
        let col = cx.debug_bounds("week-col-2026-12-07").unwrap();
        let ev = cx.debug_bounds("week-event-2026-12-07-0").unwrap();
        assert!(ev.left() >= col.left() && ev.right() <= col.right(), "{ev:?} in {col:?}");
        let hour = Box::leak(format!("week-slot-2026-12-07-{:02}", block.start_min / 60).into_boxed_str());
        let slot = cx.debug_bounds(hour).unwrap();
        let into_hour = px((block.start_min % 60) as f32 / 60. * slot.size.height.as_f32());
        assert!((ev.top() - slot.top() - into_hour).abs() < px(3.), "{ev:?} starts {into_hour:?} into {slot:?}");
        assert!(ev.size.height < slot.size.height, "a quarter of an hour is shorter than an hour");
        // It opens on the morning, not on midnight.
        let hours = cx.debug_bounds("week-hours").unwrap();
        let seven = cx.debug_bounds("week-slot-2026-12-07-07").unwrap();
        assert!((seven.top() - hours.top()).abs() < px(2.), "07:00 is at the top: {seven:?} in {hours:?}");

        // The line for "now" is in today's column, and only in the week that has today.
        let now = cx.debug_bounds("week-now").expect("today is in this week");
        let saturday = cx.debug_bounds("week-col-2026-12-12").unwrap();
        assert!(now.left() >= saturday.left() && now.right() <= saturday.right(), "{now:?} in {saturday:?}");

        // Back and on go by week here; a click on a day picks it for the pane on the right.
        let next = center(cx, "next-month");
        cx.simulate_click(next, Modifiers::none());
        assert_eq!(title(cx), "14 – 20 December 2026");
        assert!(cx.debug_bounds("week-now").is_none());
        let monday = center(cx, "week-day-2026-12-14");
        cx.simulate_click(monday, Modifiers::none());
        assert!(cx.debug_bounds("day-event-0").is_some(), "the standup of the 14th is listed on the right");
        cx.simulate_keystrokes("pageup pageup");
        assert_eq!(title(cx), "30 November – 6 December 2026");

        // The choice is remembered; M and W switch too.
        view.read_with(cx, |v, _| assert_eq!(v.settings.calendar_mode, CalendarMode::Week));
        cx.simulate_keystrokes("m");
        assert!(cx.debug_bounds("week-hours").is_none());
        view.read_with(cx, |v, _| assert_eq!(v.settings.calendar_mode, CalendarMode::Month));
        cx.simulate_keystrokes("w");
        assert!(cx.debug_bounds("week-hours").is_some());
    }

    #[gpui::test]
    fn week_view_events_at_the_same_time_share_the_width_and_all_day_events_sit_on_top(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_calendar(cx);
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        let store = view.read_with(cx, |v, _| v.state.store().clone());
        let work = store.all_calendars().unwrap().into_iter().find(|c| c.name == "Work").unwrap().id;
        for (uid, start, end) in [("a", "100000", "120000"), ("b", "110000", "113000")] {
            let ics = format!(
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{uid}\r\nDTSTART;TZID=Europe/Brussels:20261223T{start}\r\n\
                 DTEND;TZID=Europe/Brussels:20261223T{end}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            );
            store.upsert_calendar_object(work, &format!("https://x/work/{uid}.ics"), "e", &ics).unwrap();
        }
        calendar.update(cx, |c, cx| {
            c.state.reload();
            c.state.select(chrono::NaiveDate::from_ymd_opt(2026, 12, 23).unwrap());
            c.set_mode(crate::calendar_state::CalendarMode::Week, cx);
        });
        cx.run_until_parked();
        let a = cx.debug_bounds("week-event-2026-12-23-0").unwrap();
        let b = cx.debug_bounds("week-event-2026-12-23-1").unwrap();
        assert!(a.right() <= b.left() + px(1.), "side by side: {a:?} {b:?}");
        assert!(b.top() > a.top() && b.bottom() < a.bottom(), "the short one starts later and ends sooner");
        assert!((a.size.width - b.size.width).abs() < px(2.), "each gets half the day's width");

        // The holiday (24 to 26 December, all day) is above the hours, on each of its days.
        let hours = cx.debug_bounds("week-hours").unwrap();
        for day in ["week-all-day-2026-12-24-0", "week-all-day-2026-12-25-0", "week-all-day-2026-12-26-0"] {
            let chip = cx.debug_bounds(day).unwrap_or_else(|| panic!("{day} not drawn"));
            assert!(chip.bottom() <= hours.top() + px(1.), "{chip:?} above {hours:?}");
        }
        assert!(cx.debug_bounds("week-event-2026-12-24-0").is_none(), "an all-day event has no block in the hours");
    }

    #[gpui::test]
    fn a_double_click_in_the_week_makes_an_event_at_that_hour_and_a_click_opens_one(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_calendar(cx);
        cx.simulate_keystrokes("w");
        let slot = center(cx, "week-slot-2026-12-09-08");
        for count in [1, 2] {
            cx.simulate_event(gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: slot,
                modifiers: Modifiers::none(),
                click_count: count,
                first_mouse: false,
            });
            cx.simulate_event(gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position: slot,
                modifiers: Modifiers::none(),
                click_count: count,
            });
            cx.run_until_parked();
            if count == 1 {
                assert!(event_form_of(&view, cx).is_none(), "one click only picks the day");
                let picked = view.read_with(cx, |v, cx| v.calendar.read(cx).state.selected);
                assert_eq!(picked, chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap());
            }
        }
        let form = event_form_of(&view, cx).expect("a new event opens");
        let values = form.read_with(cx, |f, cx| f.values(cx));
        assert_eq!((values.start_date.as_str(), values.start_time.as_str()), ("09/12/2026", "08:00"));
        assert_eq!(values.end_time, "09:00");
        assert!(form.read_with(cx, |f, _| f.is_new()));
        cx.simulate_keystrokes("escape");
        assert!(event_form_of(&view, cx).is_none());

        // A single click on an event opens that event, and does not start a new one.
        let standup = center(cx, "week-event-2026-12-07-0");
        cx.simulate_click(standup, Modifiers::none());
        let form = event_form_of(&view, cx).expect("the standup opens");
        assert!(!form.read_with(cx, |f, _| f.is_new()));
        assert_eq!(form.read_with(cx, |f, cx| f.values(cx).title), "Standup");
    }

    /// A window on the fixture calendar plus a dentist visit (14 December, 10:00,
    /// reminder a quarter before), with the clock set by the test.
    fn open_with_dentist(cx: &mut TestAppContext) -> (Entity<MailView>, Store, &mut VisualTestContext) {
        let store = crate::reminders::tests::store_with_dentist();
        cx.update(crate::notify::identify);
        let (view, _rec, cx) = open_with(cx, store.clone());
        cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
        (view, store, cx)
    }

    /// Set the clock and let the reminders look at it, as the timer does every 20 seconds.
    fn at_time(view: &Entity<MailView>, cx: &mut VisualTestContext, day: u32, h: u32, m: u32) {
        view.update(cx, |v, cx| {
            v.fixed_now = Some(crate::reminders::tests::at(day, h, m));
            v.plan_reminders(cx);
            v.check_reminders(cx);
        });
        cx.run_until_parked();
    }

    /// Review: "Reminders: VALARM is ignored today."
    #[gpui::test]
    fn a_calendar_reminder_shows_a_notice_and_a_line_and_dismiss_is_remembered(cx: &mut TestAppContext) {
        let (view, store, cx) = open_with_dentist(cx);
        at_time(&view, cx, 14, 9, 44);
        assert!(cx.shown_system_notifications().is_empty(), "a minute too early");
        assert!(cx.debug_bounds("reminder-bar").is_none());

        at_time(&view, cx, 14, 9, 45);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0].title.as_ref(), "Dentist");
        assert_eq!(shown[0].body.as_ref(), "10:00 – 10:30 · in 15 minutes\nMain street 5");
        assert_eq!(shown[0].actions.len(), 2, "snooze and dismiss");
        assert!(cx.debug_bounds("reminder-0").is_some(), "and a line in the window, also on the mail screen");
        assert!(cx.debug_bounds("reminder-dismiss-all").is_none(), "one line needs no dismiss-all");

        // Time goes on: the line stays, no second notice.
        at_time(&view, cx, 14, 9, 50);
        assert_eq!(cx.shown_system_notifications().len(), 1);
        assert!(cx.debug_bounds("reminder-0").is_some());

        let dismiss = center(cx, "reminder-dismiss-0");
        cx.simulate_click(dismiss, Modifiers::none());
        assert!(cx.debug_bounds("reminder-bar").is_none());
        assert!(cx.delivered_system_notifications().is_empty(), "the system's notice goes away with it");
        at_time(&view, cx, 14, 9, 51);
        assert_eq!(cx.shown_system_notifications().len(), 1, "it does not come back");
        // Saved, so it also stays away after closing and opening Rustle.
        assert_eq!(store.reminders_done().unwrap().len(), 1);
        let (again, _rec, cx) = open_with(cx, store);
        at_time(&again, cx, 14, 9, 52);
        assert!(cx.debug_bounds("reminder-bar").is_none());
    }

    #[gpui::test]
    fn snooze_hides_a_reminder_for_ten_minutes(cx: &mut TestAppContext) {
        let (view, store, cx) = open_with_dentist(cx);
        at_time(&view, cx, 14, 9, 45);
        let snooze = center(cx, "reminder-snooze-0");
        cx.simulate_click(snooze, Modifiers::none());
        assert!(cx.debug_bounds("reminder-bar").is_none());
        assert!(store.reminders_done().unwrap().is_empty(), "snoozed is not dismissed");
        at_time(&view, cx, 14, 9, 54);
        assert!(cx.debug_bounds("reminder-bar").is_none(), "nine minutes later");
        assert_eq!(cx.shown_system_notifications().len(), 1);
        at_time(&view, cx, 14, 9, 55);
        assert!(cx.debug_bounds("reminder-0").is_some(), "back after ten minutes");
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 2, "with a new notice");
        assert_eq!(shown[1].body.as_ref(), "10:00 – 10:30 · in 5 minutes\nMain street 5");
    }

    #[gpui::test]
    fn the_buttons_on_a_reminder_notice_work_and_a_click_on_it_shows_the_day(cx: &mut TestAppContext) {
        let (view, store, cx) = open_with_dentist(cx);
        at_time(&view, cx, 14, 9, 45);
        let tag = cx.shown_system_notifications()[0].tag.clone();
        let press = |cx: &mut VisualTestContext, action: Option<&'static str>| {
            cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
                tag: tag.clone(),
                action_id: action.map(Into::into),
            });
            cx.run_until_parked();
        };

        // A click on the notice itself: the calendar, on that day. The line stays.
        press(cx, None);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.screen, Screen::Calendar);
            assert_eq!(v.calendar.read(cx).state.selected, chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap());
        });
        assert!(cx.debug_bounds("reminder-0").is_some(), "the line is there on the calendar screen too");
        assert!(cx.debug_bounds("day-event-0").is_some(), "the dentist is listed for the day");

        press(cx, Some(crate::reminders::ACTION_SNOOZE));
        assert!(cx.debug_bounds("reminder-bar").is_none());
        at_time(&view, cx, 14, 9, 56);
        assert!(cx.debug_bounds("reminder-0").is_some(), "snoozed from the notice: back after ten minutes");

        press(cx, Some(crate::reminders::ACTION_DISMISS));
        assert!(cx.debug_bounds("reminder-bar").is_none());
        assert_eq!(store.reminders_done().unwrap().len(), 1);

        // "Show in calendar" on the line does the same as a click on the notice.
        let alarm = crate::reminders::tests::ALARM_15;
        crate::reminders::tests::add_event(&store, "lunch", "Lunch", "20261215T120000", "20261215T130000", alarm);
        view.update(cx, |v, cx| v.show_screen(Screen::Mail, cx));
        at_time(&view, cx, 15, 11, 45);
        let open = center(cx, "reminder-open-0");
        cx.simulate_click(open, Modifiers::none());
        view.read_with(cx, |v, cx| {
            assert_eq!(v.screen, Screen::Calendar);
            assert_eq!(v.calendar.read(cx).state.selected, chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap());
        });
    }

    #[gpui::test]
    fn several_reminders_can_be_dismissed_at_once_and_a_sync_brings_new_ones(cx: &mut TestAppContext) {
        use crate::reminders::tests::add_event;
        let (store, ..) = crate::calendar_state::tests::store_with_events();
        let account = store.list_accounts().unwrap()[0].id;
        cx.update(crate::notify::identify);
        let (view, rec, cx) = open_with(cx, store.clone());
        view.update(cx, |v, _| v.fixed_now = Some(crate::reminders::tests::at(14, 9, 50)));
        // The phone added events; the sync brought them in. No waiting for the next look at the clock.
        for id in ["a", "b", "c", "d"] {
            add_event(&store, id, id, "20261214T100000", "20261214T110000", crate::reminders::tests::ALARM_15);
        }
        rec.events.try_send(Event::CalendarSynced { account, changed: true }).unwrap();
        cx.run_until_parked();
        assert_eq!(cx.shown_system_notifications().len(), 4);
        for line in ["reminder-0", "reminder-1", "reminder-2", "reminder-more", "reminder-dismiss-all"] {
            assert!(cx.debug_bounds(line).is_some(), "{line} not drawn");
        }
        assert!(cx.debug_bounds("reminder-3").is_none(), "three lines at most, then 'and 1 more'");

        let all = center(cx, "reminder-dismiss-all");
        cx.simulate_click(all, Modifiers::none());
        assert!(cx.debug_bounds("reminder-bar").is_none());
        assert_eq!(store.reminders_done().unwrap().len(), 4);
        assert!(cx.delivered_system_notifications().is_empty());
    }

    #[gpui::test]
    fn with_reminders_off_nothing_is_shown_until_they_are_turned_on(cx: &mut TestAppContext) {
        let (view, _store, cx) = open_with_dentist(cx);
        open_settings_dialog(&view, cx);
        pick(cx, "reminders-off");
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |v, _| v.settings.calendar_reminders));
        at_time(&view, cx, 14, 9, 45);
        assert!(cx.shown_system_notifications().is_empty());
        assert!(cx.debug_bounds("reminder-bar").is_none());

        // Turned on again: what is due shows at once.
        open_settings_dialog(&view, cx);
        pick(cx, "reminders-on");
        assert_eq!(cx.shown_system_notifications().len(), 1);
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("reminder-0").is_some());
    }

    /// The real timer: a first look two seconds after start, then every 20 seconds.
    #[gpui::test]
    fn reminders_are_checked_by_the_clock_itself(cx: &mut TestAppContext) {
        let (view, _store, cx) = open_with_dentist(cx);
        view.update(cx, |v, _| v.fixed_now = Some(crate::reminders::tests::at(14, 9, 40)));
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        assert!(cx.shown_system_notifications().is_empty(), "looked, nothing due yet");
        view.update(cx, |v, _| v.fixed_now = Some(crate::reminders::tests::at(14, 9, 45)));
        cx.executor().advance_clock(Duration::from_secs(21));
        cx.run_until_parked();
        assert_eq!(cx.shown_system_notifications().len(), 1);
        assert!(cx.debug_bounds("reminder-0").is_some());
    }

    /// A mail from Ann with a meeting invitation (or its cancellation, or an answer) inside.
    fn invite_mail(method: &str, extra: &str) -> Vec<u8> {
        let ics = crate::invite::tests::invite_ics(method, extra);
        format!(
            "From: Ann Peeters <ann@example.org>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
             You are invited to Budget.\r\n--b\r\nContent-Type: text/calendar; method={method}; charset=utf-8\r\n\r\n{ics}--b--\r\n"
        )
        .into_bytes()
    }

    const MEETING: &str = "meet-1@example.org";

    /// Review: "Meeting invites: the .ics in a mail is only an attachment."
    #[gpui::test]
    fn an_invitation_in_a_mail_shows_a_card_and_accept_sends_the_answer(cx: &mut TestAppContext) {
        use rustle_calendar::Answer;
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        let (view, rec, cx) = open_with(cx, store.clone());
        let id = open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
        for part in ["invite-card", "invite-accept", "invite-maybe", "invite-decline", "invite-answer"] {
            assert!(cx.debug_bounds(part).is_some(), "{part} not drawn");
        }
        assert!(cx.debug_bounds("invite-accept-chosen").is_none(), "nothing answered yet");
        assert!(cx.debug_bounds("invite-show").is_none(), "it is not in a calendar of this account");
        rec.take();

        let accept = center(cx, "invite-accept");
        cx.simulate_click(accept, Modifiers::none());
        match &rec.take()[..] {
            [Command::Send { account: from, draft, source: None }] => {
                assert_eq!(*from, account);
                assert_eq!(draft.to, vec!["ann@example.org".to_string()]);
                assert_eq!(draft.subject, "Accepted: Budget, round 2");
                assert_eq!(draft.replying_to, Some(id));
                let part = draft.calendar.as_ref().expect("the calendar answer rides along");
                assert_eq!(part.method, "REPLY");
                assert!(part.ics.contains("ATTENDEE;PARTSTAT=ACCEPTED;CN=\"Me\":mailto:me@telenet.be"), "{}", part.ics);
            }
            other => panic!("expected one Send, got {other:?}"),
        }
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.status, Status::Ok("You accepted. Your answer goes to ann@example.org.".into()))
        });
        assert!(cx.debug_bounds("invite-accept-chosen").is_some(), "the card shows what was answered");
        assert_eq!(store.invite_answer(account, MEETING).unwrap().unwrap().answer, "accepted");

        // Changed your mind: the new answer is sent and replaces the old one.
        let decline = center(cx, "invite-decline");
        cx.simulate_click(decline, Modifiers::none());
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.subject, "Declined: Budget, round 2");
                assert!(draft.calendar.as_ref().unwrap().ics.contains("PARTSTAT=DECLINED"));
            }
            other => panic!("expected one Send, got {other:?}"),
        }
        assert!(cx.debug_bounds("invite-accept-chosen").is_none());
        assert!(cx.debug_bounds("invite-decline-chosen").is_some());

        // In the outbox an answer can be sent now or deleted, but not opened in the writing
        // window: that would lose the calendar part. It is changed with the buttons on the card.
        let waiting = view.read_with(cx, |v, _| {
            let draft = rustle_domain::OutgoingDraft {
                to: vec!["ann@example.org".into()],
                subject: "Accepted: Budget, round 2".into(),
                calendar: Some(rustle_domain::CalendarPart { method: "REPLY".into(), ics: "BEGIN:VCALENDAR".into() }),
                ..Default::default()
            };
            v.state.store().outbox_add(account, &draft, None).unwrap()
        });
        rec.events.try_send(Event::SendQueued { account, id: waiting }).unwrap();
        cx.run_until_parked();
        let outbox = center(cx, "outbox-button");
        cx.simulate_click(outbox, Modifiers::none());
        assert!(cx.debug_bounds("outbox-send-0").is_some() && cx.debug_bounds("outbox-delete-0").is_some());
        assert!(cx.debug_bounds("outbox-edit-0").is_none());
        cx.simulate_click(outbox, Modifiers::none());

        // Another mail has no card; coming back, the answer is still shown.
        let other = center(cx, "message-1");
        cx.simulate_click(other, Modifiers::none());
        assert!(cx.debug_bounds("invite-card").is_none());
        let first = center(cx, "message-0");
        cx.simulate_click(first, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("invite-decline-chosen").is_some());
        let shown = view.read_with(cx, |v, _| v.invite_shown.borrow().clone().unwrap().1.unwrap());
        assert_eq!(shown.answered, Some((Answer::Decline, 1)));
        assert_eq!(shown.card.headline, "Invitation from Ann Peeters");
    }

    #[gpui::test]
    fn a_changed_meeting_asks_again_and_cancelled_or_answer_mails_have_no_buttons(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        store.set_invite_answer(account, MEETING, 1, "accepted", 100).unwrap();
        let (view, _rec, cx) = open_with(cx, store.clone());

        // The organizer moved the meeting (a higher SEQUENCE): the old yes no longer counts.
        open_first_with_body(&view, cx, &invite_mail("REQUEST", "SEQUENCE:2\r\n"));
        assert!(cx.debug_bounds("invite-accept").is_some());
        assert!(cx.debug_bounds("invite-accept-chosen").is_none());

        let open_other = |view: &Entity<MailView>, cx: &mut VisualTestContext, row: &'static str, raw: &[u8]| {
            let ix: usize = row.trim_start_matches("message-").parse().unwrap();
            let id = view.read_with(cx, |v, _| v.state.messages[ix].id);
            view.read_with(cx, |v, _| v.state.store().save_body(id, raw).unwrap());
            let at = center(cx, row);
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        };
        // The same version as answered: the yes is shown.
        open_other(&view, cx, "message-1", &invite_mail("REQUEST", ""));
        assert!(cx.debug_bounds("invite-accept-chosen").is_some());

        open_other(&view, cx, "message-2", &invite_mail("CANCEL", "STATUS:CANCELLED\r\n"));
        assert!(cx.debug_bounds("invite-card").is_some(), "the card says it was cancelled");
        assert!(cx.debug_bounds("invite-accept").is_none(), "nothing to answer");

        // Somebody's answer to a meeting of yours: no buttons, but the day can be shown.
        open_other(&view, cx, "message-3", &invite_mail("REPLY", ""));
        assert!(cx.debug_bounds("invite-card").is_some());
        assert!(cx.debug_bounds("invite-accept").is_none());
        let headline = view.read_with(cx, |v, _| v.invite_shown.borrow().clone().unwrap().1.unwrap().card.headline);
        assert_eq!(headline, "Jo has not decided yet");
        let show = center(cx, "invite-show");
        cx.simulate_click(show, Modifiers::none());
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Calendar);
    }

    #[gpui::test]
    fn a_meeting_that_is_in_the_calendar_can_be_shown_from_the_mail(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        let (view, rec, cx) = open_with(cx, store.clone());
        open_first_with_body(&view, cx, &invite_mail("REQUEST", ""));
        assert!(cx.debug_bounds("invite-show").is_none());

        // The mail server put the meeting in the calendar; the next sync brings it in.
        let cal = store.upsert_calendar(account, "https://x/cal/", "Work", None).unwrap();
        let ics = crate::invite::tests::invite_ics("REQUEST", "").replace("METHOD:REQUEST\r\n", "");
        store.upsert_calendar_object(cal, "https://x/cal/1.ics", "e", &ics).unwrap();
        rec.events.try_send(Event::CalendarSynced { account, changed: true }).unwrap();
        cx.run_until_parked();
        let show = center(cx, "invite-show");
        cx.simulate_click(show, Modifiers::none());
        view.read_with(cx, |v, cx| {
            assert_eq!(v.screen, Screen::Calendar);
            let day = v.invite_shown.borrow().clone().unwrap().1.unwrap().card.day.unwrap();
            assert_eq!(v.calendar.read(cx).state.selected, day);
            assert_eq!(v.calendar.read(cx).state.day(day).len(), 1, "the meeting is listed on that day");
        });
    }

    /// The people fixture (two in the address book, three from mail), on the contacts screen.
    fn open_contacts(
        cx: &mut TestAppContext,
    ) -> (Entity<MailView>, Store, crate::link::Recorder, &mut VisualTestContext) {
        let store = crate::contacts_state::tests::store_with_people();
        let (view, rec, cx) = open_with(cx, store.clone());
        let tab = center(cx, "screen-contacts");
        cx.simulate_click(tab, Modifiers::none());
        cx.run_until_parked();
        (view, store, rec, cx)
    }

    fn contact_names(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
        view.read_with(cx, |v, cx| {
            let state = &v.contacts.read(cx).state;
            (0..state.len()).map(|ix| state.row(ix).unwrap().label().to_string()).collect()
        })
    }

    fn selected_contact(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<String> {
        view.read_with(cx, |v, cx| v.contacts.read(cx).state.selected().map(|p| p.label().to_string()))
    }

    /// Review: "Contacts screen: contacts are only used for suggestions."
    #[gpui::test]
    fn the_contacts_screen_lists_people_and_typing_searches(cx: &mut TestAppContext) {
        let (view, _store, _rec, cx) = open_contacts(cx);
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Contacts);
        assert_eq!(contact_names(&view, cx), ["Ann Janssens", "Bob Peeters"], "the address book first");
        assert!(cx.debug_bounds("contact-0").is_some() && cx.debug_bounds("contact-1").is_some());
        assert!(cx.debug_bounds("contact-2").is_none());
        assert_eq!(selected_contact(&view, cx).as_deref(), Some("Ann Janssens"));
        assert!(cx.debug_bounds("contact-address-1").is_some(), "both of Ann's addresses are shown");
        assert!(cx.debug_bounds("sidebar").is_none(), "the mail screen is gone");

        // The other lists.
        let mail = center(cx, "contacts-show-mail");
        cx.simulate_click(mail, Modifiers::none());
        assert_eq!(contact_names(&view, cx), ["Zoe Maes", "Shop News", "Carl"]);
        let all = center(cx, "contacts-show-all");
        cx.simulate_click(all, Modifiers::none());
        assert_eq!(contact_names(&view, cx).len(), 5);

        // Typing goes straight to the search box; the arrows move through what is left.
        cx.simulate_input("example.org");
        assert_eq!(contact_names(&view, cx), ["Bob Peeters", "Carl", "Zoe Maes"]);
        cx.simulate_keystrokes("down down down");
        assert_eq!(selected_contact(&view, cx).as_deref(), Some("Zoe Maes"), "stops at the last one");
        cx.simulate_keystrokes("up");
        assert_eq!(selected_contact(&view, cx).as_deref(), Some("Carl"));
        let row = center(cx, "contact-0");
        cx.simulate_click(row, Modifiers::none());
        assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));

        // A click on plain text does not take the keyboard away from the search box.
        let name = center(cx, "contact-name");
        cx.simulate_click(name, Modifiers::none());
        cx.simulate_input(" nobody");
        assert!(cx.debug_bounds("contacts-empty").is_some());
        assert!(cx.debug_bounds("contact-pane").is_none(), "nobody selected, nothing on the right");

        // Ctrl+1 and Ctrl+3 switch screens from the keyboard.
        cx.simulate_keystrokes("ctrl-1");
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Mail);
        cx.simulate_keystrokes("ctrl-3");
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Contacts);
    }

    #[gpui::test]
    fn from_a_contact_you_can_write_mail_see_your_mail_and_copy_the_address(cx: &mut TestAppContext) {
        let (view, _store, _rec, cx) = open_contacts(cx);
        // Copy the second address of Ann.
        let copy = center(cx, "contact-copy-1");
        cx.simulate_click(copy, Modifiers::none());
        assert_eq!(clipboard(cx).as_deref(), Some("ann@home.example"));

        // Write mail: the mail screen with a new message to her, name and all.
        let write = center(cx, "contact-write-1");
        cx.simulate_click(write, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.screen), Screen::Mail);
        let compose = compose_of(&view, cx).expect("a new message is open");
        assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "Ann Janssens <ann@home.example>");
        cx.simulate_keystrokes("escape");

        // Enter on the selected person writes to the first address.
        cx.simulate_keystrokes("ctrl-3");
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        let compose = compose_of(&view, cx).expect("a new message is open");
        assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "Bob Peeters <bob@example.org>");
        cx.simulate_keystrokes("escape");

        // Show mail: the mail screen, searching for the address.
        cx.simulate_keystrokes("ctrl-3");
        let all = center(cx, "contacts-show-mail");
        cx.simulate_click(all, Modifiers::none());
        cx.simulate_input("carl");
        let show = center(cx, "contact-mail-0");
        cx.simulate_click(show, Modifiers::none());
        cx.executor().advance_clock(SEARCH_DELAY + Duration::from_millis(50));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert_eq!(v.screen, Screen::Mail);
            assert_eq!(v.search.read(cx).text(), "carl@example.org");
            let subjects: Vec<&str> = v.state.messages.iter().map(|m| m.subject.as_str()).collect();
            assert_eq!(subjects, ["Subject 3"], "the one mail Carl sent");
        });
    }

    #[gpui::test]
    fn the_contacts_screen_follows_the_address_book_and_new_mail(cx: &mut TestAppContext) {
        let (view, store, rec, cx) = open_contacts(cx);
        let account = store.list_accounts().unwrap()[0].id;
        cx.simulate_keystrokes("down");
        assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));

        // A contact sync brings somebody new: the list shows it, the selection stays on Bob.
        store.upsert_contact(account, "c0", "e", "Aaron Smet", &["aaron@example.org".into()]).unwrap();
        rec.events.try_send(Event::ContactsSynced { account, changed: true }).unwrap();
        cx.run_until_parked();
        assert_eq!(contact_names(&view, cx), ["Aaron Smet", "Ann Janssens", "Bob Peeters"]);
        assert_eq!(selected_contact(&view, cx).as_deref(), Some("Bob Peeters"));

        // Mail from somebody new arrives while on the mail screen: coming back, they are there.
        cx.simulate_keystrokes("ctrl-1");
        let inbox = store.list_folders(account).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap().id;
        let mut headers = store_headers(1).remove(0);
        headers.uid = 50;
        headers.from = Some(Address { name: Some("Dirk".into()), email: "dirk@example.org".into() });
        store.upsert_messages(inbox, &[headers]).unwrap();
        cx.simulate_keystrokes("ctrl-3");
        let mail = center(cx, "contacts-show-mail");
        cx.simulate_click(mail, Modifiers::none());
        assert!(contact_names(&view, cx).contains(&"Dirk".to_string()));
    }

    /// Two accounts. The first has an Inbox with subfolders two levels deep and unread mail
    /// in them; the second only has an Inbox, called "Work" so the two can be told apart.
    fn store_with_folder_tree() -> Store {
        let store = Store::open_in_memory().unwrap();
        let home = store.insert_account(&preset(Provider::Custom, "me@example.com", "Home")).unwrap();
        let work = store.insert_account(&preset(Provider::Custom, "work@example.com", "Work mail")).unwrap();
        let fill = |folder, unread: u32, read: u32| {
            let mut mails = store_headers(unread + read);
            for m in mails.iter_mut().take(unread as usize) {
                m.flags.seen = false;
            }
            store.upsert_messages(folder, &mails).unwrap();
        };
        fill(store.upsert_folder(home, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap(), 2, 1);
        fill(store.upsert_folder(home, "INBOX/Jobs", Some("/"), None).unwrap(), 1, 1);
        fill(store.upsert_folder(home, "INBOX/Jobs/Old", Some("/"), None).unwrap(), 4, 0);
        fill(store.upsert_folder(home, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap(), 0, 5);
        store.upsert_folder(home, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        fill(store.upsert_folder(work, "Work", Some("/"), Some(FolderRole::Inbox)).unwrap(), 1, 0);
        store
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = center(cx, selector);
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    /// Jeroen, Dec 2026: the folder list in the look he picked ("Night refined"): a New mail
    /// button, icons, an orange pill with the unread mail, subfolders moved to the right.
    #[gpui::test]
    fn the_folder_list_has_a_new_mail_button_arrows_and_unread_pills(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
        let sidebar = cx.debug_bounds("sidebar").unwrap();
        let new_mail = cx.debug_bounds("new-message").unwrap();
        assert!(sidebar.contains(&new_mail.center()), "the New mail button is at the top of the folder list");

        assert_eq!(
            drawn(
                cx,
                &["folder-unread-INBOX", "folder-unread-INBOX/Jobs", "folder-unread-Sent", "folder-unread-Trash"]
            ),
            ["folder-unread-INBOX", "folder-unread-INBOX/Jobs"],
            "a pill only where there is unread mail"
        );
        assert_eq!(
            drawn(
                cx,
                &[
                    "folder-toggle-INBOX",
                    "folder-toggle-INBOX/Jobs",
                    "folder-toggle-INBOX/Jobs/Old",
                    "folder-toggle-Sent"
                ]
            ),
            ["folder-toggle-INBOX", "folder-toggle-INBOX/Jobs"],
            "an arrow only where there are subfolders"
        );
        let left = |cx: &mut VisualTestContext, s: &'static str| f32::from(cx.debug_bounds(s).unwrap().left());
        assert_eq!(left(cx, "folder-toggle-INBOX/Jobs") - left(cx, "folder-toggle-INBOX"), 16., "one level in");
        assert!(drawn(cx, &["account-unread-1", "account-unread-2"]).is_empty(), "an open account shows no numbers");

        click(cx, "new-message");
        assert!(view.read_with(cx, |v, _| v.compose.is_some()));
        cx.simulate_keystrokes("escape");

        // Away from the mail screen there is no folder list: the title bar has the button.
        click(cx, "screen-calendar");
        assert!(cx.debug_bounds("sidebar").is_none());
        click(cx, "new-message");
        assert!(view.read_with(cx, |v, _| v.compose.is_some()));
    }

    /// Jeroen, Dec 2026: "We also need to add the ability to minimize… collapse the folder.
    /// Because now you have certain folders in the mail that I don't really want to see."
    #[gpui::test]
    fn folders_and_accounts_close_and_open_and_that_is_remembered(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("layout.json");
        let (view, rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
        rec.take();
        let selected = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()))
        };
        assert_eq!(selected(&view, cx).as_deref(), Some("INBOX"));

        // The arrow of Jobs hides Old; the folder itself stays and now counts Old's unread mail.
        click(cx, "folder-toggle-INBOX/Jobs");
        assert_eq!(drawn(cx, &["folder-INBOX/Jobs", "folder-INBOX/Jobs/Old"]), ["folder-INBOX/Jobs"]);
        assert_eq!(selected(&view, cx).as_deref(), Some("INBOX"), "the arrow does not select the folder");
        let jobs = view.read_with(cx, |v, _| {
            let tree = &v.state.accounts[0];
            let lines = crate::sidebar::folder_lines("me@example.com", &tree.folders, &v.state.collapsed);
            lines.iter().find(|l| l.folder.path == "INBOX/Jobs").map(|l| (l.unread, l.total)).unwrap()
        });
        assert_eq!(jobs, (5, 6), "1 of its own and 4 inside");

        // The arrow of the Inbox hides every level under it. Alt+↓ walks over what is on screen.
        click(cx, "folder-toggle-INBOX");
        assert_eq!(drawn(cx, &["folder-INBOX", "folder-INBOX/Jobs", "folder-Sent"]), ["folder-INBOX", "folder-Sent"]);
        cx.simulate_keystrokes("alt-down");
        assert_eq!(selected(&view, cx).as_deref(), Some("Sent"));

        // A click on the account's name closes the whole account and shows its numbers.
        click(cx, "account-1");
        assert_eq!(drawn(cx, &["folder-INBOX", "folder-Sent", "folder-Trash", "folder-Work"]), ["folder-Work"]);
        assert_eq!(drawn(cx, &["account-unread-1", "account-unread-2"]), ["account-unread-1"]);
        assert!(view.read_with(cx, |v, _| v.form.is_none()), "the name no longer opens the account window");
        cx.simulate_keystrokes("alt-up alt-down alt-down");
        assert_eq!(selected(&view, cx).as_deref(), Some("Work"), "the keys skip a closed account");
        assert!(rec.take().is_empty(), "nothing of this goes to the mail server");

        // It is written down at once...
        let saved = Layout::load(&file).collapsed;
        assert!(saved.account_closed("me@example.com"));
        assert!(saved.folder_closed("me@example.com", "INBOX") && saved.folder_closed("me@example.com", "INBOX/Jobs"));
        assert!(!saved.account_closed("work@example.com"));

        // ...and opening the account again brings the folders back as they were: Inbox still closed.
        click(cx, "account-1");
        assert_eq!(drawn(cx, &["folder-INBOX", "folder-INBOX/Jobs", "folder-Sent"]), ["folder-INBOX", "folder-Sent"]);
        click(cx, "folder-toggle-INBOX");
        assert_eq!(drawn(cx, &["folder-INBOX/Jobs", "folder-INBOX/Jobs/Old"]), ["folder-INBOX/Jobs"]);
        assert!(!Layout::load(&file).collapsed.folder_closed("me@example.com", "INBOX"));
    }

    #[gpui::test]
    fn after_a_restart_the_same_accounts_and_folders_are_closed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("layout.json");
        let mut layout = Layout::default();
        layout.collapsed.toggle_folder("me@example.com", "INBOX");
        layout.collapsed.toggle_account("work@example.com");
        layout.save(&file);

        let (_view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file)));
        assert_eq!(
            drawn(cx, &["folder-INBOX", "folder-INBOX/Jobs", "folder-Sent", "folder-Work", "account-unread-2"]),
            ["folder-INBOX", "folder-Sent", "account-unread-2"]
        );
    }

    /// The account window moved from a click on the name to the small wheel and the "sign in" note.
    #[gpui::test]
    fn the_sign_in_note_and_the_wheel_open_the_account_window(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_folder_tree());
        let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        assert!(cx.debug_bounds("account-sign-in-1").is_none());
        rec.events.try_send(Event::SyncFailed { account, error: "bad password".into(), needs_sign_in: true }).unwrap();
        cx.run_until_parked();
        click(cx, "account-sign-in-1");
        assert!(view.read_with(cx, |v, _| v.form.is_some()));
        assert_eq!(drawn(cx, &["folder-INBOX"]), ["folder-INBOX"], "the account did not close by that click");
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.form.is_none()));
        click(cx, "account-settings-2");
        assert!(view.read_with(cx, |v, _| v.form.is_some()));
    }

    /// The folders of the first account as they stand in the folder list.
    fn folder_paths(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
        view.read_with(cx, |v, _| v.state.accounts[0].folders.iter().map(|f| f.path.clone()).collect())
    }

    fn drag(cx: &mut VisualTestContext, from: &'static str, to: &'static str) {
        let (start, end) = (center(cx, from), center(cx, to));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(gpui::point(start.x + px(4.), start.y + px(6.)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    /// Jeroen, Dec 2026: "we also need to be able to move around the order of which folders they are."
    #[gpui::test]
    fn a_folder_dragged_onto_one_next_to_it_takes_that_place_and_that_is_remembered(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("layout.json");
        let (view, rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
        rec.take();
        assert_eq!(folder_paths(&view, cx), ["INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Sent", "Trash"]);

        // Trash up onto the Inbox: Trash is first, the Inbox keeps its subfolders under it.
        drag(cx, "folder-Trash", "folder-INBOX");
        assert_eq!(folder_paths(&view, cx), ["Trash", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Sent"]);
        let top = |cx: &mut VisualTestContext, s: &'static str| f32::from(cx.debug_bounds(s).unwrap().top());
        assert!(top(cx, "folder-Trash") < top(cx, "folder-INBOX"), "and it is drawn that way");
        // The Inbox down onto Sent: it lands behind Sent.
        drag(cx, "folder-INBOX", "folder-Sent");
        assert_eq!(folder_paths(&view, cx), ["Trash", "Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);

        // Onto a folder that sits somewhere else nothing happens: that would be moving it on the server.
        drag(cx, "folder-Sent", "folder-INBOX/Jobs");
        drag(cx, "folder-INBOX/Jobs", "folder-Work");
        assert_eq!(folder_paths(&view, cx), ["Trash", "Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);
        let selected = view
            .read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
        assert_eq!(selected.as_deref(), Some("INBOX"), "dragging selects nothing");
        assert!(rec.take().is_empty(), "the order is Rustle's own: nothing goes to the mail server");

        // Written down at once, and a sync keeps it.
        let saved = Layout::load(&file).order;
        assert_eq!(
            saved.folders.get("me@example.com\n").map(Vec::as_slice),
            Some(&["Trash".to_string(), "Sent".into(), "INBOX".into()][..])
        );
        let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        rec.events.try_send(Event::SyncFinished { account, report: Default::default() }).unwrap();
        cx.run_until_parked();
        assert_eq!(folder_paths(&view, cx), ["Trash", "Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);
    }

    #[gpui::test]
    fn the_folder_order_is_the_same_after_a_restart_and_settings_bring_the_standard_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("layout.json");
        let mut layout = Layout::default();
        layout.order.folders.insert("me@example.com\n".into(), vec!["Sent".into(), "Trash".into(), "INBOX".into()]);
        layout.save(&file);
        let (view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
        assert_eq!(folder_paths(&view, cx), ["Sent", "Trash", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);

        open_settings_dialog(&view, cx);
        assert!(cx.debug_bounds("folder-order-is-standard").is_none());
        pick(cx, "folder-order-standard");
        assert_eq!(folder_paths(&view, cx), ["INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Sent", "Trash"]);
        assert!(Layout::load(&file).order.folders.is_empty());
        assert_eq!(drawn(cx, &["folder-order-standard", "folder-order-is-standard"]), ["folder-order-is-standard"]);
    }

    #[gpui::test]
    fn right_click_moves_a_folder_one_place_up_or_down(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_folder_tree());
        rec.take();
        right_click(cx, "folder-INBOX");
        assert_eq!(drawn(cx, &["menu-folder-up", "menu-folder-down"]), ["menu-folder-down"], "the first cannot go up");
        pick(cx, "menu-folder-down");
        assert_eq!(folder_paths(&view, cx), ["Sent", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old", "Trash"]);
        right_click(cx, "folder-Trash");
        assert_eq!(drawn(cx, &["menu-folder-up", "menu-folder-down"]), ["menu-folder-up"], "the last cannot go down");
        pick(cx, "menu-folder-up");
        assert_eq!(folder_paths(&view, cx), ["Sent", "Trash", "INBOX", "INBOX/Jobs", "INBOX/Jobs/Old"]);
        // The only folder inside another has nowhere to go.
        right_click(cx, "folder-INBOX/Jobs");
        assert!(drawn(cx, &["menu-folder-up", "menu-folder-down"]).is_empty());
        assert!(rec.take().is_empty());
    }

    fn account_names(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
        view.read_with(cx, |v, _| v.state.accounts.iter().map(|t| t.account.config.display_name.clone()).collect())
    }

    /// Jeroen, Dec 2026: "we also need to be able to move around which emails I want in which
    /// orders. For example, if I want the Outlook email at the top, then I want to be able to do that."
    #[gpui::test]
    fn an_account_dragged_onto_another_takes_that_place_and_that_is_remembered(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("layout.json");
        let (view, rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
        rec.take();
        assert_eq!(account_names(&view, cx), ["Home", "Work mail"]);
        let tints = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| {
                (v.account_tint(rustle_domain::AccountId(1)), v.account_tint(rustle_domain::AccountId(2)))
            })
        };
        let before = tints(&view, cx);

        drag(cx, "account-2", "account-1");
        assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);
        let top = |cx: &mut VisualTestContext, s: &'static str| f32::from(cx.debug_bounds(s).unwrap().top());
        assert!(top(cx, "account-2") < top(cx, "account-1"), "and it is drawn that way");
        assert!(top(cx, "folder-Work") < top(cx, "folder-INBOX"), "its folders came along");
        assert_eq!(tints(&view, cx), before, "every account keeps its colour");
        assert_eq!(drawn(cx, &["folder-INBOX", "folder-Work"]).len(), 2, "a drag closes nothing");
        let selected = view
            .read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
        assert_eq!(selected.as_deref(), Some("INBOX"), "the open folder stays open");
        assert_eq!(Layout::load(&file).order.accounts, ["work@example.com", "me@example.com"]);
        assert!(rec.take().is_empty());

        // A sync or a new folder reads the accounts again: the order stays.
        view.update(cx, |v, cx| {
            v.state.reload();
            cx.notify();
        });
        assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);

        // Alt+↓ walks the list as it is on screen now: from Work down into Home.
        click(cx, "folder-Work");
        cx.simulate_keystrokes("alt-down");
        let selected = view
            .read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
        assert_eq!(selected.as_deref(), Some("INBOX"));
    }

    #[gpui::test]
    fn the_account_order_survives_a_restart_and_the_menu_and_settings_change_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("layout.json");
        let mut layout = Layout::default();
        layout.order.accounts = vec!["work@example.com".into(), "me@example.com".into()];
        layout.save(&file);
        let (view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
        assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);
        let selected = view
            .read_with(cx, |v, _| v.state.selected_folder.and_then(|id| v.state.folder(id)).map(|f| f.path.clone()));
        assert_eq!(selected.as_deref(), Some("Work"), "Rustle opens on the Inbox of the account on top");

        right_click(cx, "account-2");
        assert_eq!(
            drawn(cx, &["menu-account-up", "menu-account-down"]),
            ["menu-account-down"],
            "the first cannot go up"
        );
        pick(cx, "menu-account-down");
        assert_eq!(account_names(&view, cx), ["Home", "Work mail"]);
        right_click(cx, "account-2");
        assert_eq!(
            drawn(cx, &["menu-account-up", "menu-account-down"]),
            ["menu-account-up"],
            "the last cannot go down"
        );
        pick(cx, "menu-account-up");
        assert_eq!(account_names(&view, cx), ["Work mail", "Home"]);

        open_settings_dialog(&view, cx);
        pick(cx, "account-order-standard");
        assert_eq!(account_names(&view, cx), ["Home", "Work mail"]);
        assert!(Layout::load(&file).order.accounts.is_empty());
        assert_eq!(drawn(cx, &["account-order-standard", "account-order-is-standard"]), ["account-order-is-standard"]);
    }

    /// Jeroen, Dec 2026: "I see that they are syncing, but I think most of them are duplicates."
    #[gpui::test]
    fn a_second_entry_for_the_same_person_does_not_show_up_twice(cx: &mut TestAppContext) {
        let (view, store, rec, cx) = open_contacts(cx);
        let account = store.list_accounts().unwrap()[0].id;
        assert!(cx.debug_bounds("contact-address-2").is_none(), "Ann starts with two addresses");

        // The same Ann again, written the other way round and with one more address.
        store
            .upsert_contact(
                account,
                "c9",
                "e",
                "Janssens, Ann",
                &["ANN@home.example".into(), "ann@work.example".into()],
            )
            .unwrap();
        // And Bob once more with only his first name on the same address.
        store.upsert_contact(account, "c8", "e", "Bob", &["bob@example.org".into()]).unwrap();
        rec.events.try_send(Event::ContactsSynced { account, changed: true }).unwrap();
        cx.run_until_parked();

        assert_eq!(contact_names(&view, cx), ["Ann Janssens", "Bob Peeters"], "still one row each");
        assert_eq!(selected_contact(&view, cx).as_deref(), Some("Ann Janssens"));
        assert!(cx.debug_bounds("contact-address-2").is_some(), "her card has the new address too");
        assert!(cx.debug_bounds("contact-source").is_some());
        let (entries, emails) = view.read_with(cx, |v, cx| {
            let p = v.contacts.read(cx).state.selected().unwrap().clone();
            (p.entries, p.emails)
        });
        assert_eq!(entries, 2);
        assert_eq!(emails, ["ann.j@example.net", "ann@home.example", "ann@work.example"]);
    }

    fn event_form_of(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<Entity<EventForm>> {
        view.read_with(cx, |v, _| v.event_form.clone())
    }

    fn select_day(view: &Entity<MailView>, cx: &mut VisualTestContext, day: u32) {
        let calendar = view.read_with(cx, |v, _| v.calendar.clone());
        calendar.update(cx, |c, cx| {
            c.state.select(chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap());
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn new_event_from_the_day_pane(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_calendar(cx);
        select_day(&view, cx, 15);
        {
            let at = center(cx, "new-event");
            cx.simulate_click(at, Modifiers::none());
        }
        assert!(event_form_of(&view, cx).is_some());
        // Letters that are calendar shortcuts (t = today, n = new) go into the title.
        cx.simulate_input("Lunch with Tom");
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input(" ");
        cx.simulate_keystrokes("enter");
        let calendar = view.read_with(cx, |v, cx| v.calendar.read(cx).state.selected);
        assert_eq!(calendar, chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(), "typing moved nothing");
        let home = view.read_with(cx, |v, cx| v.calendar.read(cx).state.calendars[0].id);
        match &rec.take()[..] {
            [Command::SaveEvent(d)] => {
                assert_eq!(d.fields.summary, "Lunch with Tom");
                assert_eq!(d.calendar, home, "first calendar on screen");
                assert_eq!(d.url, None);
                assert!(d.change_times);
                assert_eq!(d.fields.reminder, rustle_calendar::ReminderChoice::Off, "none chosen, none asked");
                // The calendar's today is the 12th (see `open_calendar`), so the 15th starts at
                // 9:00, whatever the real date is.
                let nine = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap().and_hms_opt(9, 0, 0).unwrap();
                let start = rustle_calendar::DisplayZone::Local.to_utc(nine).unwrap();
                assert_eq!(
                    d.fields.when,
                    rustle_calendar::When::Timed { start, end: start + chrono::Duration::hours(1) }
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(cx.debug_bounds("event-busy").is_some());

        let account = view.read_with(cx, |v, _| v.state.store().list_accounts().unwrap()[0].id);
        rec.events.try_send(Event::EventSaved { account, deleted: false }).unwrap();
        cx.run_until_parked();
        assert!(event_form_of(&view, cx).is_none(), "closes once saved");

        cx.simulate_keystrokes("n");
        assert!(event_form_of(&view, cx).is_some(), "N opens it too");
        cx.simulate_keystrokes("escape");
        assert!(event_form_of(&view, cx).is_none());
        assert!(rec.take().is_empty());
    }

    /// Click a choice in the event form's reminder row.
    fn pick_reminder(cx: &mut VisualTestContext, key: &'static str) {
        let at = center(cx, key);
        cx.simulate_click(at, Modifiers::none());
    }

    fn save_event_form(rec: &crate::link::Recorder, cx: &mut VisualTestContext) -> rustle_engine::EventDraft {
        let at = center(cx, "event-save");
        cx.simulate_click(at, Modifiers::none());
        match rec.take().as_slice() {
            [Command::SaveEvent(d)] => d.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_new_event_can_get_a_reminder(cx: &mut TestAppContext) {
        use rustle_calendar::ReminderChoice;
        let (view, rec, cx) = open_calendar(cx);
        select_day(&view, cx, 15);
        cx.simulate_keystrokes("n");
        let form = event_form_of(&view, cx).expect("N opens the form");
        assert_eq!(form.read_with(cx, |f, _| f.reminder), None, "a new event starts without one");
        for key in [
            "event-reminder-none",
            "event-reminder-0",
            "event-reminder-5",
            "event-reminder-15",
            "event-reminder-30",
            "event-reminder-60",
            "event-reminder-1440",
        ] {
            assert!(cx.debug_bounds(key).is_some(), "{key}");
        }
        cx.simulate_input("Dentist");
        pick_reminder(cx, "event-reminder-30");
        assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(30));
        // The keyboard still works after the click: Enter saves.
        cx.simulate_keystrokes("enter");
        match rec.take().as_slice() {
            [Command::SaveEvent(d)] => {
                assert_eq!(d.fields.summary, "Dentist");
                assert_eq!(d.fields.reminder, ReminderChoice::Before(30));
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn an_event_shows_its_reminder_and_only_a_changed_one_is_sent(cx: &mut TestAppContext) {
        use rustle_calendar::ReminderChoice;
        let store = crate::reminders::tests::store_with_dentist();
        // One with a reminder time that is not in the usual row.
        crate::reminders::tests::add_event(
            &store,
            "walk",
            "Walk",
            "20261216T100000",
            "20261216T103000",
            "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\n",
        );
        let (view, rec, cx) = open_with(cx, store);
        let account = view.read_with(cx, |v, _| v.state.store().list_accounts().unwrap()[0].id);
        let open = |cx: &mut VisualTestContext, day: u32, title: &str| {
            let calendar = view.read_with(cx, |v, _| v.calendar.clone());
            let event = calendar.update(cx, |c, cx| {
                c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
                c.state.go_today();
                cx.notify();
                let day = chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
                c.state.day(day).iter().find(|e| e.occurrence.summary == title).cloned().expect("event on that day")
            });
            view.update(cx, |v, cx| v.open_event_form(crate::event_form::Target::Existing(event), cx));
            cx.run_until_parked();
            view.read_with(cx, |v, _| v.event_form.clone()).expect("form open")
        };
        let saved = |cx: &mut VisualTestContext| {
            rec.events.try_send(Event::EventSaved { account, deleted: false }).unwrap();
            cx.run_until_parked();
        };

        let form = open(cx, 14, "Dentist");
        assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(15), "the form shows what the event has");
        assert_eq!(save_event_form(&rec, cx).fields.reminder, ReminderChoice::Keep, "untouched: left as it is");
        saved(cx);

        let form = open(cx, 14, "Dentist");
        pick_reminder(cx, "event-reminder-60");
        assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(60));
        let draft = save_event_form(&rec, cx);
        assert_eq!(draft.fields.reminder, ReminderChoice::Before(60));
        assert_eq!(draft.fields.summary, "Dentist", "the rest of the event is sent as it was");
        saved(cx);

        open(cx, 14, "Dentist");
        pick_reminder(cx, "event-reminder-none");
        assert_eq!(save_event_form(&rec, cx).fields.reminder, ReminderChoice::Off);
        saved(cx);

        // Ten minutes is not a usual choice: the event's own time gets a place in the row.
        let form = open(cx, 16, "Walk");
        assert_eq!(form.read_with(cx, |f, _| f.reminder), Some(10));
        assert!(cx.debug_bounds("event-reminder-10").is_some());
        pick_reminder(cx, "event-reminder-5");
        assert!(cx.debug_bounds("event-reminder-10").is_some(), "still there to go back to");
        pick_reminder(cx, "event-reminder-10");
        assert_eq!(save_event_form(&rec, cx).fields.reminder, ReminderChoice::Keep);
        saved(cx);

        // An event without one does not offer the odd choice.
        let form = open(cx, 24, "Holiday");
        assert_eq!(form.read_with(cx, |f, _| f.reminder), None);
        assert!(cx.debug_bounds("event-reminder-10").is_none());
    }

    #[gpui::test]
    fn edit_and_delete_an_event(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_calendar(cx);
        select_day(&view, cx, 24);
        {
            let at = center(cx, "day-event-0");
            cx.simulate_click(at, Modifiers::none());
        }
        let form = event_form_of(&view, cx).expect("click opens the event");
        let values = form.read_with(cx, |f, cx| f.values(cx));
        assert_eq!((values.title.as_str(), values.all_day), ("Holiday", true));
        assert_eq!((values.start_date.as_str(), values.end_date.as_str()), ("24/12/2026", "26/12/2026"));

        {
            let at = center(cx, "event-delete");
            cx.simulate_click(at, Modifiers::none());
        }
        assert!(rec.take().is_empty(), "first click only asks");
        {
            let at = center(cx, "event-delete");
            cx.simulate_click(at, Modifiers::none());
        }
        match &rec.take()[..] {
            [Command::DeleteEvent { url, .. }] => assert_eq!(url, "https://x/home/2.ics"),
            other => panic!("{other:?}"),
        }

        rec.events.try_send(Event::EventFailed { error: "server said 500".into(), needs_sign_in: false }).unwrap();
        cx.run_until_parked();
        assert!(event_form_of(&view, cx).is_some(), "stays open to retry");
        assert!(cx.debug_bounds("event-error").is_some());
        assert!(cx.debug_bounds("event-busy").is_none());
    }

    #[gpui::test]
    fn a_repeating_event_keeps_its_times(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_calendar(cx);
        select_day(&view, cx, 14);
        {
            let at = center(cx, "day-event-0");
            cx.simulate_click(at, Modifiers::none());
        }
        assert!(cx.debug_bounds("event-repeats").is_some());
        assert!(cx.debug_bounds("event-all-day").is_none());
        cx.simulate_input(" (weekly)");
        {
            let at = center(cx, "event-save");
            cx.simulate_click(at, Modifiers::none());
        }
        match &rec.take()[..] {
            [Command::SaveEvent(d)] => {
                assert_eq!(d.url.as_deref(), Some("https://x/work/1.ics"));
                assert!(!d.change_times);
                assert!(
                    d.fields.summary.starts_with("Standup") && d.fields.summary.ends_with("(weekly)"),
                    "{}",
                    d.fields.summary
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_bad_date_is_explained_before_sending(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_calendar(cx);
        {
            let at = center(cx, "new-event");
            cx.simulate_click(at, Modifiers::none());
        }
        cx.simulate_input("Dentist");
        let form = event_form_of(&view, cx).unwrap();
        form.update(cx, |f, cx| f.set_all_day(true, cx));
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("someday");
        cx.simulate_keystrokes("enter");
        assert!(rec.take().is_empty());
        let err = form.read_with(cx, |f, _| f.error.clone()).unwrap_or_default();
        assert!(err.contains("Start date"), "{err}");
    }

    #[gpui::test]
    fn calendar_reloads_after_sync_and_shows_sign_in_problems(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_calendar(cx);
        let store = view.read_with(cx, |v, _| v.state.store().clone());
        let account = store.list_accounts().unwrap()[0].id;
        let work = store.all_calendars().unwrap().into_iter().find(|c| c.name == "Work").unwrap().id;
        store
            .upsert_calendar_object(
                work,
                "https://x/work/new.ics",
                "e",
                "BEGIN:VEVENT\nUID:n\nSUMMARY:Dentist\nDTSTART:20261215T130000Z\nDTEND:20261215T133000Z\nEND:VEVENT",
            )
            .unwrap();
        assert!(day_titles(&view, cx, 2026, 12, 15).is_empty());
        rec.events.try_send(Event::CalendarSynced { account, changed: true }).unwrap();
        cx.run_until_parked();
        assert_eq!(day_titles(&view, cx, 2026, 12, 15), vec!["Dentist"]);

        rec.events.try_send(Event::CalendarFailed { account, error: "403".into(), needs_sign_in: true }).unwrap();
        cx.run_until_parked();
        let problems = view.read_with(cx, |v, cx| v.calendar.read(cx).problems.clone());
        assert_eq!(problems, vec!["me@example.org: sign in again to allow calendar access.".to_string()]);
    }

    /// A switched-off Google API was reported as "sign in again", which cannot fix it.
    #[gpui::test]
    fn a_calendar_or_contacts_error_about_a_switched_off_api_says_what_to_switch_on(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let gmail = store.insert_account(&preset(Provider::Gmail, "me@gmail.com", "Me")).unwrap();
        let (view, rec, cx) = open_with(cx, store);
        let error = "calendar server: calendar server said 403: the API is switched off".to_string();
        rec.events.try_send(Event::CalendarFailed { account: gmail, error, needs_sign_in: false }).unwrap();
        cx.run_until_parked();
        let problems = view.read_with(cx, |v, cx| v.calendar.read(cx).problems.clone());
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("me@gmail.com: An API that Rustle needs is switched off"), "{problems:?}");
        assert!(problems[0].contains("CalDAV API") && problems[0].contains("APIs & Services"), "{problems:?}");
        assert!(!problems[0].contains("403"), "no raw error: {problems:?}");

        let error = "login failed: Google contacts said 403: a permission is missing".to_string();
        rec.events.try_send(Event::ContactsFailed { account: gmail, error, needs_sign_in: true }).unwrap();
        cx.run_until_parked();
        let status = view.read_with(cx, |v, _| v.state.status.clone());
        match status {
            crate::state::Status::Error(text) => {
                assert!(text.starts_with("me@gmail.com contacts: Rustle did not get all the permissions"), "{text}");
                assert!(text.contains("tick every box"), "{text}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn clicking_a_folder_and_a_message_selects_them(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let archive = center(cx, "folder-Archive/2026");
        cx.simulate_click(archive, Modifiers::none());
        view.read_with(cx, |v, _| {
            let f = v.state.folder(v.state.selected_folder.unwrap()).unwrap();
            assert_eq!(f.path, "Archive/2026");
            assert!(v.state.messages.is_empty());
        });

        let inbox = center(cx, "folder-INBOX");
        cx.simulate_click(inbox, Modifiers::none());
        let row = center(cx, "message-2");
        cx.simulate_click(row, Modifiers::none());
        view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 28"));
    }

    #[gpui::test]
    fn dragging_the_sidebar_edge_resizes_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let before = view.read_with(cx, |v, _| v.layout.sidebar_w);
        let start = center(cx, "sidebar-handle");
        let end = gpui::point(start.x + px(80.), start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(gpui::point(start.x + px(10.), start.y), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        let after = view.read_with(cx, |v, _| v.layout.sidebar_w);
        assert!((after - (before + 80.)).abs() < 4.0, "before {before}, after {after}");
        view.read_with(cx, |v, _| assert!(v.layout_dirty));
    }

    #[gpui::test]
    fn dragging_the_list_edge_resizes_the_list(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let before = view.read_with(cx, |v, _| v.layout.list_w);
        let start = center(cx, "list-handle");
        let end = gpui::point(start.x - px(60.), start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(gpui::point(start.x - px(10.), start.y), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        let after = view.read_with(cx, |v, _| v.layout.list_w);
        assert!((after - (before - 60.)).abs() < 4.0, "before {before}, after {after}");
    }

    #[gpui::test]
    fn arrow_keys_move_through_messages_and_folders(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("down down");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(1)));
        cx.simulate_keystrokes("up");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0)));
        cx.simulate_keystrokes("end");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(29)));
        cx.simulate_keystrokes("home");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0)));
        cx.simulate_keystrokes("alt-down");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.folder(v.state.selected_folder.unwrap()).unwrap().path, "Archive/2026");
        });
    }

    /// Review finding: only the newest 500 messages of a folder could be seen, and
    /// mail older than the first sync window could not be fetched at all.
    #[gpui::test]
    fn the_end_of_the_list_shows_more_and_offers_older_mail(cx: &mut TestAppContext) {
        use crate::state::MESSAGE_PAGE;
        let store = store_with_mail();
        let acc = store.list_accounts().unwrap()[0].id;
        let inbox = store.list_folders(acc).unwrap()[0].id;
        let more: Vec<_> = (100..100 + MESSAGE_PAGE)
            .map(|uid| MessageHeaders {
                uid,
                subject: format!("Old {uid}"),
                from: None,
                to: vec![],
                date: uid as i64,
                flags: Flags::default(),
                size: 1,
                message_id_header: None,
                has_attachments: false,
                references: Vec::new(),
            })
            .collect();
        store.upsert_messages(inbox, &more).unwrap();
        store.set_older_on_server(inbox, 7).unwrap();
        let all = MESSAGE_PAGE as usize + 30;

        let (view, rec, cx) = open_with(cx, store);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), MESSAGE_PAGE as usize));

        // Scrolling the row after the last message into view loads the next page.
        view.update(cx, |v, cx| {
            v.list_scroll.scroll_to_item(MESSAGE_PAGE as usize, ScrollStrategy::Top);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), all);
            assert_eq!(v.state.footer(), ListFooter::OlderOnServer(7));
        });

        // At the very end, the last row asks the server for older mail.
        view.update(cx, |v, cx| {
            v.list_scroll.scroll_to_item(all, ScrollStrategy::Top);
            cx.notify();
        });
        cx.run_until_parked();
        let footer = center(cx, "list-footer");
        cx.simulate_click(footer, Modifiers::none());
        assert!(rec.take().contains(&Command::LoadOlder(inbox)));
        view.read_with(cx, |v, _| assert_eq!(v.state.footer(), ListFooter::LoadingOlder));
        cx.simulate_click(footer, Modifiers::none());
        assert!(!rec.take().contains(&Command::LoadOlder(inbox)), "one request at a time");
    }

    /// Architecture review: problems that a running sync hid are kept in a list
    /// that opens from the status bar.
    #[gpui::test]
    fn problems_are_listed_from_the_status_bar(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("notices").is_none(), "nothing to show yet");
        view.update(cx, |v, cx| {
            let account = v.state.accounts[0].account.id;
            v.state.apply_event(&Event::SyncStarted { account });
            v.state.apply_event(&Event::SyncFailed { account, error: "server said no".into(), needs_sign_in: false });
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("notices-list").is_none());
        click(cx, "notices");
        assert!(cx.debug_bounds("notices-list").is_some(), "the list opens");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.notices.unseen(), 0, "opening it marks them seen");
            assert!(v.state.notices.iter().next().unwrap().text.ends_with("server said no"));
        });
        click(cx, "notices-clear");
        assert!(cx.debug_bounds("notices").is_none() && cx.debug_bounds("notices-list").is_none());

        view.update(cx, |v, cx| {
            v.state.status = Status::Error("Could not open the link".into());
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.state.notices.len(), 1, "the view's own problems are listed too"));
    }

    /// Thunderbird comparison: N goes to the next unread mail, ? lists the keys.
    #[gpui::test]
    fn n_goes_to_the_next_unread_mail_and_question_mark_lists_the_keys(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.run_until_parked();
        let unread: Vec<usize> = view
            .read_with(cx, |v, _| (0..v.state.messages.len()).filter(|&i| !v.state.messages[i].flags.seen).collect());
        assert!(unread.len() >= 2, "the sample has unread mail");
        cx.simulate_keystrokes("n");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(unread[0])));
        cx.simulate_keystrokes("n");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(unread[1])));

        assert!(cx.debug_bounds("key-list").is_none());
        cx.simulate_keystrokes("?");
        assert!(cx.debug_bounds("key-list").is_some(), "? opens the key list");
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("key-list").is_none(), "Esc closes it");
        cx.simulate_keystrokes("f1");
        assert!(cx.debug_bounds("key-list").is_some());
    }

    /// Every key of the main window says what it does in the key list.
    #[test]
    fn every_key_is_in_the_key_list() {
        let names: Vec<&str> = keys::WHAT_KEYS_DO.iter().map(|(n, _)| *n).collect();
        for b in key_bindings() {
            let name = keys::short_name(b.action().name());
            assert!(names.contains(&name), "{name} has no line in WHAT_KEYS_DO");
        }
        let lines = keys::key_lines(&key_bindings());
        let next = lines.iter().find(|(_, what)| *what == "next message").unwrap();
        assert!(next.0.contains('J') || next.0.contains('j'), "{next:?}");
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

    /// Security review: the raw link text from the mail went to the shell.
    #[test]
    fn only_clean_web_links_are_opened() {
        assert_eq!(
            rustle_protocol::safelink::clean_web_address(" https://example.org/a b?q=\"x\" ").as_deref(),
            Some("https://example.org/a%20b?q=%22x%22")
        );
        assert_eq!(
            rustle_protocol::safelink::clean_web_address("HTTP://Example.org").as_deref(),
            Some("http://example.org/")
        );
        for bad in
            ["javascript:alert(1)", "file:///C:/x.exe", "https://", "ms-settings:", "\\\\host\\share", "not a link"]
        {
            assert_eq!(rustle_protocol::safelink::clean_web_address(bad), None, "{bad}");
        }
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
        view.read_with(cx, |v, _| assert!(!v.layout.show_activity));
        cx.simulate_keystrokes("ctrl-`");
        view.read_with(cx, |v, _| assert!(v.layout.show_activity));
        assert!(cx.debug_bounds("activity-handle").is_some());
    }

    const RAW_WITH_ATTACHMENT: &[u8] = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nHello Jeroen,\r\n\r\nSee attached.\r\n--b\r\nContent-Type: application/pdf; name=\"factuur.pdf\"\r\nContent-Disposition: attachment; filename=\"factuur.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";

    #[gpui::test]
    fn opening_a_cached_message_shows_text_and_attachments(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        view.read_with(cx, |v, _| match &v.state.body {
            BodyView::Ready(i, b) => {
                assert_eq!(*i, id);
                assert!(b.text.contains("See attached."));
                assert_eq!(b.attachments[0].filename, "factuur.pdf");
            }
            other => panic!("{other:?}"),
        });
        assert!(cx.debug_bounds("body").is_some());
        assert!(cx.debug_bounds("attachment-0").is_some());
        // Subject 30 was unread (even uids are read); opening marks it read.
        view.read_with(cx, |v, _| assert!(v.state.messages[0].flags.seen));
    }

    const RAW_WITH_PHOTO: &[u8] = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nPhoto of the print.\r\n--b\r\nContent-Type: image/png; name=\"print.png\"\r\nContent-Disposition: attachment; filename=\"print.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC\r\n--b\r\nContent-Type: application/pdf; name=\"specs.pdf\"\r\nContent-Disposition: attachment; filename=\"specs.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";

    /// Asked for: attachments should show a preview in the app.
    #[gpui::test]
    fn attached_pictures_show_a_preview(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_PHOTO).unwrap());
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        cx.run_until_parked();
        let preview = cx.debug_bounds("attachment-preview-0").expect("picture preview drawn");
        assert_eq!(f32::from(preview.size.width), 40.0, "small pictures keep their size");
        assert!(cx.debug_bounds("attachment-1").is_some(), "the PDF chip is there");
        assert!(cx.debug_bounds("attachment-preview-1").is_none(), "no picture preview for a PDF");
    }

    fn raw_with_pdf() -> Vec<u8> {
        let mut raw = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nThe plan.\r\n--b\r\nContent-Type: application/pdf; name=\"plan.pdf\"\r\nContent-Disposition: attachment; filename=\"plan.pdf\"\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".to_vec();
        raw.extend(crate::pdf::tests::sample_pdf());
        raw.extend_from_slice(b"\r\n--b--\r\n");
        raw
    }

    /// Asked for: PDFs preview in the app, with a button to open them in the PDF app.
    #[gpui::test]
    fn pdf_attachments_preview_with_an_open_button(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, &raw_with_pdf()).unwrap());
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("pdf-preview-0").is_some(), "preview block drawn");
        assert!(cx.debug_bounds("open-pdf-0").is_some(), "open-in-PDF-app button is there");
        let page = cx.debug_bounds("pdf-0-page-0").expect("first page drawn");
        assert!((f32::from(page.size.width) - (PDF_THUMB_W + 2.)).abs() < 1., "a small picture: {page:?}");
        assert!(cx.debug_bounds("pdf-0-page-1").is_some(), "second page drawn");
        view.read_with(cx, |v, _| match v.pdfs.get(&(id, 0)) {
            Some(PdfView::Ready { total, .. }) => assert_eq!(*total, 2),
            _ => panic!("preview not ready"),
        });
    }

    #[gpui::test]
    fn title_bar_shows_the_app_icon(cx: &mut TestAppContext) {
        let (_view, cx) = open(cx);
        let icon = cx.debug_bounds("app-icon").expect("icon drawn");
        assert_eq!(f32::from(icon.size.width), 18.0);
        let size = imagesize::blob_size(include_bytes!("../../../assets/icons/rustle-icon-32.png")).unwrap();
        assert_eq!((size.width, size.height), (32, 32));
    }

    /// Asked for: auto-update that asks before downloading.
    #[gpui::test]
    fn update_downloads_only_when_clicked_then_offers_restart(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        assert!(cx.debug_bounds("update").is_none(), "nothing shown while up to date");
        rec.events.try_send(Event::UpdateAvailable { version: "0.2.0".into() }).unwrap();
        cx.run_until_parked();
        assert!(rec.take().is_empty(), "nothing downloads by itself");
        let button = center(cx, "update");
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(rec.take(), vec![Command::DownloadUpdate]);
        view.read_with(cx, |v, _| assert_eq!(v.state.update, crate::state::Update::Downloading("0.2.0".into())));
        cx.simulate_click(button, Modifiers::none());
        assert!(rec.take().is_empty(), "no second download while one runs");
        rec.events.try_send(Event::UpdateFailed { error: "HTTP 503".into() }).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.update, crate::state::Update::Available("0.2.0".into()), "can try again");
            assert!(matches!(&v.state.status, Status::Error(e) if e.contains("503")));
        });
        let path = std::path::PathBuf::from("rustle-0.2.0.exe");
        rec.events.try_send(Event::UpdateReady { version: "0.2.0".into(), path: path.clone() }).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.update, crate::state::Update::Ready { version: "0.2.0".into(), path })
        });
        // A later check must not take the restart button away.
        rec.events.try_send(Event::UpdateAvailable { version: "0.2.0".into() }).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(matches!(v.state.update, crate::state::Update::Ready { .. })));
    }

    #[gpui::test]
    fn u_and_f_keys_toggle_read_and_flag(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.simulate_keystrokes("down");
        view.read_with(cx, |v, _| assert!(v.state.selected().unwrap().flags.seen));
        cx.simulate_keystrokes("u");
        view.read_with(cx, |v, _| assert!(!v.state.selected().unwrap().flags.seen));
        cx.simulate_keystrokes("f");
        view.read_with(cx, |v, _| assert!(v.state.selected().unwrap().flags.flagged));
        let button = center(cx, "toggle-flag");
        cx.simulate_click(button, Modifiers::none());
        view.read_with(cx, |v, _| assert!(!v.state.selected().unwrap().flags.flagged));
    }

    #[gpui::test]
    fn uncached_message_is_downloaded_from_the_server(cx: &mut TestAppContext) {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        rustle_accounts::SecretStore::set(secrets.as_ref(), acc, rustle_accounts::SecretKind::Password, "pw").unwrap();
        let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
        let server = FakeBackend::new();
        server.add_folder("INBOX", Some(FolderRole::Inbox));
        server.deliver("INBOX", "From the server", "bob@example.be", 1_797_000_000);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let account = store.get_account(acc).unwrap();
        rt.block_on(rustle_engine::sync_account(&store, &server, creds.as_ref(), &account, &SyncOptions::default()))
            .unwrap();
        let pool = rustle_engine::SessionPool::new(store.clone(), Arc::new(server.clone()), creds);

        let (view, rec, cx) = open_with(cx, store);
        cx.simulate_keystrokes("down");
        assert!(cx.debug_bounds("body-loading").is_some());
        cx.executor().advance_clock(READ_DELAY);
        cx.run_until_parked();

        // Play the engine's part on this thread.
        for cmd in rec.take() {
            match cmd {
                Command::FetchBody(id) => {
                    rt.block_on(pool.fetch_body(id)).unwrap();
                    rec.events.try_send(Event::BodyReady { message: id }).unwrap();
                }
                Command::SetFlags { message, change } => {
                    let flags = rt.block_on(pool.set_flags(message, change)).unwrap();
                    rec.events.try_send(Event::FlagsUpdated { message, flags }).unwrap();
                }
                other => panic!("unexpected command {other:?}"),
            }
        }
        cx.run_until_parked();
        view.read_with(cx, |v, _| match &v.state.body {
            BodyView::Ready(_, b) => assert!(b.text.contains("Body of From the server"), "{:?}", b.text),
            other => panic!("{other:?}"),
        });
        assert!(cx.debug_bounds("body").is_some());
        assert_eq!(server.raw_fetch_count(), 1);
        assert!(server.flags("INBOX", 1).unwrap().seen);
        view.read_with(cx, |v, _| assert_eq!(v.state.total_unread(), 0));
    }

    /// Test report: browsing with the arrow keys marked every message read.
    #[gpui::test]
    fn messages_become_read_only_after_staying_open(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let unread = |v: &MailView, ix: usize| !v.state.messages[ix].flags.seen;
        // Rows 1 and 3 are unread (odd UIDs, newest first). Arrow past 1, stop on 3.
        cx.simulate_keystrokes("down down down down");
        cx.executor().advance_clock(READ_DELAY / 2);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(unread(v, 1) && unread(v, 3)));
        cx.executor().advance_clock(READ_DELAY);
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(unread(v, 1), "passed by quickly: still unread");
            assert!(!unread(v, 3), "stayed open: read");
        });
        let reads: Vec<_> = rec.take().into_iter().filter(|c| matches!(c, Command::SetFlags { .. })).collect();
        assert_eq!(reads.len(), 1);
    }

    #[gpui::test]
    fn failed_download_offers_retry(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("down");
        let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
        rec.take();
        rec.events.try_send(Event::BodyFailed { message: id, error: "offline".into() }).unwrap();
        cx.run_until_parked();
        let retry = center(cx, "retry-body");
        cx.simulate_click(retry, Modifiers::none());
        assert_eq!(rec.take(), vec![Command::FetchBody(id)]);
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2 KB");
        assert_eq!(human_size(3 * 1_048_576), "3.0 MB");
    }

    fn form_of(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<Entity<AccountForm>> {
        view.read_with(cx, |v, _| v.form.clone())
    }

    #[gpui::test]
    fn add_telenet_account_from_the_dialog(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let button = center(cx, "add-account");
        cx.simulate_click(button, Modifiers::none());
        assert!(form_of(&view, cx).is_some());
        cx.simulate_input("jeroen@telenet.be");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Jeroen");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("s3cret");
        cx.simulate_keystrokes("enter");
        let sent = rec.take();
        match &sent[..] {
            [Command::AddAccount { config, password }] => {
                assert_eq!(config.provider, Provider::Telenet);
                assert_eq!(config.display_name, "Jeroen");
                assert_eq!(password.as_ref().unwrap().expose(), "s3cret");
            }
            other => panic!("{other:?}"),
        }
        assert!(cx.debug_bounds("form-busy").is_some());
        rec.events.try_send(Event::AccountAdded { account: rustle_domain::AccountId(99) }).unwrap();
        cx.run_until_parked();
        assert!(form_of(&view, cx).is_none(), "dialog closes once the account is added");
    }

    #[gpui::test]
    fn add_gmail_with_an_app_password(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
        cx.run_until_parked();
        cx.simulate_input("me@gmail.com");
        assert!(cx.debug_bounds("gmail-app-password").is_some(), "Gmail tab offers the app-password choice");
        let choice = center(cx, "gmail-app-password");
        cx.simulate_click(choice, Modifiers::none());
        let field = form_of(&view, cx).unwrap().read_with(cx, |f, cx| f.first_field(cx));
        cx.update(|window, cx| window.focus(&field, cx));
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("abcd efgh ijkl mnop");
        cx.simulate_keystrokes("enter");
        match &rec.take()[..] {
            [Command::AddAccount { config, password }] => {
                assert_eq!(config.provider, Provider::Gmail);
                assert_eq!(config.auth, rustle_domain::AuthKind::Password);
                assert_eq!(config.imap.host, "imap.gmail.com");
                assert_eq!(password.as_ref().unwrap().expose(), "abcdefghijklmnop", "spaces are dropped");
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn typing_in_the_dialog_does_not_trigger_mail_shortcuts(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("down");
        let seen = view.read_with(cx, |v, _| v.state.selected().unwrap().flags.seen);
        rec.take();
        view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("u f j k");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.selected().unwrap().flags.seen, seen);
            assert_eq!(v.state.selected_message, Some(0));
        });
        assert!(rec.take().is_empty());
        let email = form_of(&view, cx).unwrap().read_with(cx, |f, cx| f.values(cx).email);
        assert_eq!(email, "ufjk");
    }

    #[gpui::test]
    fn failed_sign_in_shows_the_reason_and_keeps_the_dialog(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert!(cx.debug_bounds("form-error").is_some(), "empty form is refused locally");
        assert!(rec.take().is_empty());
        cx.simulate_input("me@gmail.com");
        let kind = form_of(&view, cx).unwrap().read_with(cx, |f, _| f.kind);
        assert_eq!(kind, crate::account_form::Kind::Gmail);
        cx.simulate_keystrokes("enter");
        assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
        rec.events.try_send(Event::AccountSetupFailed { account: None, error: "no OAuth client".into() }).unwrap();
        cx.run_until_parked();
        let form = form_of(&view, cx).expect("dialog stays open");
        form.read_with(cx, |f, _| {
            assert!(!f.busy);
            assert_eq!(f.error.as_deref(), Some("no OAuth client"));
        });
        cx.simulate_keystrokes("escape");
        assert!(form_of(&view, cx).is_none());
    }

    /// What Microsoft answers when the app registration only allows work accounts.
    const TENANT_ERROR: &str = "sign-in was refused: invalid_request AADSTS50020: User account 'x@outlook.com' from \
        identity provider 'live.com' does not exist in tenant 'Microsoft Services' and cannot access the application.";

    /// Jeroen got Microsoft's own tenant error and could not tell what to change.
    #[gpui::test]
    fn a_known_sign_in_error_is_shown_in_plain_words_with_the_raw_text_behind_details(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
        cx.run_until_parked();
        cx.simulate_input("me@outlook.com");
        cx.simulate_keystrokes("enter");
        assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
        rec.events.try_send(Event::AccountSetupFailed { account: None, error: TENANT_ERROR.into() }).unwrap();
        cx.run_until_parked();

        let form = form_of(&view, cx).expect("dialog stays open");
        form.read_with(cx, |f, _| {
            assert!(!f.busy);
            let shown = f.error.clone().unwrap();
            assert!(shown.contains("does not allow this kind of account"), "{shown}");
            assert!(!shown.contains("AADSTS") && !shown.contains("tenant"), "plain words only: {shown}");
            let steps = f.error_steps.join(" ");
            assert!(steps.contains("Supported account types") && steps.contains("entra.microsoft.com"), "{steps}");
            assert_eq!(f.error_details.as_deref(), Some(TENANT_ERROR), "the raw error is kept");
        });
        assert!(cx.debug_bounds("form-error").is_some() && cx.debug_bounds("form-error-steps").is_some());
        assert!(cx.debug_bounds("form-error-details").is_none(), "the raw text is hidden at first");
        let toggle = center(cx, "form-error-details-toggle");
        cx.simulate_click(toggle, Modifiers::none());
        assert!(cx.debug_bounds("form-error-details").is_some());
        let toggle = center(cx, "form-error-details-toggle");
        cx.simulate_click(toggle, Modifiers::none());
        assert!(cx.debug_bounds("form-error-details").is_none());

        // An error Rustle does not know is shown as it is, without made-up advice.
        cx.simulate_keystrokes("enter");
        rec.take();
        let odd = "local redirect listener: address in use";
        rec.events.try_send(Event::AccountSetupFailed { account: None, error: odd.into() }).unwrap();
        cx.run_until_parked();
        form.read_with(cx, |f, _| {
            assert_eq!(f.error.as_deref(), Some(odd));
            assert!(f.error_steps.is_empty() && f.error_details.is_none());
        });
        assert!(cx.debug_bounds("form-error-steps").is_none());
        assert!(cx.debug_bounds("form-error-details-toggle").is_none());

        // Typing in the form takes the old error away, steps and all.
        rec.events.try_send(Event::AccountSetupFailed { account: None, error: TENANT_ERROR.into() }).unwrap();
        cx.run_until_parked();
        form.update(cx, |f, cx| f.set_kind(crate::account_form::Kind::Gmail, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("form-error").is_none() && cx.debug_bounds("form-error-steps").is_none());
    }

    /// An error page in the browser never reaches Rustle: the dialog lists those pages,
    /// and the sign-in can be started again without waiting five minutes.
    #[gpui::test]
    fn the_dialog_lists_browser_errors_and_the_browser_can_be_opened_again(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("form-browser-help-toggle").is_none(), "not for a password account");
        cx.simulate_input("me@outlook.com");
        assert!(cx.debug_bounds("form-browser-error-0").is_none(), "closed at first");
        let toggle = center(cx, "form-browser-help-toggle");
        cx.simulate_click(toggle, Modifiers::none());
        assert!(cx.debug_bounds("form-browser-help").is_some() && cx.debug_bounds("form-browser-error-0").is_some());
        let form = form_of(&view, cx).unwrap();
        assert_eq!(form.read_with(cx, |f, _| f.browser_provider()), Some(Provider::Microsoft));

        // Waiting for the browser: Enter starts the sign-in again.
        cx.simulate_keystrokes("enter");
        assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
        assert!(form.read_with(cx, |f, _| f.busy));
        cx.simulate_keystrokes("enter");
        assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]), "the browser opens again");
        assert!(form.read_with(cx, |f, _| f.busy));

        // Gmail has its own list; with an app password there is no browser.
        form.update(cx, |f, cx| {
            f.busy = false;
            f.set_kind(crate::account_form::Kind::Gmail, cx)
        });
        cx.run_until_parked();
        assert_eq!(form.read_with(cx, |f, _| f.browser_provider()), Some(Provider::Gmail));
        assert!(cx.debug_bounds("form-browser-error-0").is_some());
        form.update(cx, |f, cx| f.set_app_password(true, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("form-browser-help-toggle").is_none());
        // A password login that is being checked cannot be sent twice.
        cx.simulate_input("x");
        form.update(cx, |f, _| f.busy = true);
        cx.simulate_keystrokes("enter");
        assert!(rec.take().is_empty());
    }

    #[gpui::test]
    fn account_dialog_signs_in_again_or_removes(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let id = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        let gear = cx.debug_bounds("account-settings-1").expect("account header drawn").center();
        cx.simulate_click(gear, Modifiers::none());
        cx.simulate_input("newpass");
        cx.simulate_keystrokes("enter");
        match &rec.take()[..] {
            [Command::SignIn { account, password: Some(p) }] => assert!(*account == id && p.expose() == "newpass"),
            other => panic!("{other:?}"),
        }
        view.update(cx, |v, cx| v.close_form(cx));
        cx.run_until_parked();
        cx.simulate_click(gear, Modifiers::none());
        let remove = center(cx, "form-remove");
        cx.simulate_click(remove, Modifiers::none());
        assert!(rec.take().is_empty(), "first click only asks to confirm");
        cx.simulate_click(remove, Modifiers::none());
        assert_eq!(rec.take(), vec![Command::RemoveAccount(id)]);
    }

    fn compose_of(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<Entity<ComposeView>> {
        view.read_with(cx, |v, _| v.compose.clone())
    }

    #[gpui::test]
    fn write_and_send_a_new_message(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let new = center(cx, "new-message");
        cx.simulate_click(new, Modifiers::none());
        assert!(compose_of(&view, cx).is_some());
        cx.simulate_input("anna@example.be");
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("Hi");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Hello");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("there, see you");
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.to, vec!["anna@example.be"]);
                assert_eq!(draft.subject, "Hi");
                assert_eq!(draft.body, "Hello\nthere, see you");
                assert_eq!(draft.replying_to, None);
            }
            other => panic!("{other:?}"),
        }
        let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
        cx.run_until_parked();
        assert!(compose_of(&view, cx).is_none(), "compose closes once the mail is in the outbox");
    }

    #[gpui::test]
    fn recipients_are_suggested_from_contacts_and_mail(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let acc = store.list_accounts().unwrap()[0].id;
        store.upsert_contact(acc, "card-1", "e", "Bart Peeters", &["bart@example.net".into()]).unwrap();
        let (view, rec, cx) = open_with(cx, store);
        cx.simulate_keystrokes("ctrl-n");
        let compose = compose_of(&view, cx).unwrap();
        cx.simulate_input("b");
        assert!(cx.debug_bounds("suggestions").is_none(), "one letter is not enough");
        cx.simulate_input("ar");
        assert!(cx.debug_bounds("suggestion-0").is_some());
        cx.simulate_keystrokes("enter");
        assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "Bart Peeters <bart@example.net>, ");
        assert!(cx.debug_bounds("suggestions").is_none());

        cx.simulate_input("ann");
        assert_eq!(compose.read_with(cx, |c, _| c.suggestions.len()), 1, "Anna, from received mail");
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("suggestions").is_none());
        assert!(compose_of(&view, cx).is_some(), "escape only closed the list");
        cx.simulate_input("a");
        let at = center(cx, "suggestion-0");
        cx.simulate_click(at, Modifiers::none());
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("Plans");
        cx.simulate_keystrokes("ctrl-enter");
        let state = compose.read_with(cx, |c, cx| (c.fields(cx), c.error.clone()));
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.to, vec!["Bart Peeters <bart@example.net>", "Anna <anna@example.be>"]);
                assert_eq!(draft.subject, "Plans");
            }
            other => panic!("{other:?} {state:?}"),
        }
    }

    /// Test report: compose had no way to attach a file.
    #[gpui::test]
    fn attached_files_go_out_with_the_message(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("plan.pdf"), dir.path().join("photo.jpg"));
        std::fs::write(&a, b"%PDF").unwrap();
        std::fs::write(&b, vec![0u8; 3000]).unwrap();
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let new = center(cx, "new-message");
        cx.simulate_click(new, Modifiers::none());
        cx.simulate_input("anna@example.be");
        let compose = compose_of(&view, cx).unwrap();
        compose.update(cx, |c, cx| c.add_files([a.clone(), b.clone(), a.clone(), dir.path().to_path_buf()], cx));
        cx.run_until_parked();
        assert_eq!(compose.read_with(cx, |c, _| c.files()), [a.clone(), b.clone()], "no doubles, no folders");
        assert!(cx.debug_bounds("compose-file-1").is_some(), "chips are shown");
        assert!(cx.debug_bounds("compose-attach").is_some(), "attach button is shown");
        let remove = center(cx, "compose-remove-file-1");
        cx.simulate_click(remove, Modifiers::none());
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => assert_eq!(draft.files, [a]),
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn typing_in_compose_does_not_trigger_mail_shortcuts(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("down");
        rec.take();
        let before = view.read_with(cx, |v, _| (v.state.selected_message, v.state.selected().unwrap().flags));
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input("ufjk");
        cx.simulate_keystrokes("tab tab tab");
        cx.simulate_input("ufjk");
        let after = view.read_with(cx, |v, _| (v.state.selected_message, v.state.selected().unwrap().flags));
        assert_eq!(before, after);
        assert!(rec.take().is_empty());
        let (to, _, _, body) = compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.fields(cx));
        assert_eq!((to.as_str(), body.as_str()), ("ufjk", "ufjk"));
    }

    #[gpui::test]
    fn reply_quotes_and_threads(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
        cx.simulate_keystrokes("down");
        rec.take();
        cx.simulate_keystrokes("ctrl-r");
        let compose = compose_of(&view, cx).expect("reply opened");
        let (to, _, subject, body) = compose.read_with(cx, |c, cx| c.fields(cx));
        assert_eq!(to, "Anna <anna@example.be>");
        assert_eq!(subject, "Re: Subject 30");
        assert!(body.contains("> See attached."), "{body}");
        cx.simulate_input("Thanks!");
        let body = compose.read_with(cx, |c, cx| c.fields(cx).3);
        assert!(body.starts_with("Thanks!\n\nOn "), "cursor starts above the quote: {body:?}");
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => assert_eq!(draft.replying_to, Some(id)),
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn forward_sends_attachments_along(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
        cx.simulate_keystrokes("down");
        rec.take();
        let fwd = center(cx, "forward");
        cx.simulate_click(fwd, Modifiers::none());
        cx.simulate_input("bookkeeper@example.be");
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.subject, "Fwd: Subject 30");
                assert_eq!(draft.attachments_from, Some(id));
                assert!(draft.body.contains("Forwarded message"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn failed_send_keeps_the_message_and_discard_asks_first(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_keystrokes("ctrl-enter");
        assert!(cx.debug_bounds("compose-error").is_some(), "no recipient is caught locally");
        assert!(rec.take().is_empty());
        cx.simulate_input("anna@example.be");
        cx.simulate_keystrokes("ctrl-enter");
        assert_eq!(rec.take().len(), 1);
        let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        let kept = rustle_engine::Kept::No;
        rec.events.try_send(Event::SendFailed { account, error: "smtp said no".into(), kept }).unwrap();
        cx.run_until_parked();
        let compose = compose_of(&view, cx).expect("still open");
        compose.read_with(cx, |c, _| {
            assert!(!c.busy);
            assert_eq!(c.error.as_deref(), Some("smtp said no"));
        });
        // The Discard button asks first, because there is text to lose.
        let discard = center(cx, "compose-discard");
        cx.simulate_click(discard, Modifiers::none());
        assert!(compose_of(&view, cx).is_some(), "the first click only asks");
        cx.simulate_click(discard, Modifiers::none());
        assert!(compose_of(&view, cx).is_none());
        view.read_with(cx, |v, _| assert!(v.state.store().list_drafts().unwrap().is_empty(), "nothing stays behind"));
    }

    fn double_click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = center(cx, selector);
        cx.simulate_click(at, Modifiers::none());
        cx.simulate_event(gpui::MouseDownEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        cx.run_until_parked();
    }

    /// The one-mail windows of the main window: each mail's id, its view, and a context to click and type in it.
    fn own_windows(
        view: &Entity<MailView>,
        cx: &mut VisualTestContext,
    ) -> Vec<(MessageId, Entity<MailView>, VisualTestContext)> {
        let open = view.read_with(cx, |v, _| v.reader_windows());
        open.into_iter()
            .filter_map(|(id, window)| {
                let reader = cx.update(|_, cx| window.entity(cx)).ok()?;
                Some((id, reader, VisualTestContext::from_window(window.into(), cx)))
            })
            .collect()
    }

    /// Jeroen, Dec 2026: "We should also be able to pop out mails separately by double clicking on them."
    #[gpui::test]
    fn a_double_click_opens_the_mail_in_its_own_window(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
        view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
        assert_eq!(cx.windows().len(), 1);
        // One click only shows the mail in the reading pane, as before.
        click(cx, "message-0");
        assert_eq!(cx.windows().len(), 1);
        assert!(own_windows(&view, cx).is_empty());

        double_click(cx, "message-0");
        assert_eq!(cx.windows().len(), 2, "the mail has a window of its own");
        let mut windows = own_windows(&view, cx);
        let (id, reader, own) = &mut windows[0];
        assert_eq!(*id, first);
        reader.read_with(own, |r, _| {
            assert_eq!(r.state.messages.len(), 1, "only this mail");
            assert_eq!(r.state.selected().unwrap().id, first);
            assert!(matches!(&r.state.body, BodyView::Ready(i, b) if *i == first && b.text.contains("See attached.")));
        });
        assert_eq!(drawn(own, &["reader", "reading", "reply", "delete"]), vec!["reader", "reading", "reply", "delete"]);
        assert!(
            drawn(own, &["sidebar", "message-0", "screen-calendar", "new-message"]).is_empty(),
            "no lists, no tabs"
        );

        // The main window is free to go to another mail; the own window keeps its mail.
        cx.simulate_keystrokes("down");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().id, second));
        reader.read_with(own, |r, _| assert_eq!(r.state.selected().unwrap().id, first));

        // Ctrl+double-click is choosing rows, not opening: the mail that stays chosen gets no window.
        let row = center(cx, "message-3");
        cx.simulate_click(row, Modifiers::control());
        cx.simulate_event(gpui::MouseDownEvent {
            position: row,
            modifiers: Modifiers::control(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: row,
            modifiers: Modifiers::control(),
            button: MouseButton::Left,
            click_count: 2,
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        cx.simulate_keystrokes("escape");

        // The same mail again: no second window for it.
        double_click(cx, "message-0");
        assert_eq!(cx.windows().len(), 2);
        // The right-click menu has it too. This mail is not downloaded yet: the own window asks
        // for it, and the answer reaches it through the main window.
        rec.take();
        right_click(cx, "message-1");
        click(cx, "menu-open-window");
        assert_eq!(cx.windows().len(), 3);
        let mut windows = own_windows(&view, cx);
        let (id, reader, own) = &mut windows[1];
        assert_eq!(*id, second);
        assert!(rec.take().contains(&Command::FetchBody(second)));
        reader.read_with(own, |r, _| assert_eq!(r.state.body, BodyView::Loading(second)));
        view.read_with(cx, |v, _| v.state.store().save_body(second, RAW_WITH_ATTACHMENT).unwrap());
        rec.events.try_send(Event::BodyReady { message: second }).unwrap();
        cx.run_until_parked();
        reader.read_with(own, |r, _| assert!(matches!(&r.state.body, BodyView::Ready(i, _) if *i == second)));
        view.read_with(cx, |v, _| assert!(matches!(&v.state.body, BodyView::Ready(i, _) if *i == second)));
    }

    #[gpui::test]
    fn delete_in_the_own_window_closes_it_and_the_mail_leaves_the_list(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
        double_click(cx, "message-0");
        rec.take();
        let mut windows = own_windows(&view, cx);
        let (_, _, own) = &mut windows[0];
        own.simulate_keystrokes("delete");
        own.run_until_parked();
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
        assert_eq!(cx.windows().len(), 1, "the window of a deleted mail closes");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 29, "the row is gone from the list at once");
            assert_eq!(v.state.selected().unwrap().id, second, "the next mail is selected");
            assert!(v.state.messages.iter().all(|m| m.id != first));
        });

        // Move does the same, from the own window's button.
        double_click(cx, "message-0");
        let mut windows = own_windows(&view, cx);
        let (id, _, own) = windows.last_mut().unwrap();
        assert_eq!(*id, second);
        let archive = view
            .read_with(cx, |v, _| v.state.accounts[0].folders.iter().find(|f| f.path == "Archive/2026").unwrap().id);
        click(own, "move");
        click(own, "move-to-Archive/2026");
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![second], to: archive }]);
        assert_eq!(cx.windows().len(), 1);
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 28));
    }

    #[gpui::test]
    fn a_mail_deleted_in_the_main_window_closes_its_own_window(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        let first = view.read_with(cx, |v, _| v.state.messages[0].id);
        double_click(cx, "message-0");
        assert_eq!(cx.windows().len(), 2);
        cx.simulate_keystrokes("delete");
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
        // The engine does the work and says so; until then the window stays.
        assert_eq!(cx.windows().len(), 2);
        let (account, place) = view.read_with(cx, |v, _| {
            let place = v.state.store().message_location(first).unwrap();
            v.state.store().delete_uids(place.folder, &[place.uid]).unwrap();
            (v.state.accounts[0].account.id, place)
        });
        assert_eq!(place.account, account);
        rec.events.try_send(Event::Relocated { account, count: 1 }).unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "its mail is gone, so the window closes");
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 29));
    }

    #[gpui::test]
    fn reply_and_flags_work_in_the_own_window_and_escape_closes_it(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        let first = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
        double_click(cx, "message-0");
        let mut windows = own_windows(&view, cx);
        let (_, reader, own) = &mut windows[0];
        rec.take();

        // A flag set in the own window shows in the list of the main window, through the engine's answer.
        own.simulate_keystrokes("f");
        assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlags { message, change }
            if *message == first && change.flagged == Some(true))));
        let flags = Flags { seen: true, flagged: true, ..Default::default() };
        rec.events.try_send(Event::FlagsUpdated { message: first, flags }).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.state.messages[0].flags.flagged));
        reader.read_with(own, |r, _| assert!(r.state.selected().unwrap().flags.flagged));

        // Reply is written in the own window; the main window stays as it is.
        own.simulate_keystrokes("ctrl-r");
        let compose = compose_of(reader, own).expect("reply opened in the own window");
        assert!(compose_of(&view, cx).is_none());
        own.simulate_input("Thanks!");
        own.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.replying_to, Some(first));
                assert!(draft.body.starts_with("Thanks!"));
            }
            other => panic!("{other:?}"),
        }
        assert!(compose.read_with(own, |c, _| c.busy));
        let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
        cx.run_until_parked();
        assert!(compose_of(reader, own).is_none(), "sent: the mail is shown again");
        assert_eq!(cx.windows().len(), 2);

        own.simulate_keystrokes("escape");
        own.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "Esc closes the own window");
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30, "the mail itself stays"));
    }

    #[gpui::test]
    fn own_windows_follow_the_settings_and_close_with_the_main_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let layout = dir.path().join("layout.json");
        let (view, _rec, cx) = open_with_layout(cx, store_with_mail_and_trash(), LayoutFile(Some(layout.clone())));
        double_click(cx, "message-0");
        double_click(cx, "message-2");
        assert_eq!(cx.windows().len(), 3);
        let mut windows = own_windows(&view, cx);
        view.update(cx, |v, cx| {
            let mut s = v.settings.clone();
            s.text_size = crate::settings::TextSize::Large;
            s.ask_before_web_pictures = false;
            v.apply_settings(s, cx);
        });
        cx.run_until_parked();
        for (_, reader, own) in &mut windows {
            reader.read_with(own, |r, _| {
                assert_eq!(r.settings.text_size, crate::settings::TextSize::Large);
                assert!(!r.state.ask_before_web_pictures);
            });
        }
        // An own window never writes the layout file: only the main window does.
        let (_, reader, own) = &mut windows[0];
        own.simulate_resize(gpui::size(px(640.), px(480.)));
        reader.read_with(own, |r, _| assert!(r.layout_file.0.is_none()));

        // Closed with its X, the mail can be opened again.
        own.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        double_click(cx, "message-0");
        assert_eq!(cx.windows().len(), 3);
        assert_eq!(own_windows(&view, cx).len(), 2, "the closed window is forgotten");

        view.update(cx, |v, cx| v.close_readers(cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "they close together with the main window");
    }

    /// A delete waits for a possible undo before it goes to the engine: let that time pass.
    fn undo_time_passes(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(UNDO_TIME + Duration::from_millis(50));
        cx.run_until_parked();
    }

    fn moves_and_deletes(rec: &crate::link::Recorder) -> Vec<Command> {
        rec.take().into_iter().filter(|c| matches!(c, Command::Move { .. } | Command::Delete(_))).collect()
    }

    /// Test report: in a small window the reading pane vanished, buttons were cut
    /// off, and the date column didn't line up because rows weren't full width.
    #[gpui::test]
    fn small_window_keeps_reading_pane_buttons_and_dates_visible(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_resize(gpui::size(px(820.), px(600.)));
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        let list_w = view.read_with(cx, |v, _| v.fitted.1);
        let reading = cx.debug_bounds("reading").expect("reading pane drawn");
        assert!(f32::from(reading.size.width) >= crate::layout::MIN_READING - 1.0, "{reading:?}");
        assert!(f32::from(reading.right()) <= 821.0);
        for ix in [0, 1] {
            let row = cx.debug_bounds(Box::leak(format!("message-{ix}").into_boxed_str())).expect("row drawn");
            let date = cx.debug_bounds(Box::leak(format!("date-{ix}").into_boxed_str())).expect("date drawn");
            assert!((f32::from(row.size.width) - list_w).abs() < 1.0, "row is as wide as the list");
            assert!(date.right() <= row.right(), "date fits in the row");
        }
        let d0 = cx.debug_bounds("date-0").unwrap();
        let d1 = cx.debug_bounds("date-1").unwrap();
        assert_eq!(d0.right(), d1.right(), "dates line up in one column");
        let actions = cx.debug_bounds("message-actions").expect("actions drawn");
        let delete = cx.debug_bounds("delete").expect("delete drawn");
        assert!(delete.right() <= actions.right() && delete.right() <= reading.right(), "delete button not cut off");
    }

    #[gpui::test]
    fn delete_key_and_button_remove_the_message(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        cx.simulate_keystrokes("down");
        let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
        cx.simulate_keystrokes("delete");
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 29);
            assert_eq!(v.state.selected().unwrap().id, second, "next message is selected");
        });
        let button = center(cx, "delete");
        cx.simulate_click(button, Modifiers::none());
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![second])]);
        cx.simulate_keystrokes("ctrl-d");
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec).len(), 1);
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 27));
    }

    #[gpui::test]
    fn move_menu_moves_to_the_chosen_folder(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("down m");
        view.read_with(cx, |v, _| assert!(v.move_menu));
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert!(!v.move_menu));
        let button = center(cx, "move");
        cx.simulate_click(button, Modifiers::none());
        let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
        let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
        let target = center(cx, "move-to-Archive/2026");
        cx.simulate_click(target, Modifiers::none());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: archive }]);
        view.read_with(cx, |v, _| {
            assert!(!v.move_menu);
            assert_eq!(v.state.messages.len(), 29);
        });
    }

    /// Review finding: only one message could be selected at a time.
    #[gpui::test]
    fn several_messages_can_be_selected_and_handled_together(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        let first = center(cx, "message-0");
        let third = center(cx, "message-2");
        let fifth = center(cx, "message-4");
        cx.simulate_click(first, Modifiers::none());
        cx.simulate_click(third, Modifiers::control());
        view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 2));
        cx.simulate_click(fifth, Modifiers::shift());
        view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 3, "rows 3 to 5"));
        assert!(cx.debug_bounds("selection-count").is_some(), "the reading pane says how many are selected");
        assert!(cx.debug_bounds("reply").is_none(), "no reply for several messages");

        // Mark all three read with the button, then delete them with the key.
        rec.take();
        let chosen = view.read_with(cx, |v, _| v.state.selection());
        let button = center(cx, "toggle-read");
        cx.simulate_click(button, Modifiers::none());
        assert!(rec.take().iter().any(|c| matches!(c, Command::SetFlagsMany { messages, change }
            if *messages == chosen && change.seen == Some(true))));
        cx.simulate_keystrokes("delete");
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(chosen)]);
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 27);
            assert_eq!(v.state.selection_len(), 1);
        });
    }

    #[gpui::test]
    fn keyboard_selects_ranges_and_everything(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("down shift-down shift-down");
        view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 3));
        cx.simulate_keystrokes("shift-up");
        view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 2));
        cx.simulate_keystrokes("ctrl-a");
        view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 30));
        // Ctrl+R does nothing while several are selected.
        cx.simulate_keystrokes("ctrl-r");
        assert!(compose_of(&view, cx).is_none());
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert_eq!(v.state.selection_len(), 1));

        // Move a range with the move list.
        cx.simulate_keystrokes("shift-down m");
        let chosen = view.read_with(cx, |v, _| v.state.selection());
        assert_eq!(chosen.len(), 2);
        let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
        let target = center(cx, "move-to-Archive/2026");
        cx.simulate_click(target, Modifiers::none());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: chosen, to: archive }]);
    }

    #[gpui::test]
    fn the_list_header_marks_all_read_and_empties_trash(cx: &mut TestAppContext) {
        let store = store_with_mail_and_trash();
        let acc = store.list_accounts().unwrap()[0].id;
        let folders = store.list_folders(acc).unwrap();
        let inbox = folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
        let trash = folders.iter().find(|f| f.role == Some(FolderRole::Trash)).unwrap().id;
        store.upsert_messages(trash, &store_headers(3)).unwrap();
        let (view, rec, cx) = open_with(cx, store);
        assert!(cx.debug_bounds("empty-folder").is_none(), "the Inbox can't be emptied");

        let button = center(cx, "mark-all-read");
        cx.simulate_click(button, Modifiers::none());
        assert!(rec.take().contains(&Command::MarkFolderRead(inbox)));
        view.read_with(cx, |v, _| assert_eq!(v.state.total_unread(), 0));
        assert!(cx.debug_bounds("mark-all-read").is_none(), "nothing unread left");

        view.update(cx, |v, cx| {
            v.state.select_folder(trash);
            cx.notify();
        });
        cx.run_until_parked();
        let empty = center(cx, "empty-folder");
        cx.simulate_click(empty, Modifiers::none());
        assert!(!rec.take().contains(&Command::EmptyFolder(trash)), "the first click only asks");
        cx.simulate_click(empty, Modifiers::none());
        assert!(rec.take().contains(&Command::EmptyFolder(trash)));
        view.read_with(cx, |v, _| assert!(v.state.messages.is_empty()));
    }

    #[gpui::test]
    fn dragging_one_of_several_selected_rows_moves_them_all(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let first = center(cx, "message-0");
        let second = center(cx, "message-1");
        cx.simulate_click(first, Modifiers::none());
        cx.simulate_click(second, Modifiers::control());
        let chosen = view.read_with(cx, |v, _| v.state.selection());
        let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
        let end = center(cx, "folder-Archive/2026");
        cx.simulate_mouse_down(second, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: chosen, to: archive }]);
    }

    #[gpui::test]
    fn dragging_a_message_onto_a_folder_moves_it(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let id = view.read_with(cx, |v, _| v.state.messages[1].id);
        let start = center(cx, "message-1");
        let end = center(cx, "folder-Archive/2026");
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(gpui::point(start.x + px(10.), start.y + px(4.)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        let archive = view.read_with(cx, |v, _| v.state.move_targets()[0].id);
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: archive }]);
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 29);
            assert!(v.state.messages.iter().all(|m| m.id != id));
        });
    }

    #[gpui::test]
    fn delete_key_while_typing_does_not_delete_mail(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("down ctrl-n");
        cx.run_until_parked();
        cx.simulate_input("abc");
        cx.simulate_keystrokes("left delete m");
        assert!(moves_and_deletes(&rec).is_empty());
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 30);
            assert!(!v.move_menu);
        });
    }

    fn search_text(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
        view.read_with(cx, |v, cx| v.search.read(cx).text().to_string())
    }

    /// Let the pause after typing pass, and the background search finish.
    fn search_settles(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(SEARCH_DELAY);
        cx.run_until_parked();
    }

    /// Review finding: every key press ran a search over all mail on the UI thread.
    #[gpui::test]
    fn search_waits_for_a_pause_in_typing(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        let shown = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| (v.state.search.clone(), v.state.messages.len()))
        };
        cx.simulate_keystrokes("ctrl-e");
        cx.simulate_input("Subject 2");
        cx.run_until_parked();
        assert_eq!(shown(&view, cx), (None, 30), "nothing searched while typing");
        cx.executor().advance_clock(SEARCH_DELAY * 2 / 3);
        cx.run_until_parked();
        assert_eq!(shown(&view, cx), (None, 30));

        // Another key starts the wait again; the half-typed word is never searched.
        cx.simulate_input("9");
        cx.executor().advance_clock(SEARCH_DELAY * 2 / 3);
        cx.run_until_parked();
        assert_eq!(shown(&view, cx), (None, 30));
        cx.executor().advance_clock(SEARCH_DELAY / 2);
        cx.run_until_parked();
        assert_eq!(shown(&view, cx), (Some("Subject 29".into()), 1));

        // Enter does not wait: it searches what is in the box right now.
        cx.simulate_keystrokes("backspace enter");
        assert_eq!(shown(&view, cx), (Some("Subject 2".into()), 11));
        search_settles(cx);
        assert_eq!(shown(&view, cx), (Some("Subject 2".into()), 11), "the late search does not undo it");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 29"));
    }

    #[gpui::test]
    fn typing_in_search_filters_all_mail(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("ctrl-e");
        cx.simulate_input("Subject 2");
        search_settles(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.search.as_deref(), Some("Subject 2"));
            // "2" matches word starts: 2, 20..29.
            assert_eq!(v.state.messages.len(), 11);
            assert!(v.state.messages.iter().all(|m| m.subject.starts_with("Subject 2")));
        });
        // Letter shortcuts are text while typing here.
        cx.simulate_input("j");
        assert_eq!(search_text(&view, cx), "Subject 2j");
        search_settles(cx);
        view.read_with(cx, |v, _| assert!(v.state.messages.is_empty()));
        cx.simulate_keystrokes("backspace enter");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 29"));
        cx.simulate_keystrokes("j");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected().unwrap().subject, "Subject 28"));
    }

    #[gpui::test]
    fn escape_or_picking_a_folder_ends_the_search(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("/");
        cx.simulate_input("Subject 7");
        search_settles(cx);
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 1));
        cx.simulate_keystrokes("escape");
        assert_eq!(search_text(&view, cx), "");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.search, None);
            assert_eq!(v.state.messages.len(), 30);
        });

        // Picking a folder while a search is still waiting drops that search.
        cx.simulate_keystrokes("ctrl-e");
        cx.simulate_input("Subject 7");
        let inbox = center(cx, "folder-INBOX");
        cx.simulate_click(inbox, Modifiers::none());
        assert_eq!(search_text(&view, cx), "");
        search_settles(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.search, None);
            assert_eq!(v.state.messages.len(), 30);
        });
    }

    /// First real test: Jeroen deletes fast and often. A delete waits five seconds before
    /// it goes to the mail server; Undo in that time brings the mail back.
    #[gpui::test]
    fn a_delete_can_be_undone_for_a_few_seconds_with_ctrl_z_or_the_button(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        cx.simulate_keystrokes("down");
        let (first, second, third) =
            view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id, v.state.messages[2].id));
        rec.take();
        assert!(cx.debug_bounds("undo-delete").is_none());

        // Delete, then Ctrl+Z: the mail is back and selected, and the engine never heard of it.
        cx.simulate_keystrokes("delete");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 29, "out of the list at once");
            assert_eq!(v.state.status, Status::Ok("Deleted 1 message".into()));
        });
        assert!(cx.debug_bounds("undo-delete").is_some(), "the status bar offers Undo");
        // A sync that reloads the list meanwhile does not bring it back.
        view.update(cx, |v, _| v.state.reload());
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 29));
        cx.simulate_keystrokes("ctrl-z");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 30);
            assert_eq!(v.state.selected().unwrap().id, first);
            assert_eq!(v.state.status, Status::Ok("1 message is back".into()));
        });
        assert!(cx.debug_bounds("undo-delete").is_none());
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![], "an undone delete never reaches the mail server");

        // The button does the same.
        cx.simulate_keystrokes("delete");
        click(cx, "undo-delete");
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30));
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![]);

        // Two deletes in a row: the first goes out when the second starts; only the second can be undone.
        cx.simulate_keystrokes("delete");
        assert_eq!(moves_and_deletes(&rec), vec![], "still waiting");
        cx.simulate_keystrokes("delete");
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
        cx.simulate_keystrokes("ctrl-z");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.messages.len(), 29, "the second is back, the first stays gone");
            assert_eq!(v.state.messages[0].id, second);
            assert_eq!(v.state.messages[1].id, third);
        });

        // Not undone in time: it goes out, and Ctrl+Z does nothing any more.
        cx.simulate_keystrokes("delete");
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![second])]);
        assert!(cx.debug_bounds("undo-delete").is_none());
        cx.simulate_keystrokes("ctrl-z");
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 28));
    }

    /// Jeroen asked for the keys he knows from Gmail: j/k were there; r, e and c are new.
    #[gpui::test]
    fn gmail_style_letters_reply_archive_and_start_a_new_mail_but_not_while_typing(cx: &mut TestAppContext) {
        let (store, _, _, _) = store_with_archive_and_junk();
        let (view, rec, cx) = open_with(cx, store);
        cx.simulate_keystrokes("down");
        let first = view.read_with(cx, |v, _| v.state.messages[0].id);
        rec.take();

        cx.simulate_keystrokes("r");
        assert!(view.read_with(cx, |v, _| v.compose.is_some()), "r opens a reply");
        // In the reply, the same letters are just text.
        cx.simulate_keystrokes("e c r");
        assert!(view.read_with(cx, |v, _| v.compose.is_some()));
        assert_eq!(moves_and_deletes(&rec), vec![], "typing e in a reply archives nothing");
        view.update(cx, |v, cx| v.close_compose(cx));
        cx.run_until_parked();

        cx.simulate_keystrokes("c");
        assert!(view.read_with(cx, |v, _| v.compose.is_some()), "c starts a new mail");
        view.update(cx, |v, cx| v.close_compose(cx));
        cx.run_until_parked();

        cx.simulate_keystrokes("e");
        let moved = moves_and_deletes(&rec);
        assert!(matches!(&moved[..], [Command::Move { messages, .. }] if messages == &vec![first]), "{moved:?}");
    }

    #[gpui::test]
    fn a_delete_that_waits_for_an_undo_is_sent_when_the_window_closes(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        cx.simulate_keystrokes("down");
        let first = view.read_with(cx, |v, _| v.state.messages[0].id);
        rec.take();
        cx.simulate_keystrokes("delete");
        assert_eq!(moves_and_deletes(&rec), vec![]);
        view.update(cx, |v, _| v.send_held_delete());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Delete(vec![first])]);
        undo_time_passes(cx);
        assert_eq!(moves_and_deletes(&rec), vec![], "and it is not sent a second time");
    }

    #[gpui::test]
    fn search_results_can_be_deleted(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail_and_trash());
        cx.simulate_keystrokes("ctrl-e");
        cx.simulate_input("Subject 30");
        cx.simulate_keystrokes("enter delete");
        undo_time_passes(cx);
        assert!(matches!(moves_and_deletes(&rec)[..], [Command::Delete(_)]));
        view.read_with(cx, |v, _| assert!(v.state.messages.is_empty()));
    }

    const HTML_WITH_PICTURE: &str = "From: Shop <news@shop.example>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"R\"\r\n\r\n--R\r\nContent-Type: text/html\r\n\r\n<h1>Sale</h1><p>Mail <a href=\"mailto:help@shop.example\">us</a></p><img src=\"cid:logo@shop\" alt=\"Logo\"><blockquote>Old text</blockquote>\r\n--R\r\nContent-Type: image/png\r\nContent-ID: <logo@shop>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC\r\n--R--\r\n";

    #[gpui::test]
    fn html_mail_shows_pictures_and_mail_links_open_compose(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, HTML_WITH_PICTURE.as_bytes()).unwrap());
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(v.state.pictures.contains_key("cid:logo@shop"));
            assert!(v.pictures.contains_key("cid:logo@shop"), "decoded for drawing");
            let BodyView::Ready(_, b) = &v.state.body else { panic!() };
            assert!(b.lines.iter().any(|l| l.quote == 1 && l.text() == "Old text"), "{:#?}", b.lines);
        });
        let pic = cx
            .debug_bounds("picture-4")
            .or_else(|| cx.debug_bounds("picture-3"))
            .or_else(|| cx.debug_bounds("picture-5"));
        let pic = pic.expect("picture drawn");
        assert_eq!(pic.size.height, px(28.), "20px picture plus its spacing");
        assert!(!rec.take().iter().any(|c| matches!(c, Command::FetchImages { .. })), "nothing from the web here");

        view.update(cx, |v, cx| v.open_link("mailto:help@shop.example?subject=Hi", cx));
        cx.run_until_parked();
        let compose = compose_of(&view, cx).expect("compose opened");
        let to = compose.read_with(cx, |c, cx| c.to_text(cx));
        assert_eq!(to, "help@shop.example");
    }

    /// Open the first message with a stored body and return its id.
    fn open_first_with_body(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, raw: &[u8]) -> MessageId {
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, raw).unwrap());
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        cx.run_until_parked();
        id
    }

    /// A point just inside the letter at `offset` of a body line.
    fn letter(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, line: usize, offset: usize) -> Point<Pixels> {
        view.read_with(cx, |v, _| {
            let layouts = v.body_layouts.borrow();
            let (_, layout) = layouts.iter().find(|(l, _)| *l == line).expect("line drawn");
            let p = layout.position_for_index(offset).expect("offset in line");
            gpui::point(p.x + px(1.), p.y + px(6.))
        })
    }

    fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
    }

    #[gpui::test]
    fn dragging_over_text_marks_it_and_ctrl_c_copies_it(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        // Lines: "Hello Jeroen,", an empty one, "See attached."
        let from = letter(&view, cx, 0, 6);
        let to = letter(&view, cx, 2, 3);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen,\n\nSee".to_string()));

        // Moving the mouse with the button up changes nothing.
        let elsewhere = letter(&view, cx, 2, 9);
        cx.simulate_mouse_move(elsewhere, None, Modifiers::none());
        cx.simulate_keystrokes("ctrl-c");
        assert_eq!(clipboard(cx).as_deref(), Some("Jeroen,\n\nSee"));
        view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Copied the marked text".into())));

        // Shift+click moves the end of the marking.
        cx.simulate_click(elsewhere, Modifiers::shift());
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen,\n\nSee attac".to_string()));

        // Esc drops the marking but keeps the message open.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert_eq!(v.marked_text(), None);
            assert!(matches!(v.state.body, BodyView::Ready(..)));
        });
    }

    /// A long HTML mail: paragraphs with empty lines between, some headings and quotes.
    fn long_mail(paragraphs: usize) -> Vec<u8> {
        let mut html = String::new();
        for n in 0..paragraphs {
            if n % 50 == 10 {
                html.push_str(&format!("<h2>Part {n}</h2>"));
            }
            if n % 70 == 20 {
                html.push_str("<blockquote>Quoted words that someone wrote before.</blockquote>");
            }
            html.push_str(&format!(
                "<p>Paragraph {n} has some words in it, enough of them that a narrow window has to wrap this line more than once.</p>"
            ));
        }
        format!(
            "From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body>{html}</body></html>\r\n"
        )
        .into_bytes()
    }

    /// The numbers of the text lines the last frame drew.
    fn drawn_lines(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> Vec<usize> {
        view.read_with(cx, |v, _| v.body_layouts.borrow().iter().map(|(line, _)| *line).collect())
    }

    /// Draw the window once more, like any mouse move or key press would.
    fn redraw(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    /// Let a frame that the view asked for itself happen.
    fn next_frame(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
    }

    fn scroll_reading(cx: &mut VisualTestContext, down: f32) {
        let position = center(cx, "reading");
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-down))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    fn text_line_count(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> (usize, usize) {
        view.read_with(cx, |v, _| {
            let BodyView::Ready(_, body) = &v.state.body else { panic!("no message open") };
            let last_text = body.lines.iter().rposition(|l| !l.is_blank() && l.image.is_none()).unwrap();
            (body.lines.iter().filter(|l| !l.is_blank() && l.image.is_none()).count(), last_text)
        })
    }

    /// Review finding: a long mail laid out every line for every frame.
    #[gpui::test]
    fn a_long_mail_draws_only_the_lines_near_the_screen(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_resize(gpui::size(px(1200.), px(700.)));
        open_first_with_body(&view, cx, &long_mail(600));
        let (text_lines, last) = text_line_count(&view, cx);
        assert!(text_lines > 600);
        // The first frame draws everything, to learn how tall each line is.
        assert_eq!(drawn_lines(&view, cx).len(), text_lines);
        let whole = height(cx, "body-text");

        // From then on only the lines near the screen; the text stays as tall as it was.
        redraw(&view, cx);
        let near_top = drawn_lines(&view, cx);
        assert!(near_top.len() < text_lines / 5, "{} of {text_lines} lines drawn", near_top.len());
        assert_eq!(near_top[0], 0);
        assert!(near_top.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(height(cx, "body-text"), whole);

        // Scrolling a screen further: the lines there are drawn in the same frame.
        scroll_reading(cx, 5000.);
        let middle = drawn_lines(&view, cx);
        assert!(middle.len() < text_lines / 5 && middle[0] > 0 && *middle.last().unwrap() < last);
        let screen = cx.debug_bounds("reading").unwrap();
        let on_screen = view.read_with(cx, |v, _| {
            let layouts = v.body_layouts.borrow();
            let tops: Vec<f32> = layouts.iter().map(|(_, l)| f32::from(l.bounds().top())).collect();
            // There is drawn text above the screen, below it, and no hole between.
            (tops[0] < f32::from(screen.top()), *tops.last().unwrap() > f32::from(screen.bottom()))
        });
        assert_eq!(on_screen, (true, true), "the screen is covered with a margin on both sides");
        assert_eq!(height(cx, "body-text"), whole);

        // All the way down: the last line is drawn and sits inside the pane.
        scroll_reading(cx, 1_000_000.);
        let end = drawn_lines(&view, cx);
        assert_eq!(*end.last().unwrap(), last);
        assert!(end[0] > middle[0]);
        let last_bottom =
            view.read_with(cx, |v, _| f32::from(v.body_layouts.borrow().last().unwrap().1.bounds().bottom()));
        assert!(last_bottom <= f32::from(screen.bottom()) && last_bottom > f32::from(screen.top()), "{last_bottom}");
        assert_eq!(height(cx, "body-text"), whole);

        // The switch for trouble draws everything again, at the same height.
        view.update(cx, |v, cx| {
            v.draw_all_lines = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(drawn_lines(&view, cx).len(), text_lines);
        assert_eq!(height(cx, "body-text"), whole);
    }

    #[gpui::test]
    fn a_short_mail_always_draws_every_line(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        open_first_with_body(&view, cx, &long_mail(40));
        let (text_lines, _) = text_line_count(&view, cx);
        for _ in 0..3 {
            redraw(&view, cx);
            assert_eq!(drawn_lines(&view, cx).len(), text_lines);
        }
    }

    /// The heights of hidden lines come from an earlier frame. When the lines wrap
    /// differently (narrower window, larger text) they must be measured again.
    #[gpui::test]
    fn a_long_mail_is_measured_again_when_the_width_or_text_size_changes(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_resize(gpui::size(px(1500.), px(700.)));
        open_first_with_body(&view, cx, &long_mail(600));
        let (text_lines, _) = text_line_count(&view, cx);
        redraw(&view, cx);
        scroll_reading(cx, 4000.);
        let wide = height(cx, "body-text");
        assert!(drawn_lines(&view, cx).len() < text_lines / 5);

        // What the whole text measures when every line is drawn, to compare with.
        let whole_height = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
            view.update(cx, |v, cx| {
                v.draw_all_lines = true;
                cx.notify();
            });
            cx.run_until_parked();
            let whole = height(cx, "body-text");
            view.update(cx, |v, cx| {
                v.draw_all_lines = false;
                v.line_window.borrow_mut().forget();
                cx.notify();
            });
            cx.run_until_parked();
            redraw(view, cx);
            whole
        };

        cx.simulate_resize(gpui::size(px(830.), px(700.)));
        cx.run_until_parked();
        next_frame(cx);
        let narrow = height(cx, "body-text");
        assert!(narrow > wide * 1.2, "lines wrap in the narrow window: {wide} -> {narrow}");
        redraw(&view, cx);
        assert!(drawn_lines(&view, cx).len() < text_lines / 5, "and after measuring, only nearby lines again");
        assert_eq!(height(cx, "body-text"), narrow);
        assert_eq!(whole_height(&view, cx), narrow);

        // Larger text: every line is taller.
        view.update(cx, |v, cx| {
            let mut s = v.settings.clone();
            s.text_size = crate::settings::TextSize::ExtraLarge;
            v.apply_settings(s, cx);
        });
        cx.run_until_parked();
        next_frame(cx);
        let large = height(cx, "body-text");
        assert!(large > narrow * 1.1, "{narrow} -> {large}");
        redraw(&view, cx);
        assert_eq!(height(cx, "body-text"), large);
        assert_eq!(whole_height(&view, cx), large);
    }

    /// Found while building the above: the reading pane kept its scroll position, so
    /// the next message opened somewhere in the middle.
    #[gpui::test]
    fn another_message_starts_at_its_top(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_resize(gpui::size(px(1200.), px(700.)));
        let second = view.read_with(cx, |v, _| v.state.messages[1].id);
        view.read_with(cx, |v, _| v.state.store().save_body(second, &long_mail(300)).unwrap());
        open_first_with_body(&view, cx, &long_mail(300));
        scroll_reading(cx, 3000.);
        let scrolled = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| f32::from(v.reading_scroll.offset().y))
        };
        assert_eq!(scrolled(&view, cx), -3000.);
        // The same message stays where it is when the window is drawn again.
        redraw(&view, cx);
        assert_eq!(scrolled(&view, cx), -3000.);

        cx.simulate_keystrokes("j");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(matches!(&v.state.body, BodyView::Ready(id, _) if *id == second)));
        assert_eq!(scrolled(&view, cx), 0.);
        assert_eq!(drawn_lines(&view, cx)[0], 0);
        let (reading, text) = (cx.debug_bounds("reading").unwrap(), cx.debug_bounds("body-text").unwrap());
        assert!(text.top() > reading.top(), "the text starts below the header, inside the pane");
    }

    /// Marking text uses the lines that are drawn: it must find the right line when
    /// most of the message is left out.
    #[gpui::test]
    fn text_can_be_marked_far_down_a_long_mail(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_resize(gpui::size(px(1200.), px(700.)));
        open_first_with_body(&view, cx, &long_mail(600));
        redraw(&view, cx);
        scroll_reading(cx, 9000.);
        let screen = cx.debug_bounds("reading").unwrap();
        // A line in the middle of the screen.
        let line = view.read_with(cx, |v, _| {
            let layouts = v.body_layouts.borrow();
            layouts.iter().find(|(_, l)| l.bounds().top() > screen.center().y).map(|(line, _)| *line).unwrap()
        });
        let expected = view.read_with(cx, |v, _| {
            let BodyView::Ready(_, body) = &v.state.body else { panic!() };
            body.lines[line].text()
        });
        assert!(expected.starts_with("Paragraph "), "{expected}");
        let at = letter(&view, cx, line, 2);
        cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 3,
            first_mouse: false,
        });
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some(expected));
    }

    #[gpui::test]
    fn dragging_backwards_and_past_the_text_still_marks(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        let from = letter(&view, cx, 2, 3);
        let area = cx.debug_bounds("body-text").unwrap();
        // Up and to the left of the first letter, still inside the text area.
        let to = gpui::point(area.left(), area.top());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Hello Jeroen,\n\nSee".to_string()));

        // Far to the right of a short line: up to the end of that line.
        let from = letter(&view, cx, 0, 6);
        let line_y = letter(&view, cx, 2, 0).y;
        let to = gpui::point(area.right() - px(2.), line_y);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen,\n\nSee attached.".to_string()));
    }

    #[gpui::test]
    fn double_click_marks_a_word_and_triple_click_the_line(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        let at = letter(&view, cx, 0, 8);
        let click = |cx: &mut VisualTestContext, count: usize| {
            cx.simulate_event(MouseDownEvent {
                position: at,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count: count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        };
        click(cx, 1);
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), None, "a plain click marks nothing");
        click(cx, 2);
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen".to_string()));
        click(cx, 3);
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Hello Jeroen,".to_string()));
    }

    #[gpui::test]
    fn copy_without_marking_takes_the_whole_message(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        let button = center(cx, "copy-text");
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(clipboard(cx).as_deref(), Some("Hello Jeroen,\n\nSee attached."));
        view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Copied the text of this message".into())));
    }

    #[gpui::test]
    fn marking_does_not_carry_over_to_the_next_message(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        let second = view.read_with(cx, |v, _| v.state.messages[1].id);
        view.read_with(cx, |v, _| v.state.store().save_body(second, b"Subject: s\r\n\r\nOther mail here\r\n").unwrap());
        open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        let at = letter(&view, cx, 0, 0);
        let to = letter(&view, cx, 0, 5);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Hello".to_string()));

        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.marked_text(), None));
        cx.simulate_keystrokes("ctrl-c");
        assert_eq!(clipboard(cx).as_deref(), Some("Other mail here"));
    }

    /// Review finding: there was no Bcc.
    #[gpui::test]
    fn bcc_line_opens_on_request_and_its_addresses_are_sent(cx: &mut TestAppContext) {
        let (_view, rec, cx) = open_with(cx, store_with_mail());
        let new = center(cx, "new-message");
        cx.simulate_click(new, Modifiers::none());
        assert!(cx.debug_bounds("compose-bcc").is_none(), "hidden until asked for");
        cx.simulate_input("anna@example.be");
        let show = center(cx, "compose-show-bcc");
        cx.simulate_click(show, Modifiers::none());
        assert!(cx.debug_bounds("compose-bcc").is_some());
        assert!(cx.debug_bounds("compose-show-bcc").is_none());
        cx.simulate_input("boss@example.com, Carla <carla@example.org>");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Hi");
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.to, vec!["anna@example.be"]);
                assert_eq!(draft.bcc, vec!["boss@example.com", "Carla <carla@example.org>"]);
                assert_eq!(draft.subject, "Hi");
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_wrong_bcc_address_stops_the_send(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let new = center(cx, "new-message");
        cx.simulate_click(new, Modifiers::none());
        cx.simulate_input("anna@example.be");
        let show = center(cx, "compose-show-bcc");
        cx.simulate_click(show, Modifiers::none());
        cx.simulate_input("boss");
        cx.simulate_keystrokes("ctrl-enter");
        assert!(rec.take().is_empty());
        let error = compose_of(&view, cx).unwrap().read_with(cx, |c, _| c.error.clone());
        assert_eq!(error.as_deref(), Some("\"boss\" is not an email address."));
    }

    /// Review finding: there was no signature.
    #[gpui::test]
    fn signature_is_saved_per_account_and_put_in_new_mail_and_replies(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        let gear = cx.debug_bounds("account-settings-1").expect("account header drawn").center();
        cx.simulate_click(gear, Modifiers::none());
        let field = center(cx, "form-signature");
        cx.simulate_click(field, Modifiers::none());
        cx.simulate_input("Kind regards,");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("Jeroen");
        assert!(rec.take().is_empty(), "Enter in the signature is a new line, not Sign in again");
        assert!(cx.debug_bounds("form-signature-saved").is_none());
        let save = center(cx, "form-save-signature");
        cx.simulate_click(save, Modifiers::none());
        assert!(cx.debug_bounds("form-signature-saved").is_some());
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.store().signature(account).unwrap(), "Kind regards,\nJeroen");
            assert_eq!(v.state.status, Status::Ok("Signature saved".into()));
        });
        view.update(cx, |v, cx| v.close_form(cx));
        cx.run_until_parked();

        // The dialog shows the stored text the next time.
        cx.simulate_click(gear, Modifiers::none());
        let shown = form_of(&view, cx).unwrap().read_with(cx, |f, cx| f.signature_text(cx));
        assert_eq!(shown, "Kind regards,\nJeroen");
        view.update(cx, |v, cx| v.close_form(cx));
        cx.run_until_parked();

        // New message: the signature is there, and it does not count as something typed.
        cx.simulate_keystrokes("ctrl-n");
        let compose = compose_of(&view, cx).expect("compose opened");
        let body = compose.read_with(cx, |c, cx| c.fields(cx).3);
        assert_eq!(body, "\n\n-- \nKind regards,\nJeroen");
        assert!(!compose.read_with(cx, |c, cx| c.is_edited(cx)));
        cx.simulate_keystrokes("escape");
        assert!(compose_of(&view, cx).is_none(), "nothing typed, so it closes without asking");

        // Reply: typed text first, then the signature, then the quoted mail.
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
        cx.simulate_keystrokes("down ctrl-r");
        cx.simulate_input("Thanks!");
        let body = compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.fields(cx).3);
        assert!(body.starts_with("Thanks!\n\n-- \nKind regards,\nJeroen\n\nOn "), "{body:?}");
        assert!(body.contains("> See attached."), "{body:?}");
    }

    #[gpui::test]
    fn another_sender_brings_its_own_signature(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let first = store.list_accounts().unwrap()[0].id;
        let second = store.insert_account(&preset(Provider::Telenet, "work@example.be", "Me at work")).unwrap();
        store.set_signature(first, "Jeroen").unwrap();
        store.set_signature(second, "Jeroen\nShop BV").unwrap();
        let (view, rec, cx) = open_with(cx, store);
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input("anna@example.be");
        cx.simulate_keystrokes("tab tab tab");
        cx.simulate_input("Hello Anna");
        let compose = compose_of(&view, cx).unwrap();
        assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).3), "Hello Anna\n\n-- \nJeroen");
        let from = center(cx, "compose-from");
        cx.simulate_click(from, Modifiers::none());
        assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).3), "Hello Anna\n\n-- \nJeroen\nShop BV");
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { account, draft, .. }] => {
                assert_eq!(*account, second);
                assert_eq!(draft.body, "Hello Anna\n\n-- \nJeroen\nShop BV");
            }
            other => panic!("{other:?}"),
        }
    }

    fn stored_drafts(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<rustle_domain::SavedDraft> {
        view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap())
    }

    /// Review finding: there were no drafts. Closing the compose screen lost the message.
    #[gpui::test]
    fn closing_compose_keeps_a_draft_that_can_be_opened_again_and_sent(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        assert!(cx.debug_bounds("drafts-button").is_none(), "no drafts, no button");
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input("anna@example.be");
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("Plans");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Half a message");
        cx.simulate_keystrokes("escape");
        assert!(compose_of(&view, cx).is_none(), "Esc closes at once, nothing is lost");
        view.read_with(cx, |v, _| {
            assert!(matches!(&v.state.status, Status::Ok(m) if m.starts_with("Kept as a draft")))
        });
        let drafts = stored_drafts(&view, cx);
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].content.to, "anna@example.be");
        assert_eq!(drafts[0].content.subject, "Plans");
        assert_eq!(drafts[0].content.body, "Half a message");

        // The Drafts button shows the list; a click on the draft opens it as it was.
        let button = center(cx, "drafts-button");
        cx.simulate_click(button, Modifiers::none());
        assert!(cx.debug_bounds("drafts").is_some());
        let row = center(cx, "draft-0");
        cx.simulate_click(row, Modifiers::none());
        let compose = compose_of(&view, cx).expect("draft opened");
        assert_eq!(
            compose.read_with(cx, |c, cx| c.fields(cx)),
            ("anna@example.be".to_string(), String::new(), "Plans".to_string(), "Half a message".to_string())
        );
        assert_eq!(compose.read_with(cx, |c, _| c.draft_id()), Some(drafts[0].id));

        // Closing it again without a change keeps the same single draft.
        cx.simulate_keystrokes("escape");
        assert_eq!(stored_drafts(&view, cx).len(), 1);

        // Open, finish and send: the draft is gone once the mail is sent.
        view.update(cx, |v, cx| v.resume_draft(drafts[0].id, cx));
        cx.run_until_parked();
        let compose = compose_of(&view, cx).expect("draft opened");
        compose.update(cx, |c, cx| c.set_body_for_test("The whole message", cx));
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.to, vec!["anna@example.be"]);
                assert_eq!(draft.body, "The whole message");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(stored_drafts(&view, cx).len(), 1, "still there while the send is under way");
        let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
        rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
        cx.run_until_parked();
        assert!(compose_of(&view, cx).is_none());
        assert!(stored_drafts(&view, cx).is_empty());
        assert!(cx.debug_bounds("drafts-button").is_none());
    }

    /// Review: "Rich text compose. Today: plain text only."
    #[gpui::test]
    fn bold_text_is_sent_as_html_next_to_the_plain_text_and_a_draft_keeps_it(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input("anna@example.be");
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("Plans");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Hello world");
        cx.simulate_keystrokes("shift-left shift-left shift-left shift-left shift-left");
        assert!(cx.debug_bounds("format-bar").is_some());
        let bold = center(cx, "format-bold");
        cx.simulate_click(bold, Modifiers::none());
        // The cursor is back in the text after the click: typing goes on there.
        cx.simulate_keystrokes("end");
        cx.simulate_input("!");
        cx.simulate_keystrokes("enter");
        let list = center(cx, "format-list");
        cx.simulate_click(list, Modifiers::none());
        cx.simulate_input("milk");

        // Closed and opened again: the draft has the bold part.
        cx.simulate_keystrokes("escape");
        let drafts = stored_drafts(&view, cx);
        assert_eq!(drafts[0].content.body, "Hello world!\n• milk");
        assert_eq!(drafts[0].content.marks, vec![(6, 13, 1)], "\"world!\" and the line end behind it");
        view.update(cx, |v, cx| v.resume_draft(drafts[0].id, cx));
        cx.run_until_parked();
        let compose = compose_of(&view, cx).expect("draft opened");
        assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx).marks.to_saved()), vec![(6, 13, 1)]);

        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.body, "Hello world!\n• milk", "the plain text is what was typed");
                let html = draft.html.as_deref().expect("an HTML version goes along");
                assert!(html.contains("<div>Hello <b>world!</b></div><ul><li>milk</li></ul>"), "{html}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_mail_without_formatting_is_still_sent_as_plain_text_only(cx: &mut TestAppContext) {
        let (_view, rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input("anna@example.be");
        cx.simulate_keystrokes("tab tab tab");
        cx.simulate_input("Just text");
        // Bold switched on and off again without typing leaves no mark.
        cx.simulate_keystrokes("ctrl-b ctrl-b");
        cx.simulate_input(".");
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.body, "Just text.");
                assert_eq!(draft.html, None);
            }
            other => panic!("{other:?}"),
        }
    }

    /// Review: "Outbox. Today: a mail that cannot be sent keeps the compose screen busy."
    #[gpui::test]
    fn sent_mail_waits_in_the_outbox_and_the_window_shows_it(cx: &mut TestAppContext) {
        use rustle_domain::OutboxState;
        use rustle_engine::Kept;
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let store = view.read_with(cx, |v, _| v.state.store().clone());
        assert!(cx.debug_bounds("outbox-button").is_none(), "nothing waits, no button");
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input("anna@example.be");
        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("Plans");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("See you");
        cx.simulate_keystrokes("ctrl-enter");
        // What the engine does with it: into the outbox, and say so.
        let (account, id) = match &rec.take()[..] {
            [Command::Send { account, draft, source }] => {
                let source = source.as_deref().expect("the compose screen goes along, to change it later");
                assert_eq!((source.to.as_str(), source.subject.as_str()), ("anna@example.be", "Plans"));
                (*account, store.outbox_add(*account, draft, Some(source)).unwrap())
            }
            other => panic!("{other:?}"),
        };
        rec.events.try_send(Event::SendQueued { account, id }).unwrap();
        cx.run_until_parked();
        assert!(compose_of(&view, cx).is_none(), "the screen is free again at once");
        assert!(stored_drafts(&view, cx).is_empty(), "it is in the outbox now, not also a draft");
        view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Sending…".into())));
        assert!(cx.debug_bounds("outbox-button").is_some());

        // The server cannot be reached: it stays, and the window says so.
        assert!(store.outbox_claim(id).unwrap());
        store.outbox_failed(id, OutboxState::Waiting, "server: no connection", i64::MAX / 2).unwrap();
        let ev = Event::SendFailed { account, error: "server: no connection".into(), kept: Kept::WillRetry };
        rec.events.try_send(ev).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(
                matches!(&v.state.status, Status::Error(m) if m.contains("waits in the Outbox")),
                "{:?}",
                v.state.status
            )
        });
        let button = center(cx, "outbox-button");
        cx.simulate_click(button, Modifiers::none());
        assert!(cx.debug_bounds("outbox").is_some());
        assert!(cx.debug_bounds("outbox-0").is_some());
        view.read_with(cx, |v, _| {
            assert!(outbox::state_line(&v.outbox[0]).starts_with("Not sent yet: server: no connection."))
        });

        // "Send now" does not wait for the next try.
        let now = center(cx, "outbox-send-0");
        cx.simulate_click(now, Modifiers::none());
        assert_eq!(rec.take(), vec![Command::SendOutbox]);
        assert_eq!(store.outbox_due(0).unwrap().len(), 1);

        // While it is being sent it cannot be changed or deleted.
        assert!(store.outbox_claim(id).unwrap());
        rec.events.try_send(Event::OutboxChanged).unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("outbox-send-0").is_none());
        assert!(cx.debug_bounds("outbox-delete-0").is_none());

        // Out: the list and the button go away.
        store.outbox_sent(id).unwrap();
        rec.events.try_send(Event::MessageSent { account, saved_copy: true }).unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("outbox").is_none());
        assert!(cx.debug_bounds("outbox-button").is_none());
        view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Sent, copy saved in Sent".into())));
    }

    #[gpui::test]
    fn a_message_in_the_outbox_can_be_changed_or_deleted(cx: &mut TestAppContext) {
        use rustle_domain::{OutboxState, OutgoingDraft};
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        let mail = |to: &str, subject: &str| OutgoingDraft {
            to: vec![to.into()],
            subject: subject.into(),
            body: "Text".into(),
            ..Default::default()
        };
        let source = rustle_domain::DraftContent {
            kind: "new".into(),
            to: "wrong@example".into(),
            subject: "Typo".into(),
            body: "Bold text".into(),
            marks: vec![(0, 4, 1)],
            ..Default::default()
        };
        let refused = store.outbox_add(account, &mail("wrong@example", "Typo"), Some(&source)).unwrap();
        store.outbox_add(account, &mail("anna@example.be", "Never mind"), None).unwrap();
        assert!(store.outbox_claim(refused).unwrap());
        store.outbox_failed(refused, OutboxState::Stopped, "the mail server refused the message", 0).unwrap();

        // Mail left from the last time shows up when the window opens.
        let (view, _rec, cx) = open_with(cx, store.clone());
        let button = center(cx, "outbox-button");
        cx.simulate_click(button, Modifiers::none());
        assert!(cx.debug_bounds("outbox-1").is_some());

        // Change: it leaves the outbox and opens as it was written, bold and all.
        let change = center(cx, "outbox-edit-0");
        cx.simulate_click(change, Modifiers::none());
        let compose = compose_of(&view, cx).expect("opened to change it");
        assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "wrong@example");
        assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx).marks.to_saved()), vec![(0, 4, 1)]);
        assert_eq!(store.outbox_list().unwrap().len(), 1);
        assert_eq!(stored_drafts(&view, cx).len(), 1, "it is a draft again, so closing loses nothing");
        cx.simulate_keystrokes("escape");

        // Delete asks first.
        cx.simulate_click(button, Modifiers::none());
        let delete = center(cx, "outbox-delete-0");
        cx.simulate_click(delete, Modifiers::none());
        assert_eq!(store.outbox_list().unwrap().len(), 1, "the first click only asks");
        cx.simulate_click(delete, Modifiers::none());
        assert!(store.outbox_list().unwrap().is_empty());
        assert!(cx.debug_bounds("outbox-button").is_none());
        view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Deleted. It was not sent.".into())));
    }

    #[gpui::test]
    fn a_draft_is_saved_by_itself_while_typing(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("ctrl-n");
        cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        assert!(stored_drafts(&view, cx).is_empty(), "an empty new message is not worth a draft");

        cx.simulate_input("anna@example.be");
        assert!(stored_drafts(&view, cx).is_empty(), "not on every key");
        assert!(cx.debug_bounds("compose-draft-saved").is_none());
        cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY);
        cx.run_until_parked();
        let first = stored_drafts(&view, cx);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].content.to, "anna@example.be");
        assert!(cx.debug_bounds("compose-draft-saved").is_some());
        assert!(cx.debug_bounds("drafts-button").is_some(), "the count at the top follows");

        cx.simulate_keystrokes("tab tab");
        cx.simulate_input("Plans");
        cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY);
        cx.run_until_parked();
        let second = stored_drafts(&view, cx);
        assert_eq!(second.len(), 1, "the same draft is updated");
        assert_eq!(second[0].id, first[0].id);
        assert_eq!(second[0].content.subject, "Plans");
    }

    #[gpui::test]
    fn discard_deletes_the_draft_and_an_untouched_message_leaves_none(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_keystrokes("ctrl-n escape");
        assert!(compose_of(&view, cx).is_none());
        assert!(stored_drafts(&view, cx).is_empty());
        view.read_with(cx, |v, _| assert!(!matches!(&v.state.status, Status::Ok(m) if m.contains("draft"))));

        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input("anna@example.be");
        cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(stored_drafts(&view, cx).len(), 1);
        let discard = center(cx, "compose-discard");
        cx.simulate_click(discard, Modifiers::none());
        assert!(compose_of(&view, cx).is_some(), "the first click only asks");
        cx.simulate_click(discard, Modifiers::none());
        assert!(compose_of(&view, cx).is_none());
        assert!(stored_drafts(&view, cx).is_empty());
        // A save that was still waiting must not bring it back.
        cx.executor().advance_clock(crate::compose::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        assert!(stored_drafts(&view, cx).is_empty());
    }

    #[gpui::test]
    fn a_reply_draft_keeps_its_thread_bcc_and_signature(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        store.set_signature(account, "Jeroen").unwrap();
        let (view, rec, cx) = open_with(cx, store);
        let id = open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        cx.simulate_keystrokes("ctrl-r");
        cx.simulate_input("Thanks!");
        let show = center(cx, "compose-show-bcc");
        cx.simulate_click(show, Modifiers::none());
        cx.simulate_input("boss@example.com");
        let before = compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.typed(cx));
        let close = center(cx, "compose-close");
        cx.simulate_click(close, Modifiers::none());
        assert!(compose_of(&view, cx).is_none());

        let draft = stored_drafts(&view, cx).remove(0);
        assert_eq!(draft.content.kind, "reply");
        view.update(cx, |v, cx| v.resume_draft(draft.id, cx));
        cx.run_until_parked();
        let compose = compose_of(&view, cx).expect("draft opened");
        assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx)), before, "exactly as it was left, one signature");
        assert!(cx.debug_bounds("compose-bcc").is_some(), "the Bcc line shows because it holds an address");
        assert_eq!(before.body.matches("-- \nJeroen").count(), 1);
        cx.simulate_keystrokes("ctrl-enter");
        match &rec.take()[..] {
            [Command::Send { draft, .. }] => {
                assert_eq!(draft.replying_to, Some(id));
                assert_eq!(draft.bcc, vec!["boss@example.com"]);
                assert!(draft.body.starts_with("Thanks!"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[gpui::test]
    fn a_draft_can_be_deleted_from_the_list_after_asking(cx: &mut TestAppContext) {
        use rustle_domain::DraftContent;
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        for subject in ["First", "Second"] {
            store.save_draft(None, account, &DraftContent { subject: subject.into(), ..Default::default() }).unwrap();
        }
        let (view, _rec, cx) = open_with(cx, store);
        let button = center(cx, "drafts-button");
        cx.simulate_click(button, Modifiers::none());
        let delete = center(cx, "draft-delete-0");
        cx.simulate_click(delete, Modifiers::none());
        assert_eq!(stored_drafts(&view, cx).len(), 2, "the first click only asks");
        assert!(compose_of(&view, cx).is_none(), "and does not open the draft");
        let delete = center(cx, "draft-delete-0");
        cx.simulate_click(delete, Modifiers::none());
        assert_eq!(stored_drafts(&view, cx).len(), 1);
        assert!(cx.debug_bounds("drafts").is_some(), "the list stays open while drafts are left");
        let delete = center(cx, "draft-delete-0");
        cx.simulate_click(delete, Modifiers::none());
        cx.simulate_click(delete, Modifiers::none());
        assert!(stored_drafts(&view, cx).is_empty());
        assert!(cx.debug_bounds("drafts").is_none(), "nothing left, so the list closes");
    }

    /// A message that just arrived in the inbox: stored like a sync stores it, then announced.
    fn deliver_new(store: &Store, uid: u32, from: &str, subject: &str) -> rustle_domain::NewMail {
        let acc = store.list_accounts().unwrap()[0].id;
        let inbox =
            store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
        let added = store
            .upsert_messages(
                inbox,
                &[MessageHeaders {
                    uid,
                    subject: subject.into(),
                    from: Some(Address { name: Some(from.into()), email: "sender@example.com".into() }),
                    to: vec![],
                    date: 1_797_100_000 + uid as i64,
                    flags: Flags::default(),
                    size: 100,
                    message_id_header: None,
                    has_attachments: false,
                    references: Vec::new(),
                }],
            )
            .unwrap();
        rustle_domain::NewMail { message: added[0].1, folder: inbox, from: from.into(), subject: subject.into() }
    }

    /// Review finding: new mail made no sound and showed nowhere unless the window was in front.
    #[gpui::test]
    fn new_mail_shows_a_system_notice_and_the_unread_count_in_the_title(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        cx.update(crate::notify::identify);
        let (_view, rec, cx) = open_with(cx, store.clone());
        assert_eq!(cx.window_title().as_deref(), Some("(15) Rustle"), "15 of the 30 test messages are unread");

        let mail = deliver_new(&store, 31, "Bart", "Quote for the new shelves");
        rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
        cx.run_until_parked();
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!((shown[0].title.as_ref(), shown[0].body.as_ref()), ("Bart", "Quote for the new shelves"));
        assert_eq!(cx.window_title().as_deref(), Some("(16) Rustle"));

        // Two more at once: one notice for both, and it replaces the first one on screen.
        let more = vec![deliver_new(&store, 32, "Anna", "Lunch?"), deliver_new(&store, 33, "Shop", "Your order")];
        rec.events.try_send(Event::NewMail { account, mail: more }).unwrap();
        cx.run_until_parked();
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1].title.as_ref(), "2 new messages");
        assert_eq!(shown[1].body.as_ref(), "Shop: Your order\nAnna: Lunch?");
        assert_eq!(
            cx.delivered_system_notifications().len(),
            1,
            "same account, so the newer notice replaces the older"
        );
        assert_eq!(cx.window_title().as_deref(), Some("(18) Rustle"));

        // Everything read: the count leaves the title.
        let button = center(cx, "mark-all-read");
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(cx.window_title().as_deref(), Some("Rustle"));
    }

    #[gpui::test]
    fn clicking_a_new_mail_notice_opens_that_mail(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        cx.update(crate::notify::identify);
        let (view, rec, cx) = open_with(cx, store.clone());
        cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));

        // The user is somewhere else in the app: on the calendar, with a search still typed in.
        cx.simulate_keystrokes("ctrl-e");
        cx.simulate_input("Subject 3");
        cx.run_until_parked();
        view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
        rec.take();

        let mail = deliver_new(&store, 31, "Bart", "Quote for the new shelves");
        let id = mail.message;
        rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
        cx.run_until_parked();
        let tag = cx.shown_system_notifications()[0].tag.clone();
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
            tag: tag.clone(),
            action_id: None,
        });
        cx.run_until_parked();

        view.read_with(cx, |v, _| {
            assert_eq!(v.screen, Screen::Mail);
            assert!(v.state.search.is_none(), "the search is cleared so the inbox shows");
            assert_eq!(v.state.selected().map(|m| m.id), Some(id));
        });
        assert!(rec.take().contains(&Command::FetchBody(id)), "the mail is opened, not only selected");

        // A second click on a notice that is already handled does nothing (and does not crash).
        view.update(cx, |v, _| v.state.select_message(5));
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(5)));
    }

    #[gpui::test]
    fn a_notice_for_mail_that_is_gone_again_still_brings_the_inbox(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        cx.update(crate::notify::identify);
        let (view, rec, cx) = open_with(cx, store.clone());
        cx.update(|window, cx| crate::notify::open_on_click(window, &view, cx));
        let mail = deliver_new(&store, 31, "Bart", "Deleted on the phone a second later");
        let inbox = mail.folder;
        rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
        cx.run_until_parked();
        store.delete_uids(inbox, &[31]).unwrap();
        view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));

        let tag = cx.shown_system_notifications()[0].tag.clone();
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse { tag, action_id: None });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.screen, Screen::Mail);
            assert_eq!(v.state.selected_folder, Some(inbox));
            assert_eq!(v.state.messages.len(), 30);
        });
    }

    // ---- Settings ----

    fn open_settings_dialog(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) {
        let button = center(cx, "settings-button");
        cx.simulate_click(button, Modifiers::none());
        assert!(view.read_with(cx, |v, _| v.settings_view.is_some()));
    }

    fn pick(cx: &mut VisualTestContext, chip: &'static str) {
        // The list of settings is longer than the window: scroll down to the chip, as a user would.
        if let (Some(body), Some(target)) = (cx.debug_bounds("settings-body"), cx.debug_bounds(chip))
            && target.bottom() > body.bottom()
        {
            cx.simulate_event(gpui::ScrollEvent {
                position: body.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), body.bottom() - target.bottom() - px(20.))),
                ..Default::default()
            });
            cx.run_until_parked();
        }
        let at = center(cx, chip);
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    fn height(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
        f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).size.height)
    }

    #[gpui::test]
    fn settings_open_with_the_button_or_ctrl_comma_and_close_with_esc(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        assert!(cx.debug_bounds("settings").is_none());
        open_settings_dialog(&view, cx);
        assert!(cx.debug_bounds("settings").is_some());
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("settings").is_none());

        cx.simulate_keystrokes("ctrl-,");
        assert!(cx.debug_bounds("settings").is_some());
        // Keys for the mail list do nothing while the dialog is open.
        let selected = view.read_with(cx, |v, _| v.state.selected_message);
        cx.simulate_keystrokes("down down");
        assert_eq!(view.read_with(cx, |v, _| v.state.selected_message), selected);
        let close = center(cx, "settings-close");
        cx.simulate_click(close, Modifiers::none());
        assert!(cx.debug_bounds("settings").is_none());
        cx.simulate_keystrokes("down");
        assert!(view.read_with(cx, |v, _| v.state.selected_message).is_some(), "the list has the keyboard again");
    }

    fn settings_search(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, text: &str) {
        let dialog = view.read_with(cx, |v, _| v.settings_view.clone().expect("settings open"));
        dialog.update(cx, |d, cx| d.search_for(text, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn settings_are_one_page_of_groups_two_next_to_each_other_in_a_wide_window(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_resize(gpui::size(px(1300.), px(900.)));
        open_settings_dialog(&view, cx);
        let group = |cx: &mut VisualTestContext, name: &str| {
            let selector: &'static str = Box::leak(format!("settings-group-{name}").into_boxed_str());
            cx.debug_bounds(selector).unwrap_or_else(|| panic!("group {name} not drawn"))
        };
        let (reading, mail) = (group(cx, "reading"), group(cx, "mail"));
        assert_eq!(reading.top(), mail.top(), "the first two groups start on the same line");
        assert!(mail.left() >= reading.right(), "and sit next to each other");
        for name in ["calendar", "privacy-and-security", "accounts-and-folders"] {
            group(cx, name);
        }
        // A chip sits inside the card of its group.
        let chip = cx.debug_bounds("sync-15").unwrap();
        assert!(mail.contains(&chip.center()), "Check all folders is in the Mail group");
        let dialog = cx.debug_bounds("settings").unwrap();
        assert!(reading.left() >= dialog.left() && mail.right() <= dialog.right(), "nothing sticks out");

        // In a narrow window the groups are under each other.
        cx.simulate_resize(gpui::size(px(700.), px(900.)));
        cx.run_until_parked();
        let (reading, mail) = (group(cx, "reading"), group(cx, "mail"));
        assert!(mail.top() >= reading.bottom(), "one column in a narrow window");
    }

    #[gpui::test]
    fn settings_search_keeps_only_the_settings_that_fit(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.simulate_resize(gpui::size(px(1300.), px(900.)));
        open_settings_dialog(&view, cx);
        assert!(cx.debug_bounds("text-size-Normal").is_some());

        settings_search(&view, cx, "week NUMBERS");
        assert!(cx.debug_bounds("week-numbers-on").is_some(), "the setting that fits stays");
        assert!(cx.debug_bounds("text-size-Normal").is_none(), "the others are gone");
        assert!(cx.debug_bounds("reminders-on").is_none(), "also the other one of the same group");
        assert!(cx.debug_bounds("settings-group-calendar").is_some());
        assert!(cx.debug_bounds("settings-group-reading").is_none(), "a group without a hit is not drawn");
        assert!(cx.debug_bounds("settings-jump-calendar").is_some());
        assert!(cx.debug_bounds("settings-jump-mail").is_none(), "no jump chip for a group that is not there");
        // What is left still works.
        pick(cx, "week-numbers-off");
        assert!(!view.read_with(cx, |v, _| v.settings.calendar_week_numbers));

        // The name of a group finds all of its settings.
        settings_search(&view, cx, "calendar");
        assert!(cx.debug_bounds("reminders-on").is_some() && cx.debug_bounds("week-numbers-on").is_some());

        settings_search(&view, cx, "no such thing");
        assert!(cx.debug_bounds("settings-nothing-found").is_some());
        settings_search(&view, cx, "");
        assert!(cx.debug_bounds("settings-nothing-found").is_none());
        assert!(cx.debug_bounds("text-size-Normal").is_some(), "an empty search shows everything again");
    }

    #[gpui::test]
    fn a_jump_chip_brings_its_group_into_view(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        // Low and narrow: one column, far too long for the window.
        cx.simulate_resize(gpui::size(px(700.), px(420.)));
        open_settings_dialog(&view, cx);
        let body = cx.debug_bounds("settings-body").unwrap();
        let before = cx.debug_bounds("settings-group-accounts-and-folders").unwrap();
        assert!(before.top() > body.bottom(), "the last group starts below the visible part");

        let chip = center(cx, "settings-jump-accounts-and-folders");
        cx.simulate_click(chip, Modifiers::none());
        cx.run_until_parked();
        let after = cx.debug_bounds("settings-group-accounts-and-folders").unwrap();
        assert!(after.top() < body.bottom() && after.top() >= body.top(), "its title is in view now: {after:?}");
        let _ = view;
    }

    /// Review finding: text had one fixed size. Bigger text needs taller rows, or lines get cut off.
    #[gpui::test]
    fn text_size_makes_rows_and_bars_grow_with_the_text(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        assert_eq!(height(cx, "message-0"), 32.);
        let folder_row = height(cx, "folder-INBOX");
        open_settings_dialog(&view, cx);

        pick(cx, "text-size-ExtraLarge");
        assert_eq!(view.read_with(cx, |v, _| v.settings.text_size), crate::settings::TextSize::ExtraLarge);
        assert_eq!(height(cx, "message-0"), 40., "32 px at 16 px text is 40 px at 20 px text");
        assert_eq!(height(cx, "folder-INBOX"), folder_row * 1.25);
        let (first, second) = (cx.debug_bounds("message-0").unwrap(), cx.debug_bounds("message-1").unwrap());
        assert!(second.top() >= first.bottom(), "rows must not overlap");
        let dialog = cx.debug_bounds("settings").unwrap();
        let window = cx.update(|window, _| window.viewport_size());
        assert!(dialog.size.height <= window.height, "the dialog still fits in the window");

        pick(cx, "text-size-Small");
        assert_eq!(height(cx, "message-0"), 28.);
        pick(cx, "text-size-Normal");
        assert_eq!(height(cx, "message-0"), 32.);
        assert_eq!(height(cx, "folder-INBOX"), folder_row);
    }

    #[gpui::test]
    fn line_spacing_widens_message_text_and_the_text_being_written(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        let line_height = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| f32::from(v.body_layouts.borrow()[0].1.line_height()))
        };
        let normal_text = height(cx, "body-text");
        assert_eq!(line_height(&view, cx), 20.);

        open_settings_dialog(&view, cx);
        pick(cx, "line-spacing-ExtraWide");
        assert_eq!(line_height(&view, cx), 30.);
        let wide_text = height(cx, "body-text");
        assert!(wide_text > normal_text * 1.3, "the whole text got taller: {normal_text} -> {wide_text}");
        pick(cx, "line-spacing-Wide");
        assert_eq!(line_height(&view, cx), 25.);
        // Both settings together: wide lines at extra large text.
        pick(cx, "text-size-ExtraLarge");
        assert_eq!(line_height(&view, cx), 31., "25 px times 1.25, on whole pixels");
        cx.simulate_keystrokes("escape");

        // A message being written uses the same spacing, also when it changes while writing.
        cx.simulate_keystrokes("ctrl-n");
        let writing = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |v, cx| v.compose.as_ref().expect("compose open").read(cx).body_line_px(cx))
        };
        assert_eq!(writing(&view, cx), 25.);
        view.update(cx, |v, cx| {
            let mut s = v.settings.clone();
            s.line_spacing = crate::settings::LineSpacing::Normal;
            v.apply_settings(s, cx);
        });
        cx.run_until_parked();
        assert_eq!(writing(&view, cx), 20.);
    }

    /// Settings > Colours: dark, light or like Windows; the window redraws at once.
    #[gpui::test]
    fn the_colours_follow_the_choice_and_windows(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        cx.run_until_parked();
        assert!(!crate::theme::is_light(), "dark unless chosen");
        let dark_bg = Theme::bg();
        open_settings_dialog(&view, cx);
        pick(cx, "colours-Light");
        assert!(crate::theme::is_light());
        assert_ne!(Theme::bg(), dark_bg);
        view.read_with(cx, |v, _| assert_eq!(v.settings.appearance, crate::settings::Appearance::Light));

        pick(cx, "colours-FollowWindows");
        let windows_light = cx.update(|window, _| {
            matches!(window.appearance(), gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight)
        });
        assert_eq!(crate::theme::is_light(), windows_light);
        pick(cx, "colours-Dark");
        assert!(!crate::theme::is_light());
    }

    /// Ctrl and + / - / 0 (or Ctrl and the wheel over the text) zoom the open mail only.
    #[gpui::test]
    fn zoom_keys_and_ctrl_wheel_make_only_the_mail_bigger(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
        let line_height = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| f32::from(v.body_layouts.borrow()[0].1.line_height()))
        };
        let row = height(cx, "message-0");
        assert_eq!(line_height(&view, cx), 20.);

        cx.simulate_keystrokes("ctrl-=");
        assert_eq!(line_height(&view, cx), 22.);
        cx.simulate_keystrokes("ctrl-+");
        assert_eq!(line_height(&view, cx), 24.);
        assert_eq!(height(cx, "message-0"), row, "the list stays as it was");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.status, Status::Ok("Mail zoom 120%. Ctrl+0 sets it back.".into()))
        });
        cx.simulate_keystrokes("ctrl-- ctrl-- ctrl--");
        assert_eq!(line_height(&view, cx), 18.);
        cx.simulate_keystrokes("ctrl-0");
        assert_eq!(line_height(&view, cx), 20.);

        let body = cx.debug_bounds("body").expect("mail text drawn");
        let wheel = |cx: &mut VisualTestContext, control: bool| {
            cx.simulate_event(gpui::ScrollEvent {
                position: body.center(),
                delta: gpui::ScrollDelta::Lines(gpui::point(0., 1.)),
                modifiers: gpui::Modifiers { control, ..Default::default() },
                ..Default::default()
            });
            cx.run_until_parked();
        };
        wheel(cx, false);
        assert_eq!(line_height(&view, cx), 20., "the wheel alone only scrolls");
        wheel(cx, true);
        assert_eq!(line_height(&view, cx), 22.);
        // The zoom stays for the next mail.
        cx.simulate_keystrokes("j");
        view.read_with(cx, |v, _| assert_eq!(v.zoom.percent(), 110));
    }

    #[gpui::test]
    fn settings_are_saved_and_used_again_next_time(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = crate::settings::SettingsFile(Some(dir.path().join("settings.json")));
        let (view, rec, cx) = open_with(cx, store_with_mail());
        view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
        open_settings_dialog(&view, cx);
        rec.take();

        pick(cx, "font-OpenDyslexic");
        pick(cx, "text-size-Large");
        pick(cx, "sync-15");
        pick(cx, "notify-off");
        let wanted = Settings {
            text_size: crate::settings::TextSize::Large,
            font: "OpenDyslexic".into(),
            sync_minutes: 15,
            notify_new_mail: false,
            ..Settings::default()
        };
        assert_eq!(view.read_with(cx, |v, _| v.settings.clone()), wanted);
        assert_eq!(file.load(), wanted, "saved at once, there is no Save button");
        assert_eq!(view.read_with(cx, |v, _| v.font_family().to_string()), "OpenDyslexic");
        assert_eq!(
            rec.take(),
            vec![Command::SetSyncInterval(Some(Duration::from_secs(15 * 60)))],
            "only the sync choice concerns the engine, and only once"
        );

        pick(cx, "sync-0");
        assert_eq!(rec.take(), vec![Command::SetSyncInterval(None)]);
        pick(cx, "font-standard");
        assert_eq!(view.read_with(cx, |v, _| v.font_family().to_string()), Theme::font_family());

        // The next start reads the file.
        let again = file.load();
        assert_eq!((again.text_size, again.sync_minutes, again.font.as_str()), (wanted.text_size, 0, ""));
    }

    #[gpui::test]
    fn with_notifications_off_new_mail_only_shows_in_the_window(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let account = store.list_accounts().unwrap()[0].id;
        cx.update(crate::notify::identify);
        let (view, rec, cx) = open_with(cx, store.clone());
        open_settings_dialog(&view, cx);
        pick(cx, "notify-off");
        cx.simulate_keystrokes("escape");

        let mail = deliver_new(&store, 31, "Bart", "Quiet please");
        rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
        cx.run_until_parked();
        assert!(cx.shown_system_notifications().is_empty());
        assert_eq!(cx.window_title().as_deref(), Some("(16) Rustle"), "the count still follows");
        view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("New mail from Bart".into())));
    }

    /// Review finding: the list did not show which mail has a file attached.
    #[gpui::test]
    fn mail_with_a_file_shows_a_paperclip_in_the_list(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let mail = deliver_new(&store, 31, "Bart", "Invoice");
        store.set_has_attachments(mail.message, true).unwrap();
        let (view, _rec, cx) = open_with(cx, store.clone());
        assert!(cx.debug_bounds("clip-0").is_some(), "the newest mail has a file");
        assert!(cx.debug_bounds("clip-1").is_none());

        // The guess was wrong: opening the mail shows there is no file, and the paperclip goes.
        store.save_body(mail.message, b"Subject: Invoice\r\n\r\nNo file after all.\r\n").unwrap();
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        assert!(cx.debug_bounds("clip-0").is_none());
        view.read_with(cx, |v, _| assert!(!v.state.messages[0].has_attachments));
        assert!(!store.list_messages(mail.folder, 1, 0).unwrap()[0].has_attachments, "stored too");
    }

    fn store_with_archive_and_junk()
    -> (Store, rustle_domain::FolderId, rustle_domain::FolderId, rustle_domain::FolderId) {
        let store = store_with_mail();
        let acc = store.list_accounts().unwrap()[0].id;
        let inbox =
            store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
        let archive = store.upsert_folder(acc, "Archive", Some("/"), Some(FolderRole::Archive)).unwrap();
        let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
        store.upsert_messages(junk, &store_headers(2)).unwrap();
        (store, inbox, archive, junk)
    }

    /// The 30 single mails of `store_with_mail`, and on top a conversation of three:
    /// "Plan", and two answers to it. Has a Trash folder, so Delete does not ask.
    fn store_with_conversation() -> Store {
        let store = store_with_mail();
        let acc = store.list_accounts().unwrap()[0].id;
        let inbox =
            store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
        store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
        let talk = |uid: u32, subject: &str, own: &str, answers: &[&str], seen: bool| MessageHeaders {
            uid,
            subject: subject.into(),
            from: Some(Address { name: Some("Bert".into()), email: "bert@example.be".into() }),
            to: vec![Address { name: None, email: "me@telenet.be".into() }],
            date: 1_797_000_100 + uid as i64,
            flags: Flags { seen, ..Default::default() },
            size: 2048,
            message_id_header: Some(own.into()),
            has_attachments: false,
            references: answers.iter().map(|s| s.to_string()).collect(),
        };
        store
            .upsert_messages(
                inbox,
                &[
                    talk(31, "Plan", "<a@x>", &[], true),
                    talk(32, "Re: Plan", "<b@x>", &["<a@x>"], false),
                    talk(33, "Re: Plan", "<c@x>", &["<a@x>", "<b@x>"], true),
                ],
            )
            .unwrap();
        store
    }

    fn row_subjects(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, rows: usize) -> Vec<String> {
        view.read_with(cx, |v, _| v.state.messages.iter().take(rows).map(|m| m.subject.clone()).collect())
    }

    /// Review: "Conversation view. Today: every mail is its own row."
    #[gpui::test]
    fn a_conversation_is_one_row_with_a_count_and_an_arrow_opens_it(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_conversation());
        assert_eq!(row_subjects(&view, cx, 2), ["Re: Plan", "Subject 30"]);
        assert!(cx.debug_bounds("thread-count-0").is_some(), "the row says how many mails it stands for");
        assert!(cx.debug_bounds("thread-arrow-0").is_some());
        assert!(cx.debug_bounds("thread-count-1").is_none() && cx.debug_bounds("thread-arrow-1").is_none());
        // Senders line up, with or without an arrow in front.
        assert_eq!(cx.debug_bounds("from-0").unwrap().left(), cx.debug_bounds("from-1").unwrap().left());
        // All mail counts, not only the rows.
        view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.loaded_len()), (31, 33)));

        // The arrow opens the conversation without selecting the row.
        pick(cx, "thread-arrow-0");
        assert_eq!(row_subjects(&view, cx, 4), ["Re: Plan", "Re: Plan", "Plan", "Subject 30"]);
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, None));
        // Older mails sit a step to the right of the newest.
        let (lead, member) = (cx.debug_bounds("date-0").unwrap(), cx.debug_bounds("date-1").unwrap());
        assert_eq!(lead.right(), member.right(), "dates stay in one column");
        assert!(cx.debug_bounds("from-1").unwrap().left() > cx.debug_bounds("from-0").unwrap().left());
        assert!(cx.debug_bounds("thread-arrow-1").is_none() && cx.debug_bounds("thread-count-1").is_none());
        pick(cx, "thread-arrow-0");
        assert_eq!(row_subjects(&view, cx, 2), ["Re: Plan", "Subject 30"]);

        // Keys: Right opens the selected conversation, Left closes it, also from inside.
        cx.simulate_keystrokes("down right");
        view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.selected_message), (33, Some(0))));
        cx.simulate_keystrokes("down down left");
        view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.selected_message), (31, Some(0))));
        // On a single mail the keys do nothing.
        cx.simulate_keystrokes("down right left");
        view.read_with(cx, |v, _| assert_eq!((v.state.messages.len(), v.state.selected_message), (31, Some(1))));
    }

    #[gpui::test]
    fn a_closed_conversation_shows_its_newest_mail_and_delete_takes_all_of_it(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_conversation());
        assert!(cx.debug_bounds("thread-note").is_none());
        pick(cx, "message-0");
        assert!(cx.debug_bounds("thread-note").is_some(), "the reading pane says the buttons act on all three");
        // "Show all" opens it; then the note is gone, each row is one mail.
        pick(cx, "thread-show-all");
        assert_eq!(row_subjects(&view, cx, 3), ["Re: Plan", "Re: Plan", "Plan"]);
        assert!(cx.debug_bounds("thread-note").is_none());
        cx.simulate_keystrokes("left");
        assert!(cx.debug_bounds("thread-note").is_some());

        rec.take();
        cx.simulate_keystrokes("delete");
        undo_time_passes(cx);
        let deleted: Vec<Command> = moves_and_deletes(&rec);
        assert!(matches!(&deleted[..], [Command::Delete(ids)] if ids.len() == 3), "{deleted:?}");
        assert_eq!(row_subjects(&view, cx, 2), ["Subject 30", "Subject 29"]);
    }

    #[gpui::test]
    fn the_setting_one_row_per_mail_turns_conversations_off_and_is_saved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile(Some(dir.path().join("settings.json")));
        let (view, _rec, cx) = open_with(cx, store_with_conversation());
        view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 31));

        open_settings_dialog(&view, cx);
        pick(cx, "conversations-off");
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 33));
        assert!(cx.debug_bounds("thread-arrow-0").is_none() && cx.debug_bounds("thread-count-0").is_none());
        assert!(!file.load().conversations);

        // The saved choice is used at the next start.
        view.update(cx, |v, cx| {
            v.state.set_conversations(true);
            v.use_settings(file.clone(), cx);
        });
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 33));
        open_settings_dialog(&view, cx);
        pick(cx, "conversations-on");
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 31));
        assert!(file.load().conversations);
    }

    /// Review finding: no quick way to archive a message.
    #[gpui::test]
    fn the_archive_button_and_the_a_key_move_mail_to_the_archive_folder(cx: &mut TestAppContext) {
        let (store, _, archive, _) = store_with_archive_and_junk();
        let (view, rec, cx) = open_with(cx, store);
        assert!(cx.debug_bounds("archive").is_none(), "nothing selected yet");
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        rec.take();
        let first = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
        let button = center(cx, "archive");
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![first], to: archive }]);

        // The next message is selected; A archives that one. Several at once work too.
        let second = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
        cx.simulate_keystrokes("a");
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![second], to: archive }]);
        cx.simulate_keystrokes("shift-down shift-down");
        let three = view.read_with(cx, |v, _| v.state.selection());
        assert_eq!(three.len(), 3);
        let button = center(cx, "archive");
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: three, to: archive }]);
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 25));
    }

    #[gpui::test]
    fn without_an_archive_folder_there_is_no_archive_button(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        assert!(cx.debug_bounds("archive").is_none());
        assert!(cx.debug_bounds("spam").is_none(), "and no Junk folder, so no spam button");
        cx.simulate_keystrokes("a");
        assert!(moves_and_deletes(&rec).is_empty());
        view.read_with(cx, |v, _| assert_eq!(v.state.messages.len(), 30));
    }

    /// Review finding: no way to mark mail as spam, or to rescue mail from Junk.
    #[gpui::test]
    fn the_spam_button_moves_to_junk_and_in_junk_it_moves_back_to_the_inbox(cx: &mut TestAppContext) {
        let (store, inbox, _, junk) = store_with_archive_and_junk();
        let (view, rec, cx) = open_with(cx, store);
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        rec.take();
        let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
        view.read_with(cx, |v, _| assert_eq!(v.state.spam_action(), Some(SpamAction::Spam(junk))));
        let button = center(cx, "spam");
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: junk }]);

        view.update(cx, |v, cx| {
            v.state.select_folder(junk);
            cx.notify();
        });
        cx.run_until_parked();
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        rec.take();
        let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
        view.read_with(cx, |v, _| assert_eq!(v.state.spam_action(), Some(SpamAction::NotSpam(inbox))));
        let button = center(cx, "spam");
        cx.simulate_click(button, Modifiers::none());
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: inbox }]);
    }

    const RAW_WITH_WEB_PICTURE: &[u8] = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n<p>Hello</p><img src=\"https://img.example.be/banner.png\">\r\n";

    fn fetches(rec: &crate::link::Recorder) -> Vec<Command> {
        rec.take().into_iter().filter(|c| matches!(c, Command::FetchImages { .. })).collect()
    }

    /// Review finding: web pictures loaded by themselves, which tells the sender the mail was opened.
    #[gpui::test]
    fn web_pictures_wait_for_a_click_and_a_sender_can_be_trusted(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let (view, rec, cx) = open_with(cx, store.clone());
        let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
        store.save_body(first, RAW_WITH_WEB_PICTURE).unwrap();
        store.save_body(second, RAW_WITH_WEB_PICTURE).unwrap();
        let banner =
            |id| vec![Command::FetchImages { message: id, urls: vec!["https://img.example.be/banner.png".into()] }];

        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        assert!(fetches(&rec).is_empty(), "nothing is asked from the web");
        assert!(cx.debug_bounds("pictures-bar").is_some());
        let show = center(cx, "show-pictures");
        cx.simulate_click(show, Modifiers::none());
        assert_eq!(fetches(&rec), banner(first));
        assert!(cx.debug_bounds("pictures-bar").is_none());

        // The next mail of the same sender asks again, until the sender is trusted.
        let row = center(cx, "message-1");
        cx.simulate_click(row, Modifiers::none());
        assert!(fetches(&rec).is_empty());
        let always = center(cx, "always-show-pictures");
        cx.simulate_click(always, Modifiers::none());
        assert_eq!(fetches(&rec), banner(second));
        assert!(cx.debug_bounds("pictures-bar").is_none());
        assert!(store.pictures_allowed_from("anna@example.be").unwrap());

        // Settings can forget the trusted senders again.
        open_settings_dialog(&view, cx);
        pick(cx, "pictures-forget");
        assert!(cx.debug_bounds("pictures-forget").is_none());
        assert_eq!(store.picture_sender_count().unwrap(), 0);
    }

    #[gpui::test]
    fn the_setting_always_show_loads_web_pictures_without_asking_and_is_saved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile(Some(dir.path().join("settings.json")));
        let store = store_with_mail();
        let (view, rec, cx) = open_with(cx, store.clone());
        view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
        let first = view.read_with(cx, |v, _| v.state.messages[0].id);
        store.save_body(first, RAW_WITH_WEB_PICTURE).unwrap();
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        assert!(fetches(&rec).is_empty());
        assert!(cx.debug_bounds("pictures-forget").is_none(), "no trusted senders, nothing to forget");

        // Choosing "Always show" loads the pictures of the open mail right away.
        open_settings_dialog(&view, cx);
        pick(cx, "pictures-always");
        assert_eq!(fetches(&rec).len(), 1);
        assert!(!file.load().ask_before_web_pictures);
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("pictures-bar").is_none());

        // The saved choice is used at the next start.
        let again = MailState::new(store.clone());
        assert!(again.ask_before_web_pictures, "a fresh state asks first");
        view.update(cx, |v, cx| {
            v.state.ask_before_web_pictures = true;
            v.use_settings(file.clone(), cx);
        });
        view.read_with(cx, |v, _| assert!(!v.state.ask_before_web_pictures));
    }

    /// Review finding: an attachment could only be saved to Downloads and was opened at once.
    #[gpui::test]
    fn save_as_writes_the_attachment_where_the_user_chose_and_does_not_open_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open(cx);
        let id = view.read_with(cx, |v, _| v.state.messages[0].id);
        view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
        let row = center(cx, "message-0");
        cx.simulate_click(row, Modifiers::none());
        let status_before = view.read_with(cx, |v, _| v.state.status.clone());

        // Closing the save window without picking a place changes nothing.
        let save_as = center(cx, "attachment-save-0");
        cx.simulate_click(save_as, Modifiers::none());
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.state.status, status_before, "the click did not also open the file"));

        let target = dir.path().join("my invoice.pdf");
        cx.simulate_click(save_as, Modifiers::none());
        cx.simulate_new_path_selection({
            let target = target.clone();
            move |_| Some(target)
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.4\n");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.status, Status::Ok(format!("Saved {}", target.display())));
        });
    }

    fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = center(cx, selector);
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
    }

    fn drawn(cx: &mut VisualTestContext, selectors: &[&'static str]) -> Vec<&'static str> {
        selectors.iter().copied().filter(|s| cx.debug_bounds(s).is_some()).collect()
    }

    /// Review finding: there were no right-click menus.
    #[gpui::test]
    fn right_click_on_a_message_selects_it_and_offers_what_can_be_done(cx: &mut TestAppContext) {
        let (store, _, archive, _) = store_with_archive_and_junk();
        let (view, rec, cx) = open_with(cx, store);
        assert!(cx.debug_bounds("context-menu").is_none());
        right_click(cx, "message-2");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(2)));
        let all = [
            "menu-reply",
            "menu-reply-all",
            "menu-forward",
            "menu-read",
            "menu-flag",
            "menu-archive",
            "menu-spam",
            "menu-move",
            "menu-delete",
        ];
        assert_eq!(drawn(cx, &all), all);
        rec.take();

        let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
        pick(cx, "menu-archive");
        assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: archive }]);
        assert!(cx.debug_bounds("context-menu").is_none(), "the menu closes after a choice");

        // "Move to…" opens the folder list.
        right_click(cx, "message-0");
        pick(cx, "menu-move");
        view.read_with(cx, |v, _| assert!(v.move_menu && v.menu.is_none()));
    }

    #[gpui::test]
    fn right_click_inside_a_selection_keeps_it_and_acts_on_all_of_it(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        let first = center(cx, "message-0");
        cx.simulate_click(first, Modifiers::none());
        let third = center(cx, "message-2");
        cx.simulate_click(third, Modifiers::shift());
        right_click(cx, "message-1");
        let ids = view.read_with(cx, |v, _| v.state.selection());
        assert_eq!(ids.len(), 3);
        assert_eq!(
            drawn(
                cx,
                &["menu-reply", "menu-forward", "menu-read", "menu-flag", "menu-archive", "menu-spam", "menu-delete"]
            ),
            ["menu-read", "menu-flag", "menu-delete"],
            "no reply for several messages, and this account has no Archive or Junk folder"
        );
        rec.take();
        pick(cx, "menu-flag");
        let sent = rec.take();
        assert!(
            sent.iter().any(|c| matches!(c, Command::SetFlagsMany { messages, .. } if *messages == ids)),
            "{sent:?}"
        );
    }

    #[gpui::test]
    fn a_menu_closes_with_esc_or_a_click_next_to_it_and_stays_inside_the_window(cx: &mut TestAppContext) {
        let (view, rec, cx) = open_with(cx, store_with_mail());
        right_click(cx, "message-0");
        rec.take();
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("context-menu").is_none());

        right_click(cx, "message-0");
        let menu = cx.debug_bounds("context-menu").unwrap();
        let beside = gpui::point(menu.right() + px(40.), menu.bottom() + px(40.));
        cx.simulate_click(beside, Modifiers::none());
        assert!(cx.debug_bounds("context-menu").is_none());
        assert!(rec.take().is_empty(), "closing a menu does nothing else");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0), "and the click went nowhere"));

        // Opened at the very bottom, the menu moves up so every line can be reached.
        let window = cx.update(|window, _| window.viewport_size());
        let lowest = (0..30usize)
            .rev()
            .find_map(|ix| {
                let row = cx.debug_bounds(Box::leak(format!("message-{ix}").into_boxed_str()))?;
                (row.bottom() <= window.height).then_some(row)
            })
            .expect("some row is on screen");
        let at = gpui::point(lowest.center().x, lowest.bottom() - px(2.));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let menu = cx.debug_bounds("context-menu").expect("menu drawn");
        assert!(menu.bottom() <= window.height && menu.right() <= window.width, "{menu:?} in {window:?}");
    }

    fn asked(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> Option<FolderAsk> {
        view.read_with(cx, |v, cx| v.folder_dialog.as_ref().map(|d| d.read(cx).ask().clone()))
    }

    /// Review finding: folders could not be made, renamed or deleted from Rustle.
    #[gpui::test]
    fn right_click_on_a_folder_makes_renames_and_deletes_folders(cx: &mut TestAppContext) {
        let store = store_with_mail_and_trash();
        let acc = store.list_accounts().unwrap()[0].id;
        let folders = store.list_folders(acc).unwrap();
        let id = |path: &str| folders.iter().find(|f| f.path == path).unwrap().id;
        let (inbox, old) = (id("INBOX"), id("Archive/2026"));
        let (view, rec, cx) = open_with(cx, store);
        rec.take();
        let folder_items = ["menu-mark-all-read", "menu-new-folder", "menu-rename-folder", "menu-delete-folder"];

        // The Inbox belongs to the mail account: no rename, no delete.
        right_click(cx, "folder-INBOX");
        assert_eq!(drawn(cx, &folder_items), ["menu-mark-all-read", "menu-new-folder"]);
        pick(cx, "menu-mark-all-read");
        assert_eq!(rec.take(), vec![Command::MarkFolderRead(inbox)]);

        // New folder inside the Inbox. An empty name is not sent.
        right_click(cx, "folder-INBOX");
        pick(cx, "menu-new-folder");
        assert_eq!(asked(&view, cx), Some(FolderAsk::New { account: acc, parent: Some((inbox, "INBOX".into())) }));
        cx.simulate_keystrokes("enter");
        assert!(cx.debug_bounds("folder-dialog-problem").is_some());
        assert!(rec.take().is_empty());
        cx.simulate_input("Bills");
        cx.simulate_keystrokes("enter");
        assert_eq!(rec.take(), vec![Command::CreateFolder { account: acc, parent: Some(inbox), name: "Bills".into() }]);
        assert!(cx.debug_bounds("folder-dialog").is_none());

        // Rename: the old name is filled in and marked, so typing replaces it.
        right_click(cx, "folder-Archive/2026");
        assert_eq!(drawn(cx, &folder_items), ["menu-new-folder", "menu-rename-folder", "menu-delete-folder"]);
        pick(cx, "menu-rename-folder");
        let typed = view.read_with(cx, |v, cx| v.folder_dialog.as_ref().unwrap().read(cx).typed(cx));
        assert_eq!(typed, "2026");
        cx.simulate_input("Last year");
        pick(cx, "folder-dialog-ok");
        assert_eq!(rec.take(), vec![Command::RenameFolder { folder: old, name: "Last year".into() }]);

        // Delete asks first and says where the mail goes.
        right_click(cx, "folder-Archive/2026");
        pick(cx, "menu-delete-folder");
        assert_eq!(asked(&view, cx), Some(FolderAsk::Delete { folder: old, name: "2026".into(), to_trash: true }));
        pick(cx, "folder-dialog-cancel");
        assert!(rec.take().is_empty() && cx.debug_bounds("folder-dialog").is_none());
        right_click(cx, "folder-Archive/2026");
        pick(cx, "menu-delete-folder");
        cx.simulate_keystrokes("escape");
        assert!(rec.take().is_empty() && cx.debug_bounds("folder-dialog").is_none(), "Esc cancels too");
        right_click(cx, "folder-Archive/2026");
        pick(cx, "menu-delete-folder");
        pick(cx, "folder-dialog-ok");
        assert_eq!(rec.take(), vec![Command::DeleteFolder(old)]);

        // What the engine answers shows in the sidebar and the status line.
        view.read_with(cx, |v, _| v.state.store().remove_folder(old).unwrap());
        let edit = rustle_engine::FolderEdit::Deleted { name: "2026".into(), messages: 0, to_trash: true };
        rec.events.try_send(Event::FolderEdited { account: acc, edit }).unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("folder-Archive/2026").is_none());
        view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Folder \"2026\" deleted".into())));
    }

    #[gpui::test]
    fn without_a_trash_deleting_a_folder_warns_that_its_mail_is_gone_for_good(cx: &mut TestAppContext) {
        let (view, _rec, cx) = open_with(cx, store_with_mail());
        right_click(cx, "folder-Archive/2026");
        pick(cx, "menu-delete-folder");
        assert!(matches!(asked(&view, cx), Some(FolderAsk::Delete { to_trash: false, .. })));
    }

    #[gpui::test]
    fn right_click_on_an_account_offers_a_new_folder_and_a_sync(cx: &mut TestAppContext) {
        let store = store_with_mail();
        let acc = store.list_accounts().unwrap()[0].id;
        let (view, rec, cx) = open_with(cx, store);
        rec.take();
        let name: &'static str = Box::leak(format!("account-{}", acc.0).into_boxed_str());
        right_click(cx, name);
        assert_eq!(drawn(cx, &["menu-new-folder", "menu-sync", "menu-account"]).len(), 3);
        pick(cx, "menu-sync");
        assert_eq!(rec.take(), vec![Command::SyncAccount(acc)]);

        right_click(cx, name);
        pick(cx, "menu-new-folder");
        assert_eq!(asked(&view, cx), Some(FolderAsk::New { account: acc, parent: None }));
        cx.simulate_input("Projects");
        cx.simulate_keystrokes("enter");
        assert_eq!(rec.take(), vec![Command::CreateFolder { account: acc, parent: None, name: "Projects".into() }]);

        // After the dialog the keyboard works in the list again.
        cx.simulate_keystrokes("down");
        view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0)));
    }

    mod actions;
    mod calendar_address;
    mod columns;
    mod compose;
    mod compose_window;
    mod mail_file;
    mod notice_privacy;
    mod pdf;
    mod safe_link;
    mod templates;
    mod web;
    mod window_place;
}
