//! "Night" theme: dark, compact, Zed-like. Colours from the chosen mockup (design B).

use gpui::{Hsla, Rems, rems, rgb};

pub struct Theme;

/// Make the fonts that come with Rustle usable by name (see `assets/fonts`).
pub fn add_bundled_fonts(cx: &gpui::App) {
    let fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
        include_bytes!("../../../assets/fonts/OpenDyslexic-Regular.otf").as_slice().into(),
        include_bytes!("../../../assets/fonts/OpenDyslexic-Bold.otf").as_slice().into(),
        include_bytes!("../../../assets/fonts/AtkinsonHyperlegible-Regular.ttf").as_slice().into(),
        include_bytes!("../../../assets/fonts/AtkinsonHyperlegible-Bold.ttf").as_slice().into(),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(error = %e, "could not load the fonts that come with Rustle");
    }
}

/// A size given in pixels at Normal text size. It grows and shrinks with the
/// text size chosen in Settings (GPUI's "rem"), so rows keep fitting their text.
pub fn scaled(px_at_normal: f32) -> Rems {
    rems(px_at_normal / 16.)
}

impl Theme {
    pub fn bg() -> Hsla {
        rgb(0x1b1d22).into()
    }
    pub fn sidebar() -> Hsla {
        rgb(0x1f2127).into()
    }
    pub fn bar() -> Hsla {
        rgb(0x23262d).into()
    }
    pub fn border() -> Hsla {
        rgb(0x31353d).into()
    }
    /// Edges of inputs, chips and dialogs.
    pub fn input_border() -> Hsla {
        rgb(0x3a3f48).into()
    }
    /// Links in mail text.
    pub fn link() -> Hsla {
        rgb(0x7fb4e8).into()
    }
    /// The bar beside quoted text in replies.
    pub fn quote_bar() -> Hsla {
        rgb(0x4a505b).into()
    }
    /// Background of a chosen chip (accent, dimmed).
    pub fn accent_soft() -> Hsla {
        rgb(0x3a2e25).into()
    }
    pub fn row_border() -> Hsla {
        rgb(0x25282f).into()
    }
    pub fn hover() -> Hsla {
        rgb(0x2a2d35).into()
    }
    pub fn selected() -> Hsla {
        rgb(0x2c3340).into()
    }
    /// Background of text marked with the mouse in a message.
    pub fn text_marked() -> Hsla {
        rgb(0x34496b).into()
    }
    pub fn text() -> Hsla {
        rgb(0xd6d9de).into()
    }
    pub fn text_read() -> Hsla {
        rgb(0xc3c7ce).into()
    }
    pub fn bright() -> Hsla {
        rgb(0xffffff).into()
    }
    pub fn muted() -> Hsla {
        rgb(0x8a919c).into()
    }
    pub fn accent() -> Hsla {
        rgb(0xe8914f).into()
    }
    pub fn ok() -> Hsla {
        rgb(0x7bc47f).into()
    }
    pub fn error() -> Hsla {
        rgb(0xf28b82).into()
    }
    pub fn warn() -> Hsla {
        rgb(0xf59e0b).into()
    }
    pub fn debug() -> Hsla {
        rgb(0x6f737a).into()
    }

    /// One colour per account, in the order accounts were added.
    pub fn account_color(index: usize) -> Hsla {
        const COLORS: [u32; 5] = [0xf59e0b, 0xf28b82, 0x7aa2f7, 0x7bc47f, 0xc9b8ff];
        rgb(COLORS[index % COLORS.len()]).into()
    }

    /// The colour of an account in the folder list: its envelope and its name.
    pub fn account_tint(index: usize) -> Hsla {
        const COLORS: [u32; 6] = [0xE0B44C, 0x6CA6F0, 0x5CC6B4, 0xB48CF0, 0xF28B82, 0x6CC79A];
        rgb(COLORS[index % COLORS.len()]).into()
    }

    pub fn font_family() -> &'static str {
        if cfg!(target_os = "windows") {
            "Segoe UI"
        } else if cfg!(target_os = "macos") {
            ".SystemUIFont"
        } else {
            "Noto Sans"
        }
    }

    pub fn mono_family() -> &'static str {
        if cfg!(target_os = "windows") {
            "Consolas"
        } else if cfg!(target_os = "macos") {
            "Menlo"
        } else {
            "DejaVu Sans Mono"
        }
    }
}
