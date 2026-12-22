//! How a line of a right-click menu looks: its icon in the colour of its kind, the key
//! that does the same, and its group. A thin line is drawn between two groups.

use gpui::{Div, Hsla, div, px};

use super::menu::MenuItem;
use super::*;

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
        // The colours of the folder list, so one kind has one colour everywhere.
        let blue = Icon::Inbox.folder_color();
        let green = Icon::Sent.folder_color();
        let purple = Icon::Drafts.folder_color();
        let orange = Icon::Spam.folder_color();
        let gold = Icon::Archive.folder_color();
        let tan = Icon::Folder.folder_color();
        let grey = Icon::Trash.folder_color();
        let red = Theme::error();
        let (group, icon, key) = match item {
            MenuItem::Reply => (0, Some((Icon::Reply, blue)), "Ctrl R"),
            MenuItem::ReplyAll => (0, Some((Icon::ReplyAll, blue)), "Ctrl Shift R"),
            MenuItem::Forward => (0, Some((Icon::Forward, blue)), "Ctrl F"),
            MenuItem::ToggleRead if text == "Mark unread" => (1, Some((Icon::MailUnread, purple)), "U"),
            MenuItem::ToggleRead => (1, Some((Icon::MailOpen, purple)), "U"),
            MenuItem::ToggleFlag => (1, Some((Icon::Flag, orange)), "F"),
            MenuItem::Snooze => (1, Some((Icon::Clock, purple)), "B"),
            MenuItem::Archive => (2, Some((Icon::Archive, gold)), "A"),
            MenuItem::Spam if text == "Not spam" => (2, Some((Icon::NotSpam, orange)), ""),
            MenuItem::Spam => (2, Some((Icon::Spam, orange)), ""),
            MenuItem::Move => (2, Some((Icon::MoveTo, tan)), "M"),
            MenuItem::Delete => (2, Some((Icon::Trash, red)), "Del"),
            MenuItem::SaveEml => (3, Some((Icon::Download, green)), ""),
            MenuItem::Print => (3, Some((Icon::Printer, grey)), ""),
            MenuItem::CopyText => (3, Some((Icon::Copy, grey)), "Ctrl C"),
            MenuItem::OpenWindow => (3, Some((Icon::PopOut, grey)), ""),
            MenuItem::ReadAloud => (3, Some((Icon::Speaker, grey)), "Ctrl Shift U"),
            MenuItem::ViewSource => (3, Some((Icon::Code, grey)), "Ctrl U"),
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
