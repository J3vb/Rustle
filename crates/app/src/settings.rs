//! What the user chose on the Settings screen. Saved to `settings.json` in the config folder.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

/// How big all text in the window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    Small,
    #[default]
    Normal,
    Large,
    ExtraLarge,
}

impl TextSize {
    pub const ALL: [TextSize; 4] = [TextSize::Small, TextSize::Normal, TextSize::Large, TextSize::ExtraLarge];

    pub fn label(self) -> &'static str {
        match self {
            TextSize::Small => "Small",
            TextSize::Normal => "Normal",
            TextSize::Large => "Large",
            TextSize::ExtraLarge => "Extra large",
        }
    }

    /// The window's base text size in pixels. Rows and buttons grow with it.
    pub fn base_px(self) -> f32 {
        match self {
            TextSize::Small => 14.,
            TextSize::Normal => 16.,
            TextSize::Large => 18.,
            TextSize::ExtraLarge => 20.,
        }
    }
}

/// Room between the lines of a message you read or write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineSpacing {
    #[default]
    Normal,
    Wide,
    ExtraWide,
}

impl LineSpacing {
    pub const ALL: [LineSpacing; 3] = [LineSpacing::Normal, LineSpacing::Wide, LineSpacing::ExtraWide];

    pub fn label(self) -> &'static str {
        match self {
            LineSpacing::Normal => "Normal",
            LineSpacing::Wide => "Wide",
            LineSpacing::ExtraWide => "Extra wide",
        }
    }

    /// Line height of message text, in pixels at Normal text size.
    pub fn line_px(self) -> f32 {
        match self {
            LineSpacing::Normal => 20.,
            LineSpacing::Wide => 25.,
            LineSpacing::ExtraWide => 30.,
        }
    }
}

/// Dark or light colours for the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    /// Light or dark, as Windows is set (Settings > Personalization > Colors).
    FollowWindows,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::Dark, Appearance::Light, Appearance::FollowWindows];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
            Appearance::FollowWindows => "Like Windows",
        }
    }

    pub fn is_light(self, windows_is_light: bool) -> bool {
        match self {
            Appearance::Dark => false,
            Appearance::Light => true,
            Appearance::FollowWindows => windows_is_light,
        }
    }
}

/// How a mail that was made as a web page (HTML) is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailLook {
    /// As its sender made it: layout, colours, tables and pictures.
    #[default]
    Original,
    /// The text only, in your own font and size.
    Clean,
}

/// What a notice (new mail, calendar reminder) may say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeDetails {
    /// Hidden while an unlock password is set: whoever may not open the mail may not read it in a notice either.
    #[default]
    HideWhenLocked,
    Show,
    Hide,
}

impl NoticeDetails {
    pub fn hide(self, password_set: bool) -> bool {
        match self {
            NoticeDetails::HideWhenLocked => password_set,
            NoticeDetails::Show => false,
            NoticeDetails::Hide => true,
        }
    }
}

/// Fonts that come with Rustle. Both are made to be easy to read.
pub const BUNDLED_FONTS: [&str; 2] = ["OpenDyslexic", "Atkinson Hyperlegible"];
/// Fonts offered when the computer has them.
pub const SYSTEM_FONTS: [&str; 5] = ["Verdana", "Tahoma", "Calibri", "Comic Sans MS", "Lexend"];

/// Minutes between automatic checks of all folders. 0: only when asked (F5).
pub const SYNC_CHOICES: [u32; 5] = [1, 5, 15, 30, 0];

