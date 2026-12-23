//! Settings > Accounts and folders > "Gmail and Outlook sign-in": the user's own app
//! registration ids, kept in `oauth_clients.toml`. Rustle comes without ids of its own.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{App, Context, Entity, Focusable, FontWeight, Window, div, px};
use rustle_accounts::oauth::{ClientConfig, OAuthClients};

use super::{Entry, NextBox, PrevBox, SettingsView, chip};
use crate::input::TextInput;
use crate::tab_inside::tab_inside;
use crate::theme::{Theme, scaled};

/// The setup guide, opened by "How to get these".
pub const GUIDE_URL: &str = "https://github.com/J3vb/Rustle/blob/main/docs/oauth-setup.md";

const NAME: &str = "Gmail and Outlook sign-in";
const HELP: &str = "Rustle comes without sign-in ids of its own. Register it with Google and Microsoft yourself \
                    (about 10 minutes each, see the guide) and paste the client ID here. They are kept in \
                    oauth_clients.toml in Rustle's config folder; changing that file by hand works too. Leave \
                    the boxes of a provider empty to leave it out.";

/// The three boxes and where they are saved.
pub struct SignInFields {
    file: PathBuf,
    _edits: Vec<gpui::Subscription>,
    google_id: Entity<TextInput>,
    google_secret: Entity<TextInput>,
    microsoft_id: Entity<TextInput>,
    /// How the last save went, or that the file could not be read.
    pub note: Option<Result<String, String>>,
}

/// The ids typed in the boxes, checked. Empty boxes leave that provider out.
pub fn read_fields(google_id: &str, google_secret: &str, microsoft_id: &str) -> Result<OAuthClients, String> {
    let (google_id, google_secret, microsoft_id) = (google_id.trim(), google_secret.trim(), microsoft_id.trim());
    let google = match (google_id.is_empty(), google_secret.is_empty()) {
        (true, true) => None,
        (false, false) => {
            if !google_id.ends_with(".apps.googleusercontent.com") || google_id.contains(char::is_whitespace) {
                return Err("The Gmail client ID ends in .apps.googleusercontent.com. Copy it again from the \
                            Google Cloud console."
                    .into());
            }
            Some(ClientConfig { client_id: google_id.into(), client_secret: Some(google_secret.into()) })
        }
        _ => return Err("Gmail needs both the client ID and the client secret of a \"Desktop app\" client.".into()),
    };
    let microsoft = if microsoft_id.is_empty() {
        None
    } else if is_guid(microsoft_id) {
        Some(ClientConfig { client_id: microsoft_id.into(), client_secret: None })
    } else {
        return Err("The Outlook client ID looks like 1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f. It is the \
                    \"Application (client) ID\" of your app registration."
            .into());
    };
    Ok(OAuthClients { google, microsoft })
}

/// Five groups of hex digits, 8-4-4-4-12, joined by dashes.
fn is_guid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn saved_text(clients: &OAuthClients) -> String {
    match (clients.google.is_some(), clients.microsoft.is_some()) {
        (true, true) => "Saved. Gmail and Outlook sign-in use these ids from now on.".into(),
        (true, false) => "Saved. Gmail sign-in uses this id from now on; Outlook has none.".into(),
        (false, true) => "Saved. Outlook sign-in uses this id from now on; Gmail has none.".into(),
        (false, false) => "Saved. No ids are set: Gmail and Outlook can't sign in through the browser. \
                           A Gmail app password still works."
            .into(),
    }
}

impl SettingsView {
    /// Tab goes between the search box and the sign-in boxes.
    pub(super) fn next_box(&mut self, _: &NextBox, window: &mut Window, cx: &mut Context<Self>) {
        tab_inside(&self.focus, true, window, cx);
    }

    pub(super) fn prev_box(&mut self, _: &PrevBox, window: &mut Window, cx: &mut Context<Self>) {
        tab_inside(&self.focus, false, window, cx);
    }

