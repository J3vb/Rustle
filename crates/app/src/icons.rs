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
        let hex = match self {
            Icon::Inbox => 0x6CA6F0,
            Icon::Drafts => 0xB48CF0,
            Icon::Sent => 0x6CC79A,
            Icon::Spam => 0xE8914F,
            Icon::Trash => 0x9AA3AE,
            Icon::Archive => 0xD9B45A,
            _ => 0xC9A45C,
        };
        rgb(hex).into()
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

    const ALL: [Icon; 13] = [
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
