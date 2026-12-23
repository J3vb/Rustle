//! The small line icons of the "Night refined" look: 24 × 24 drawings, drawn at
//! 12 to 16 pixels in one colour. They live in the code, so there is no file to
//! find at run time.

use gpui::{Hsla, Rems, Styled, Svg, Transformation, percentage, rgb, svg};
use rustle_domain::FolderRole;

use crate::theme::scaled;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Chevron,
    Envelope,
    Inbox,
    Drafts,
    Sent,
    Spam,
    Trash,
    Archive,
    Folder,
    Calendar,
    Person,
    Plus,
    Gear,
    Reply,
    ReplyAll,
    Forward,
    MailOpen,
    MailUnread,
    Flag,
    /// A filled flag: the mail is flagged.
    FlagOn,
    Copy,
    NotSpam,
    MoveTo,
    Clock,
    More,
    Columns,
    Sync,
    Activity,
    WinMinimize,
    WinMaximize,
    WinRestore,
    WinClose,
    Clip,
    Speaker,
    /// Stop reading aloud: a square in a ring.
    StopReading,
    Printer,
    PopOut,
    Check,
    Template,
    Search,
    Book,
    Group,
    Globe,
    Warning,
    /// An arrow down onto a line: download, update.
    Download,
    ArrowUp,
    ArrowDown,
    /// Angle brackets: the source of a mail.
    Code,
    /// A funnel: mail rules.
    Rule,
    Eye,
    EyeOff,
}

macro_rules! drawing {
    ($width:literal, $body:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width=""#,
            $width,
            r#"" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</svg>"
        )
        .as_bytes()
    };
}