    /// Show the sign-in boxes, filled from `file`. Not called in the demo, so it never
    /// touches the real config folder.
    pub fn use_oauth_file(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        let (own, note) = match OAuthClients::load(&file) {
            Ok(own) => (own, None),
            Err(e) => {
                tracing::warn!(error = %e, "oauth_clients.toml could not be read for Settings");
                (OAuthClients::default(), Some(Err(format!("{e}. Saving writes a new file."))))
            }
        };
        let google = own.google.unwrap_or(ClientConfig { client_id: String::new(), client_secret: None });
        let field = |placeholder: &'static str, name: &'static str, text: String, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = TextInput::new(placeholder, 0, cx).named(name);
                input.set_text(text, cx);
                input
            })
        };
        let google_id = field("….apps.googleusercontent.com", "Gmail client ID", google.client_id.clone(), cx);
        let secret = google.client_secret.clone().unwrap_or_default();
        let google_secret = cx.new(|cx| {
            let mut input = TextInput::new("GOCSPX-…", 0, cx).named("Gmail client secret").password();
            input.set_text(secret, cx);
            input
        });
        let microsoft = own.microsoft.as_ref().map(|m| m.client_id.clone()).unwrap_or_default();
        let microsoft_id = field("Application (client) ID", "Outlook client ID", microsoft, cx);
        let edits = [&google_id, &google_secret, &microsoft_id]
            .into_iter()
            .map(|field| {
                cx.subscribe(field, |this: &mut Self, _, _: &crate::input::Changed, cx| {
                    if let Some(f) = &mut this.sign_in
                        && matches!(f.note, Some(Ok(_)))
                    {
                        f.note = None;
                        cx.notify();
                    }
                })
            })
            .collect();
        self.sign_in = Some(SignInFields { file, google_id, google_secret, microsoft_id, note, _edits: edits });
    }

    /// A sign-in box has the keyboard: the arrow keys are for the text, not for the tabs.
    pub(super) fn typing_sign_in(&self, window: &Window, cx: &App) -> bool {
        self.sign_in.as_ref().is_some_and(|f| {
            [&f.google_id, &f.google_secret, &f.microsoft_id]
                .iter()
                .any(|i| i.read(cx).focus_handle(cx).is_focused(window))
        })
    }

    #[cfg(test)]
    pub fn fill_sign_in(&mut self, google: [&str; 2], microsoft: &str, cx: &mut Context<Self>) {
        let Some(f) = &self.sign_in else { return };
        for (input, text) in [(&f.google_id, google[0]), (&f.google_secret, google[1]), (&f.microsoft_id, microsoft)] {
            input.update(cx, |i, cx| i.set_text(text.to_string(), cx));
        }
    }

    #[cfg(test)]
    pub fn sign_in_texts(&self, cx: &App) -> [String; 3] {
        let f = self.sign_in.as_ref().expect("sign-in boxes shown");
        [&f.google_id, &f.google_secret, &f.microsoft_id].map(|i| i.read(cx).text().to_string())
    }

    #[cfg(test)]
    pub fn sign_in_focus(&self, cx: &App) -> Option<gpui::FocusHandle> {
        self.sign_in.as_ref().map(|f| f.google_id.read(cx).focus_handle(cx))
    }

    fn save_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(fields) = &mut self.sign_in else { return };
        let text = |input: &Entity<TextInput>| input.read(cx).text().to_string();
        let checked = read_fields(&text(&fields.google_id), &text(&fields.google_secret), &text(&fields.microsoft_id));
        fields.note = Some(checked.and_then(|clients| match clients.save(&fields.file) {
            Ok(()) => Ok(saved_text(&clients)),
            Err(e) => {
                tracing::error!(error = %e, "own sign-in ids could not be saved");
                Err(format!("Could not save: {e}"))
            }
        }));
        cx.notify();
    }

    /// "Gmail and Outlook sign-in" on the Accounts and folders tab, when there is a file to keep it in.
    pub(super) fn sign_in_entries(&self, group: &'static str, cx: &mut Context<Self>) -> Vec<Entry> {
        let Some(fields) = &self.sign_in else { return Vec::new() };
        let line = |label: &'static str, input: &Entity<TextInput>| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().w(scaled(150.)).flex_none().text_xs().text_color(Theme::muted()).child(label))
                .child(div().flex_1().min_w_0().child(input.clone()))
        };
        let mut buttons = vec![
            chip("sign-in-save".into(), "Save", false).on_click(cx.listener(|t, _, _, cx| t.save_sign_in(cx))),
            chip("sign-in-guide".into(), "How to get these", false).on_click(cx.listener(|_, _, _, _| {
                tracing::info!("sign-in setup guide opened");
                if cfg!(test) {
                    return;
                }
                let _starting = crate::spawn::lock();
                if let Err(e) = open::that_detached(GUIDE_URL) {
                    tracing::warn!(error = %e, "could not open the setup guide");
                }
            })),
        ];
        if let Some(note) = &fields.note {
            let (text, colour) = match note {
                Ok(text) => (text.clone(), Theme::muted()),
                Err(text) => (text.clone(), Theme::error()),
            };
            buttons.push(
                div()
                    .id("sign-in-note")
                    .debug_selector(|| "sign-in-note".into())
                    .text_xs()
                    .text_color(colour)
                    .child(text),
            );
        }
        let element = div()
            .id("sign-in-ids")
            .debug_selector(|| "sign-in-ids".into())
            .flex()
            .flex_col()
            .gap_2()
            .py(px(11.))
            .border_t_1()
            .border_color(Theme::row_border())
            .child(div().font_weight(FontWeight::MEDIUM).text_color(Theme::bright()).child(NAME))
            .child(div().text_xs().text_color(Theme::muted()).child(HELP))
            .child(line("Gmail client ID", &fields.google_id))
            .child(line("Gmail client secret", &fields.google_secret))
            .child(line("Outlook client ID", &fields.microsoft_id))
            .child(div().flex().flex_wrap().items_center().gap_1().children(buttons));
        // Entry wants a plain Div; the id above is for tests and screen readers.
        vec![Entry { group, name: NAME, help: HELP, element: div().child(element), setting: true }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOGLE: &str = "123-abc.apps.googleusercontent.com";
    const MICROSOFT: &str = "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f";

    #[test]
    fn filled_boxes_become_ids_and_empty_ones_are_left_out() {
        let both = read_fields(&format!(" {GOOGLE} "), "GOCSPX-x", MICROSOFT).unwrap();
        assert_eq!(both.google.as_ref().unwrap().client_id, GOOGLE, "spaces around a pasted id go");
        assert_eq!(both.google.unwrap().client_secret.as_deref(), Some("GOCSPX-x"));
        assert_eq!(both.microsoft.unwrap().client_id, MICROSOFT);
        assert_eq!(read_fields("", "", "").unwrap(), OAuthClients::default());
        assert!(read_fields("", "", MICROSOFT).unwrap().google.is_none());
    }

    #[test]
    fn wrong_or_half_ids_say_what_is_wrong() {
        assert!(read_fields(GOOGLE, "", "").unwrap_err().contains("both"));
        assert!(read_fields("", "GOCSPX-x", "").unwrap_err().contains("both"));
        assert!(read_fields("123-abc", "s", "").unwrap_err().contains(".apps.googleusercontent.com"));
        assert!(read_fields("", "", "not-a-guid").unwrap_err().contains("Application (client) ID"));
        assert!(read_fields("", "", "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6").is_err(), "one digit short");
    }
}
