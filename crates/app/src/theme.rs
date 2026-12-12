use gpui::{Hsla, rgb};

pub struct Theme;

impl Theme {
    pub fn bg() -> Hsla {
        rgb(0x1e1f22).into()
    }
    pub fn panel() -> Hsla {
        rgb(0x2b2d30).into()
    }
    pub fn border() -> Hsla {
        rgb(0x393b40).into()
    }
    pub fn hover() -> Hsla {
        rgb(0x35373c).into()
    }
    pub fn selected() -> Hsla {
        rgb(0x2e436e).into()
    }
    pub fn text() -> Hsla {
        rgb(0xdfe1e5).into()
    }
    pub fn muted() -> Hsla {
        rgb(0x8c8f96).into()
    }
    pub fn accent() -> Hsla {
        rgb(0x548af7).into()
    }
    pub fn error() -> Hsla {
        rgb(0xf75464).into()
    }
    pub fn warn() -> Hsla {
        rgb(0xe0a84e).into()
    }
    pub fn debug() -> Hsla {
        rgb(0x6f737a).into()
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
}
