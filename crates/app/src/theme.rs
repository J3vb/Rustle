//! Colours and sizes of the window. Dark ("Night", compact, Zed-like, from the chosen
//! mockup, design B) or light, as chosen in Settings.
//!
//! Which of the two is a flag of the screen thread, so every `Theme::text()` and the
//! like picks its colour without passing the theme around.

use std::cell::Cell;

use gpui::{Hsla, Rems, WindowAppearance, rems, rgb};

use crate::account_colour::AccountColour;
use crate::settings::Appearance;

pub struct Theme;

thread_local! {
    static LIGHT: Cell<bool> = const { Cell::new(false) };
}

/// Draw with the light colours from now on (or the dark ones). True when that changed.
pub fn set_light(light: bool) -> bool {
    LIGHT.with(|l| l.replace(light) != light)
}

pub fn is_light() -> bool {
    LIGHT.with(Cell::get)
}

/// Use the colours chosen in Settings; `system` is how Windows looks right now.
pub fn use_appearance(choice: Appearance, system: WindowAppearance) -> bool {
    let system_light = matches!(system, WindowAppearance::Light | WindowAppearance::VibrantLight);
    set_light(choice.is_light(system_light))
}

fn pick(dark: u32, light: u32) -> Hsla {
    rgb(if is_light() { light } else { dark }).into()
}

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
        pick(0x1b1d22, 0xffffff)
    }
    pub fn sidebar() -> Hsla {
        pick(0x1f2127, 0xf4f5f7)
    }
    pub fn bar() -> Hsla {
        pick(0x23262d, 0xeceef1)
    }
    pub fn border() -> Hsla {
        pick(0x31353d, 0xd3d7de)
    }
    /// Edges of inputs, chips and dialogs.
    pub fn input_border() -> Hsla {
        pick(0x3a3f48, 0xb9bfc8)
    }
    /// Links in mail text.
    pub fn link() -> Hsla {
        pick(0x7fb4e8, 0x1d5fb0)
    }
    /// The bar beside quoted text in replies.
    pub fn quote_bar() -> Hsla {
        pick(0x4a505b, 0xc3c8d0)
    }
    /// Background of a chosen chip (accent, dimmed).
    pub fn accent_soft() -> Hsla {
        pick(0x3a2e25, 0xfbe6d4)
    }
    pub fn row_border() -> Hsla {
        pick(0x25282f, 0xeceef1)
    }
    pub fn hover() -> Hsla {
        pick(0x2a2d35, 0xe6e9ee)
    }
    pub fn selected() -> Hsla {
        pick(0x2c3340, 0xd9e4f4)
    }
    /// Background of text marked with the mouse in a message.
    pub fn text_marked() -> Hsla {
        pick(0x34496b, 0xb3d1f7)
    }
    pub fn text() -> Hsla {
        pick(0xd6d9de, 0x1f2328)
    }
    pub fn text_read() -> Hsla {
        pick(0xc3c7ce, 0x454b54)
    }
    pub fn bright() -> Hsla {
        pick(0xffffff, 0x000000)
    }
    pub fn muted() -> Hsla {
        pick(0x8a919c, 0x646b76)
    }
    pub fn accent() -> Hsla {
        pick(0xe8914f, 0xb85a17)
    }
    pub fn ok() -> Hsla {
        pick(0x7bc47f, 0x2b7a30)
    }
    pub fn error() -> Hsla {
        pick(0xf28b82, 0xc0261d)
    }
    /// The scam warning on a mail: a dark red ground, its edge and its text.
    pub fn scam_bg() -> Hsla {
        pick(0x3a2224, 0xfdecea)
    }
    pub fn scam_border() -> Hsla {
        pick(0x7a3a3a, 0xe8a39d)
    }
    pub fn scam_text() -> Hsla {
        pick(0xebc3c0, 0x5c1a15)
    }
    pub fn warn() -> Hsla {
        pick(0xf59e0b, 0xa85a04)
    }
    pub fn debug() -> Hsla {
        pick(0x6f737a, 0x8a8f96)
    }

    /// One colour per account, in the order accounts were added.
    pub fn account_color(index: usize) -> Hsla {
        const DARK: [u32; 5] = [0xf59e0b, 0xf28b82, 0x7aa2f7, 0x7bc47f, 0xc9b8ff];
        const LIGHT: [u32; 5] = [0xc27c06, 0xd2453a, 0x3f6fd9, 0x3c8f41, 0x8061c9];
        pick(DARK[index % DARK.len()], LIGHT[index % LIGHT.len()])
    }

    /// The colour of a mail account: its envelope, its name and its label in All inboxes.
    pub fn account_tint(colour: AccountColour) -> Hsla {
        let (dark, light) = match colour {
            AccountColour::Amber => (0xE0B44C, 0x80600C),
            AccountColour::Orange => (0xE8914F, 0xA34E12),
            AccountColour::Red => (0xF28B82, 0xB5332A),
            AccountColour::Pink => (0xEE8FC0, 0xA8336F),
            AccountColour::Purple => (0xB48CF0, 0x6C45B5),
            AccountColour::Blue => (0x6CA6F0, 0x275CA6),
            AccountColour::Sky => (0x64C3E8, 0x0C6685),
            AccountColour::Teal => (0x5CC6B4, 0x0F6C5E),
            AccountColour::Green => (0x6CC79A, 0x226E46),
            AccountColour::Grey => (0xA9B0BB, 0x525A66),
        };
        pick(dark, light)
    }

    /// Soft fills in an account's colour: its name line in the folder list, the
    /// same under the mouse, the folders below it, and its mail in All inboxes.
    pub fn account_head(colour: AccountColour) -> Hsla {
        Self::account_tint(colour).alpha(0.18)
    }
    pub fn account_head_hover(colour: AccountColour) -> Hsla {
        Self::account_tint(colour).alpha(0.28)
    }
    pub fn account_block(colour: AccountColour) -> Hsla {
        Self::account_tint(colour).alpha(0.07)
    }
    pub fn account_row(colour: AccountColour) -> Hsla {
        Self::account_tint(colour).alpha(0.09)
    }

    /// The square with a person's initials on the contacts screen.
    pub fn initials_bg() -> Hsla {
        pick(0x3a3550, 0xe6e0f7)
    }

    pub fn initials_text() -> Hsla {
        pick(0xc9b8ff, 0x5a3fa8)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let lum = |c: Hsla| {
            let c = c.to_rgb();
            let f = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// A see-through colour as it looks on a ground.
    fn over(fill: Hsla, ground: Hsla) -> Hsla {
        let (f, g) = (fill.to_rgb(), ground.to_rgb());
        let mix = |f_: f32, g_: f32| f_ * f.a + g_ * (1. - f.a);
        gpui::Rgba { r: mix(f.r, g.r), g: mix(f.g, g.g), b: mix(f.b, g.b), a: 1. }.into()
    }

    #[test]
    fn both_looks_keep_text_readable() {
        for light in [false, true] {
            set_light(light);
            for bg in [Theme::bg(), Theme::sidebar(), Theme::bar(), Theme::hover(), Theme::selected()] {
                assert!(contrast(Theme::text(), bg) >= 7., "text, light={light}");
                assert!(contrast(Theme::text_read(), bg) >= 4.5, "read text, light={light}");
                assert!(contrast(Theme::link(), bg) >= 4.5, "links, light={light}");
                assert!(contrast(Theme::error(), bg) >= 4.5, "errors, light={light}");
                assert!(contrast(Theme::muted(), bg) >= 3., "muted text, light={light}");
            }
            assert!(contrast(Theme::scam_text(), Theme::scam_bg()) >= 7., "scam text, light={light}");
            assert!(contrast(Theme::error(), Theme::scam_bg()) >= 4.5, "scam title, light={light}");
            for c in AccountColour::ALL {
                let tint = Theme::account_tint(c);
                let head = over(Theme::account_head(c), Theme::sidebar());
                let row = over(Theme::account_row(c), Theme::bg());
                let block = over(Theme::account_block(c), Theme::sidebar());
                assert!(contrast(tint, head) >= 3., "{c:?} name, light={light}");
                assert!(contrast(Theme::bg(), tint) >= 4.5, "{c:?} label in All inboxes, light={light}");
                assert!(contrast(Theme::text_read(), row) >= 4.5, "{c:?} read mail, light={light}");
                assert!(contrast(Theme::muted(), row) >= 3., "{c:?} muted on a row, light={light}");
                assert!(contrast(Theme::text(), block) >= 7., "{c:?} folders, light={light}");
            }
        }
        set_light(false);
    }

    #[test]
    fn the_choice_and_windows_decide_the_look() {
        assert!(use_appearance(Appearance::Light, WindowAppearance::Dark));
        assert!(is_light());
        assert!(!use_appearance(Appearance::Light, WindowAppearance::Dark), "no change the second time");
        assert!(use_appearance(Appearance::FollowWindows, WindowAppearance::Dark));
        assert!(!is_light());
        use_appearance(Appearance::FollowWindows, WindowAppearance::VibrantLight);
        assert!(is_light());
        use_appearance(Appearance::Dark, WindowAppearance::Light);
        assert!(!is_light());
    }
}
