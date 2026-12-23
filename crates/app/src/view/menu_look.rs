//! How a line of a right-click menu looks: its icon in the colour of its kind, the key
//! that does the same, and its group. A thin line is drawn between two groups.

use gpui::{Div, Hsla, div, px};

use super::menu::MenuItem;
use super::*;

/// The colour of a mail action, the same in the right-click menu and on the buttons
/// above a mail. They are the colours of the folder list.
pub(super) fn kind_color(icon: Icon) -> Hsla {
    match icon {
        Icon::Reply | Icon::ReplyAll | Icon::Forward => Icon::Inbox.folder_color(),
        Icon::Download => Icon::Sent.folder_color(),
        Icon::MailOpen | Icon::MailUnread | Icon::Clock => Icon::Drafts.folder_color(),
        Icon::Flag | Icon::FlagOn | Icon::Spam | Icon::NotSpam => Icon::Spam.folder_color(),
        Icon::Archive => Icon::Archive.folder_color(),
        Icon::MoveTo => Icon::Folder.folder_color(),
        Icon::Trash => Theme::error(),
        Icon::Copy | Icon::Printer | Icon::Speaker | Icon::StopReading | Icon::PopOut | Icon::Code => {
            Icon::Trash.folder_color()
        }
        _ => Theme::text(),
    }
}

pub(super) struct Look {
    pub(super) group: u8,
    pub(super) icon: Option<(Icon, Hsla)>,
    pub(super) key: &'static str,
    /// Drawn in red: what throws something away.
    pub(super) danger: bool,
}

impl Look {
    /// `text` is the line's own words: some icons follow them (Spam or Not spam).
    pub(super) fn of(item: MenuItem, text: &str) -> Self {
        let blue = Icon::Inbox.folder_color();
        let purple = Icon::Drafts.folder_color();
        let tan = Icon::Folder.folder_color();
        let grey = Icon::Trash.folder_color();
        let red = Theme::error();
        let act = |icon| Some((icon, kind_color(icon)));
        let (group, icon, key) = match item {
            MenuItem::Reply => (0, act(Icon::Reply), "Ctrl R"),
            MenuItem::ReplyAll => (0, act(Icon::ReplyAll), "Ctrl Shift R"),
            MenuItem::Forward => (0, act(Icon::Forward), "Ctrl F"),
            MenuItem::ToggleRead if text == "Mark unread" => (1, act(Icon::MailUnread), "U"),
            MenuItem::ToggleRead => (1, act(Icon::MailOpen), "U"),
            MenuItem::ToggleFlag => (1, act(Icon::Flag), "F"),
            MenuItem::Snooze => (1, act(Icon::Clock), "B"),
            MenuItem::Archive => (2, act(Icon::Archive), "A"),
            MenuItem::Spam if text == "Not spam" => (2, act(Icon::NotSpam), ""),
            MenuItem::Spam => (2, act(Icon::Spam), ""),
            MenuItem::Move => (2, act(Icon::MoveTo), "M"),
            MenuItem::Delete => (2, act(Icon::Trash), "Del"),
            MenuItem::SaveEml => (3, act(Icon::Download), ""),
            MenuItem::Print => (3, act(Icon::Printer), ""),
            MenuItem::CopyText => (3, act(Icon::Copy), "Ctrl C"),
            MenuItem::OpenWindow => (3, act(Icon::PopOut), ""),
            MenuItem::ReadAloud => (3, act(Icon::Speaker), "Ctrl Shift U"),
            MenuItem::ViewSource => (3, act(Icon::Code), "Ctrl U"),
            MenuItem::Rules(_, Some(_)) => (3, Some((Icon::Rule, grey)), ""),
            MenuItem::MarkFolderRead(_) => (0, Some((Icon::MailOpen, purple)), ""),
            MenuItem::NewFolder(_, Some(_)) => (1, Some((Icon::Plus, tan)), ""),
            MenuItem::RenameFolder(_) => (1, Some((Icon::Drafts, grey)), ""),
            MenuItem::DeleteFolder(_) => (1, Some((Icon::Trash, red)), ""),
            MenuItem::NewFolder(_, None) => (0, Some((Icon::Plus, tan)), ""),
            MenuItem::SyncAccount(_) => (0, Some((Icon::Sync, blue)), ""),
            MenuItem::AccountSettings(_) => (0, Some((Icon::Person, grey)), ""),
            MenuItem::Rules(_, None) => (0, Some((Icon::Rule, grey)), ""),
            MenuItem::StepFolder(_, by) | MenuItem::StepAccount(_, by) => {
                (2, Some((if by < 0 { Icon::ArrowUp } else { Icon::ArrowDown }, grey)), "")
            }
            MenuItem::HideFolder(_, true) => (2, Some((Icon::EyeOff, grey)), ""),
            MenuItem::HideFolder(_, false) => (2, Some((Icon::Eye, grey)), ""),
            MenuItem::RevealHidden(_) => (2, Some((Icon::Eye, grey)), ""),
            // The column list keeps its check marks and gets no icons.
            MenuItem::ToggleColumn(_) | MenuItem::DefaultColumns => (0, None, ""),
        };
        let danger = matches!(item, MenuItem::Delete | MenuItem::DeleteFolder(_));
        Self { group, icon, key, danger }
    }
}

/// The line between two groups.
pub(super) fn menu_line() -> Div {
    div().flex_none().h(px(1.)).mx(px(6.)).my(px(4.)).bg(Theme::border())
}