pub fn sync_label(minutes: u32) -> String {
    match minutes {
        0 => "Only with F5".into(),
        1 => "1 minute".into(),
        n => format!("{n} minutes"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub text_size: TextSize,
    pub line_spacing: LineSpacing,
    /// Font family for the whole window. Empty: the system's standard font.
    pub font: String,
    /// Minutes between automatic checks of all folders. 0: only when asked.
    pub sync_minutes: u32,
    /// Show a system notification when new mail arrives.
    pub notify_new_mail: bool,
    /// Pictures a message loads from the web wait for a click. The sender of such a
    /// picture can see that, and when, the message was opened.
    pub ask_before_web_pictures: bool,
    /// Show mail that answers each other as one row in the list.
    pub conversations: bool,
    /// The calendar shows the month or the week.
    pub calendar_mode: crate::calendar_state::CalendarMode,
    /// Show reminders of calendar events (in the window and as a system notification).
    pub calendar_reminders: bool,
    /// Show week numbers in the month and week view.
    pub calendar_week_numbers: bool,
    /// How HTML mail is shown. Each mail also has a switch.
    pub mail_look: MailLook,
    /// Today's events under the folder list.
    pub show_agenda: bool,
    /// With an unlock password: lock after this many minutes without keyboard or mouse. 0: never.
    pub lock_after_minutes: u32,
    /// With an unlock password: lock when Windows locks or the PC goes to sleep.
    pub lock_with_windows: bool,
    /// The column the mail list is sorted on, and which way.
    pub list_order: rustle_storage::ListOrder,
    /// Seconds a sent message waits, with an Undo button, before it goes out. 0: off.
    pub undo_send_seconds: u32,
    /// Whether notices show who wrote and what about. Windows keeps notices and can
    /// show them on the lock screen.
    pub notice_details: NoticeDetails,
    /// Dark or light colours.
    pub appearance: Appearance,
    /// Show the original look of a mail in dark colours, like the rest of the window.
    pub dark_mail: bool,
    /// Closing the main window keeps Rustle running in the tray (Windows).
    pub close_to_tray: bool,
    /// Spell check while writing: "" is Windows' own language, "off", or a language like "nl-BE".
    pub spell_language: String,
    /// Look for a newer Rustle by itself once a day (Settings › About).
    pub check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            text_size: TextSize::default(),
            line_spacing: LineSpacing::default(),
            font: String::new(),
            sync_minutes: 5,
            notify_new_mail: true,
            ask_before_web_pictures: true,
            conversations: true,
            calendar_mode: Default::default(),
            calendar_reminders: true,
            calendar_week_numbers: true,
            mail_look: MailLook::default(),
            show_agenda: true,
            lock_after_minutes: 15,
            lock_with_windows: true,
            list_order: Default::default(),
            undo_send_seconds: 10,
            notice_details: NoticeDetails::default(),
            appearance: Appearance::default(),
            dark_mail: false,
            close_to_tray: true,
            spell_language: String::new(),
            check_updates: true,
        }
    }
}

/// Minutes away before Rustle locks itself. 0: never.
pub const LOCK_CHOICES: [u32; 5] = [5, 15, 30, 60, 0];

pub fn lock_label(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        60 => "1 hour".into(),
        n => format!("{n} minutes"),
    }
}

impl Settings {
    /// How long without keyboard or mouse before Rustle locks itself; `None`: never.
    pub fn lock_after(&self) -> Option<Duration> {
        (self.lock_after_minutes > 0).then(|| Duration::from_secs(u64::from(self.lock_after_minutes) * 60))
    }

    pub fn sync_interval(&self) -> Option<Duration> {
        (self.sync_minutes > 0).then(|| Duration::from_secs(u64::from(self.sync_minutes) * 60))
    }

    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                warn!(error = %e, "settings.json unreadable, using defaults");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir)?;
        // Write and flush a sibling first. A full disk must leave the previous settings intact.
        let mut pending = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(pending.as_file_mut(), self).map_err(std::io::Error::other)?;
        pending.as_file().sync_all()?;
        pending.persist(path).map_err(|e| e.error)?;
        debug!("settings saved");
        Ok(())
    }
}

/// Where the settings live. `None` (demo mode, tests) means don't save.
#[derive(Debug, Clone, Default)]
pub struct SettingsFile(pub Option<PathBuf>);

impl SettingsFile {
    pub fn for_profile(dir: &Path, demo: bool) -> Self {
        Self((!demo).then(|| dir.join("settings.json")))
    }

    pub fn load(&self) -> Settings {
        self.0.as_deref().map(Settings::load).unwrap_or_default()
    }