impl Icon {
    fn data(self) -> &'static [u8] {
        match self {
            Icon::Chevron => drawing!("2.2", r#"<path d="M9 6l6 6-6 6"/>"#),
            Icon::Envelope => {
                drawing!("1.7", r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M3.5 7l8.5 6 8.5-6"/>"#)
            }
            Icon::Inbox => drawing!("1.7", r#"<path d="M3 13h5l1.5 3h5l1.5-3h5"/><path d="M5.5 5h13L21 13v6H3v-6z"/>"#),
            Icon::Drafts => drawing!("1.7", r#"<path d="M4 20h4L19 9l-4-4L4 16z"/><path d="M13 7l4 4"/>"#),
            Icon::Sent => drawing!("1.7", r#"<path d="M21 3L3 10.5l7 3 3 7.5z"/><path d="M10 13.5L21 3"/>"#),
            Icon::Spam => drawing!(
                "1.7",
                r#"<path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z"/><path d="M12 8v5"/><path d="M12 16.5v.5"/>"#
            ),
            Icon::Trash => {
                drawing!("1.7", r#"<path d="M4 7h16"/><path d="M9 7V4h6v3"/><path d="M6 7l1 13h10l1-13"/>"#)
            }
            Icon::Archive => drawing!(
                "1.7",
                r#"<rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8v12h14V8"/><path d="M10 12h4"/>"#
            ),
            Icon::Folder => drawing!(
                "1.7",
                r#"<path d="M3 6.5A1.5 1.5 0 0 1 4.5 5H9l2 2.5h8.5A1.5 1.5 0 0 1 21 9v9.5a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18.5z"/>"#
            ),
            Icon::Calendar => {
                drawing!("1.6", r#"<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4"/>"#)
            }
            Icon::Person => {
                drawing!("1.6", r#"<circle cx="12" cy="8" r="4"/><path d="M4 21c1-4 4-6 8-6s7 2 8 6"/>"#)
            }
            Icon::Plus => drawing!("2.2", r#"<path d="M12 5v14M5 12h14"/>"#),
            Icon::Gear => drawing!(
                "1.6",
                r#"<circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M2 12h3M19 12h3M4.9 19.1L7 17M17 7l2.1-2.1"/>"#
            ),
            Icon::Reply => drawing!("1.8", r#"<path d="M9 6l-6 6 6 6"/><path d="M3 12h10a8 8 0 0 1 8 8"/>"#),
            Icon::ReplyAll => drawing!(
                "1.8",
                r#"<path d="M7 6l-6 6 6 6"/><path d="M13 6l-6 6 6 6"/><path d="M7 12h7a8 8 0 0 1 8 8"/>"#
            ),
            Icon::Forward => drawing!("1.8", r#"<path d="M15 6l6 6-6 6"/><path d="M21 12H11a8 8 0 0 0-8 8"/>"#),
            Icon::MailOpen => drawing!(
                "1.7",
                r#"<path d="M3 10l9-6 9 6v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z"/><path d="M3.5 10.5l8.5 5.5 8.5-5.5"/>"#
            ),
            Icon::MailUnread => drawing!(
                "1.7",
                r#"<path d="M14 5H5a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-5"/><path d="M3.5 7.5l8.5 6 3-2.1"/><circle cx="19.5" cy="5.5" r="2.5"/>"#
            ),
            Icon::Flag => drawing!("1.7", r#"<path d="M5 21V4"/><path d="M5 4h13l-3 4.5 3 4.5H5"/>"#),
            Icon::FlagOn => {
                drawing!("1.7", r#"<path d="M5 21V4"/><path fill="black" d="M5 4h13l-3 4.5 3 4.5H5"/>"#)
            }
            Icon::Copy => drawing!(
                "1.7",
                r#"<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/>"#
            ),
            Icon::NotSpam => drawing!(
                "1.7",
                r#"<path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z"/><path d="M8.5 12l2.5 2.5 4.5-5"/>"#
            ),
            Icon::MoveTo => drawing!(
                "1.7",
                r#"<path d="M3 6.5A1.5 1.5 0 0 1 4.5 5H9l2 2.5h8.5A1.5 1.5 0 0 1 21 9v9.5a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18.5z"/><path d="M8.5 14h7"/><path d="M13 11.5l2.5 2.5-2.5 2.5"/>"#
            ),
            Icon::Clock => drawing!("1.7", r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>"#),
            Icon::More => drawing!("2.6", r#"<path d="M5 12h.01M12 12h.01M19 12h.01"/>"#),
            Icon::Columns => {
                drawing!("1.8", r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16M15 4v16"/>"#)
            }
            Icon::Sync => drawing!(
                "1.7",
                r#"<path d="M20 12a8 8 0 0 1-14 5.3M4 12a8 8 0 0 1 14-5.3"/><path d="M18.5 3v4h-4M5.5 21v-4h4"/>"#
            ),
            Icon::Activity => drawing!("1.7", r#"<path d="M2.5 12h4.5l3-7 4.5 14 3-7h4"/>"#),
            // The window buttons: thin lines like the ones Windows draws itself.
            Icon::WinMinimize => drawing!("1.6", r#"<path d="M4 12h16"/>"#),
            Icon::WinMaximize => drawing!("1.6", r#"<rect x="4" y="4" width="16" height="16" rx="1"/>"#),
            Icon::WinRestore => {
                drawing!(
                    "1.6",
                    r#"<rect x="4" y="8" width="12" height="12" rx="1"/><path d="M8 8V5a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1h-3"/>"#
                )
            }
            Icon::WinClose => drawing!("1.6", r#"<path d="M4.5 4.5l15 15M19.5 4.5l-15 15"/>"#),
            Icon::Clip => drawing!(
                "1.8",
                r#"<path d="M21.4 11.1l-9.2 9.1a6 6 0 0 1-8.5-8.5l9.2-9.1a4 4 0 0 1 5.7 5.6l-9.2 9.2a2 2 0 0 1-2.8-2.8l8.5-8.5"/>"#
            ),
            Icon::Speaker => drawing!(
                "1.7",
                r#"<path d="M4 9.5h3.5L12 5v14l-4.5-4.5H4z"/><path d="M15.5 9a4 4 0 0 1 0 6"/><path d="M18 6.5a7.5 7.5 0 0 1 0 11"/>"#
            ),
            Icon::StopReading => {
                drawing!("1.7", r#"<circle cx="12" cy="12" r="9"/><rect x="9" y="9" width="6" height="6" rx="1"/>"#)
            }
            Icon::Printer => drawing!(
                "1.7",
                r#"<path d="M7 9V3.5h10V9"/><rect x="3.5" y="9" width="17" height="8" rx="1.5"/><path d="M7 14h10v6.5H7z"/>"#
            ),
            Icon::PopOut => drawing!(
                "1.7",
                r#"<path d="M14 3.5h6.5V10"/><path d="M20.5 3.5L12 12"/><path d="M18 14v5a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 4 19V7.5A1.5 1.5 0 0 1 5.5 6H10"/>"#
            ),
            Icon::Check => drawing!("2.2", r#"<path d="M4.5 12.5l4.5 4.5 10.5-10.5"/>"#),
            Icon::Template => drawing!(
                "1.7",
                r#"<rect x="4.5" y="3" width="15" height="18" rx="2"/><path d="M8.5 8h7M8.5 12h7M8.5 16h4.5"/>"#
            ),
            Icon::Search => drawing!("1.8", r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5l5 5"/>"#),
            Icon::Book => drawing!(
                "1.7",
                r#"<path d="M5 4h12.5a1.5 1.5 0 0 1 1.5 1.5V20H6.5A1.5 1.5 0 0 1 5 18.5z"/><path d="M5 18.5A1.5 1.5 0 0 1 6.5 17H19"/>"#
            ),
            Icon::Group => drawing!(
                "1.7",
                r#"<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20c.7-3.6 3.3-5.4 6.5-5.4s5.8 1.8 6.5 5.4"/><path d="M15.5 4.8a3.5 3.5 0 0 1 0 6.4M18 14.9c1.8.6 3 2.3 3.5 5.1"/>"#
            ),
            Icon::Globe => drawing!(
                "1.7",
                r#"<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17M12 3.5c2.3 2.3 3.4 5.2 3.4 8.5s-1.1 6.2-3.4 8.5M12 3.5C9.7 5.8 8.6 8.7 8.6 12s1.1 6.2 3.4 8.5"/>"#
            ),
            Icon::Warning => drawing!(
                "1.9",
                r#"<path d="M10.3 3.9L2.4 18a2 2 0 0 0 1.7 3h15.8a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><path d="M12 9v4"/><path d="M12 17v.5"/>"#
            ),
            Icon::Download => drawing!("2", r#"<path d="M12 4v11"/><path d="M7 10.5l5 5 5-5"/><path d="M5 20h14"/>"#),
            Icon::ArrowUp => drawing!("1.7", r#"<path d="M12 19V5"/><path d="M6 11l6-6 6 6"/>"#),
            Icon::ArrowDown => drawing!("1.7", r#"<path d="M12 5v14"/><path d="M6 13l6 6 6-6"/>"#),
            Icon::Code => drawing!("1.7", r#"<path d="M8 7l-5 5 5 5"/><path d="M16 7l5 5-5 5"/>"#),
            Icon::Rule => drawing!("1.7", r#"<path d="M4 5h16l-6 7v6l-4 2v-8z"/>"#),
            Icon::Eye => drawing!(
                "1.7",
                r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="3"/>"#
            ),
            Icon::EyeOff => drawing!(
                "1.7",
                r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><path d="M4 4l16 16"/>"#
            ),
        }
    }

    /// The icon of a folder: by what the folder is for.
    pub fn for_folder(role: Option<FolderRole>) -> Icon {
        match role {
            Some(FolderRole::Inbox) => Icon::Inbox,
            Some(FolderRole::Drafts) => Icon::Drafts,
            Some(FolderRole::Sent) => Icon::Sent,
            Some(FolderRole::Junk) => Icon::Spam,
            Some(FolderRole::Trash) => Icon::Trash,
            Some(FolderRole::Archive) | Some(FolderRole::All) => Icon::Archive,
            None => Icon::Folder,
        }
    }

    /// The colour a folder icon gets in the folder list.
    pub fn folder_color(self) -> Hsla {
        let (dark, light) = match self {
            Icon::Inbox => (0x6CA6F0, 0x2F68B8),
            Icon::Drafts => (0xB48CF0, 0x7650C0),
            Icon::Sent => (0x6CC79A, 0x2C8456),
            Icon::Spam => (0xE8914F, 0xB85A17),
            Icon::Trash => (0x9AA3AE, 0x6B7480),
            Icon::Archive => (0xD9B45A, 0x9A7210),
            _ => (0xC9A45C, 0x9A7A2E),
        };
        rgb(if crate::theme::is_light() { light } else { dark }).into()
    }
}

/// An icon of `size` pixels (at Normal text size) in one colour.
pub fn icon(icon: Icon, size: f32, color: Hsla) -> Svg {
    let size: Rems = scaled(size);
    svg().data(icon.data()).size(size).flex_none().text_color(color)
}

/// The arrow in front of something that opens and closes: it points right when closed, down when open.
pub fn chevron(open: bool, color: Hsla) -> Svg {
    let arrow = icon(Icon::Chevron, 12., color);
    if open { arrow.with_transformation(Transformation::rotate(percentage(0.25))) } else { arrow }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 51] = [
        Icon::Chevron,
        Icon::Envelope,
        Icon::Inbox,
        Icon::Drafts,
        Icon::Sent,
        Icon::Spam,
        Icon::Trash,
        Icon::Archive,
        Icon::Folder,
        Icon::Calendar,
        Icon::Person,
        Icon::Plus,
        Icon::Gear,
        Icon::Reply,
        Icon::ReplyAll,
        Icon::Forward,
        Icon::MailOpen,
        Icon::MailUnread,
        Icon::Flag,
        Icon::FlagOn,
        Icon::Copy,
        Icon::NotSpam,
        Icon::MoveTo,
        Icon::Clock,
        Icon::More,
        Icon::Columns,
        Icon::Sync,
        Icon::Activity,
        Icon::WinMinimize,
        Icon::WinMaximize,
        Icon::WinRestore,
        Icon::WinClose,
        Icon::Clip,
        Icon::Speaker,
        Icon::StopReading,
        Icon::Printer,
        Icon::PopOut,
        Icon::Check,
        Icon::Template,
        Icon::Search,
        Icon::Book,
        Icon::Group,
        Icon::Globe,
        Icon::Warning,
        Icon::Download,
        Icon::ArrowUp,
        Icon::ArrowDown,
        Icon::Code,
        Icon::Rule,
        Icon::Eye,
        Icon::EyeOff,
    ];

    #[test]
    fn every_icon_is_a_drawing_the_renderer_can_read() {
        for icon in ALL {
            let text = std::str::from_utf8(icon.data()).unwrap();
            let tree = usvg::Tree::from_str(text, &usvg::Options::default());
            assert!(tree.is_ok(), "{icon:?} does not parse: {:?}", tree.err());
            assert!(tree.unwrap().root().has_children(), "{icon:?} draws nothing");
        }
    }

    #[test]
    fn folders_get_the_icon_and_colour_of_what_they_are_for() {
        assert_eq!(Icon::for_folder(Some(FolderRole::Inbox)), Icon::Inbox);
        assert_eq!(Icon::for_folder(Some(FolderRole::Junk)), Icon::Spam);
        assert_eq!(Icon::for_folder(Some(FolderRole::All)), Icon::Archive);
        assert_eq!(Icon::for_folder(None), Icon::Folder);
        assert_eq!(Icon::Inbox.folder_color(), rgb(0x6CA6F0).into());
        assert_eq!(Icon::Folder.folder_color(), rgb(0xC9A45C).into());
        let colours: std::collections::HashSet<String> =
            [Icon::Inbox, Icon::Drafts, Icon::Sent, Icon::Spam, Icon::Trash, Icon::Archive, Icon::Folder]
                .iter()
                .map(|i| format!("{:?}", i.folder_color()))
                .collect();
        assert_eq!(colours.len(), 7, "every kind has its own colour");
    }
}