    pub fn save(&self, settings: &Settings) -> std::io::Result<()> {
        self.0.as_deref().map_or(Ok(()), |path| settings.save(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Security review, Dec 2026 (finding 12): Windows keeps the text of notices and can show
    /// it on the lock screen, also when Rustle itself is locked with a password.
    #[test]
    fn notices_hide_details_when_an_unlock_password_is_set() {
        let standard = Settings::default().notice_details;
        assert!(standard.hide(true));
        assert!(!standard.hide(false));
        assert!(NoticeDetails::Hide.hide(false));
        assert!(!NoticeDetails::Show.hide(true));
        let old: Settings = serde_json::from_str(r#"{"sync_minutes": 5}"#).unwrap();
        assert_eq!(old.notice_details, NoticeDetails::HideWhenLocked, "older settings files get the safe choice");
    }

    #[test]
    fn defaults_match_how_rustle_looked_before_settings_existed() {
        let s = Settings::default();
        assert_eq!(s.text_size.base_px(), 16.);
        assert_eq!(s.line_spacing.line_px(), 20.);
        assert_eq!(s.font, "");
        assert_eq!(s.sync_interval(), Some(Duration::from_secs(300)));
        assert!(s.notify_new_mail);
    }

    /// Loading a web picture tells its sender the mail was opened, so the safe choice is the default.
    #[test]
    fn web_pictures_ask_first_unless_the_user_chose_otherwise() {
        assert!(Settings::default().ask_before_web_pictures);
        let s: Settings = serde_json::from_str(r#"{"ask_before_web_pictures":false}"#).unwrap();
        assert!(!s.ask_before_web_pictures);
    }

    /// A settings file from before locking existed gets the safe choices: lock after 15 minutes and with Windows.
    #[test]
    fn locking_is_on_unless_the_user_turned_it_off() {
        let old: Settings = serde_json::from_str(r#"{"sync_minutes":15}"#).unwrap();
        assert_eq!(old.lock_after(), Some(Duration::from_secs(15 * 60)));
        assert!(old.lock_with_windows);
        let off: Settings = serde_json::from_str(r#"{"lock_after_minutes":0,"lock_with_windows":false}"#).unwrap();
        assert_eq!(off.lock_after(), None);
        assert!(!off.lock_with_windows);
        assert_eq!(lock_label(0), "Never");
        assert_eq!(lock_label(60), "1 hour");
    }

    /// A settings file from before the original look existed has no line for it.
    #[test]
    fn mail_look_is_original_unless_the_user_chose_clean() {
        let old: Settings = serde_json::from_str(r#"{"sync_minutes":15}"#).unwrap();
        assert_eq!(old.mail_look, MailLook::Original);
        let s: Settings = serde_json::from_str(r#"{"mail_look":"clean"}"#).unwrap();
        assert_eq!(s.mail_look, MailLook::Clean);
        assert!(serde_json::to_string(&s).unwrap().contains(r#""mail_look":"clean""#));
    }

    #[test]
    fn save_and_load_roundtrip_and_a_bad_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile(Some(dir.path().join("sub/settings.json")));
        assert_eq!(file.load(), Settings::default(), "no file yet");
        let s = Settings {
            text_size: TextSize::ExtraLarge,
            line_spacing: LineSpacing::Wide,
            font: "OpenDyslexic".into(),
            sync_minutes: 0,
            notify_new_mail: false,
            ask_before_web_pictures: false,
            conversations: false,
            calendar_mode: crate::calendar_state::CalendarMode::Week,
            calendar_reminders: false,
            calendar_week_numbers: false,
            mail_look: MailLook::Clean,
            show_agenda: false,
            lock_after_minutes: 60,
            lock_with_windows: false,
            list_order: rustle_storage::ListOrder { by: rustle_storage::SortBy::Subject, ascending: true },
            undo_send_seconds: 0,
            notice_details: NoticeDetails::Show,
            appearance: Appearance::FollowWindows,
            dark_mail: true,
            close_to_tray: false,
            spell_language: "nl-BE".into(),
            check_updates: false,
        };
        file.save(&s).unwrap();
        assert_eq!(file.load(), s);
        assert_eq!(s.sync_interval(), None);

        std::fs::write(file.0.as_ref().unwrap(), "not json").unwrap();
        assert_eq!(file.load(), Settings::default());
    }

    /// A settings file from an older or newer version must not reset everything.
    #[test]
    fn missing_and_unknown_fields_are_fine() {
        let s: Settings = serde_json::from_str(r#"{"text_size":"large","from_the_future":1}"#).unwrap();
        assert_eq!(s, Settings { text_size: TextSize::Large, ..Settings::default() });
    }

    #[test]
    fn the_demo_cannot_read_or_change_a_real_profile() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::for_profile(dir.path(), false);
        let demo = SettingsFile::for_profile(dir.path(), true);
        let real = Settings { sync_minutes: 77, ..Default::default() };
        file.save(&real).unwrap();
        assert_eq!(demo.load(), Settings::default());
        demo.save(&Settings::default()).unwrap();
        assert_eq!(file.load(), real);
        file.save(&Settings::default()).unwrap();
        assert_eq!(file.load(), Settings::default());
    }

    #[test]
    fn without_a_file_nothing_is_written() {
        let file = SettingsFile(None);
        file.save(&Settings::default()).unwrap();
        assert_eq!(file.load(), Settings::default());
    }

    #[test]
    fn sync_choices_read_well() {
        let labels: Vec<String> = SYNC_CHOICES.iter().map(|m| sync_label(*m)).collect();
        assert_eq!(labels, vec!["1 minute", "5 minutes", "15 minutes", "30 minutes", "Only with F5"]);
    }
}
