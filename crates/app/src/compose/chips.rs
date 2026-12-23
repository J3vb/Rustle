//! Under a recipient field that holds more than one address: every address on its own,
//! each with a cross to take it out. In the field itself a long or padded list can push
//! an address out of sight.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, Div, SharedString, div, px};

use super::{ComposeView, Field};
use crate::compose_logic::{ComposeKind, email_of, split_recipients};
use crate::theme::{Theme, scaled};

/// The entries that are addresses; a name still being typed is not one yet.
fn addresses(text: &str) -> Vec<String> {
    split_recipients(text).into_iter().filter(|e| e.contains('@')).collect()
}

/// The field without its `ix`th address. What is being typed stays.
fn without(text: &str, ix: usize) -> String {
    let mut seen = 0;
    split_recipients(text)
        .into_iter()
        .filter(|entry| {
            if !entry.contains('@') {
                return true;
            }
            seen += 1;
            seen - 1 != ix
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl ComposeView {
    pub(super) fn recipient_chips(&self, f: Field, cx: &mut Context<Self>) -> Option<Div> {
        let entries = addresses(self.field(f).read(cx).text());
        if entries.len() < 2 {
            return None;
        }
        let (name, key, seeded) = match f {
            Field::To => ("To", "to", &self.seed.to),
            Field::Cc => ("Cc", "cc", &self.seed.cc),
            Field::Bcc => ("Bcc", "bcc", &self.seed.bcc),
        };
        // A reply or a mail link filled in more than one address by itself: stand out.
        let warn = self.kind != ComposeKind::ReplyAll && addresses(seeded).len() > 1;
        let line = format!("{} addresses in {name}. Click × to remove one.", entries.len());
        let chips = entries.iter().enumerate().map(|(ix, entry)| {
            let email = email_of(entry);
            let shown = if email.is_empty() { entry.clone() } else { email };
            let id = format!("chip-{key}-{ix}");
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .role(gpui::Role::Button)
                .aria_label(SharedString::from(format!("Remove {shown}")))
                .flex()
                .items_center()
                .gap_2()
                .max_w_full()
                .px_2()
                .rounded_full()
                .border_1()
                .border_color(Theme::input_border())
                .bg(Theme::hover())
                .text_xs()
                .cursor_pointer()
                .hover(|s| s.border_color(Theme::error()))
                .on_click(once(cx.listener(move |this, _, _, cx| this.remove_recipient(f, ix, cx))))
                .child(div().min_w_0().truncate().child(shown))
                .child(div().flex_none().text_color(Theme::muted()).child("×"))
        });
        Some(
            div()
                .debug_selector(move || format!("chips-{key}"))
                .flex()
                .flex_col()
                .gap(px(5.))
                // Line up with the fields: the label column and its gap.
                .pl(scaled(68.))
                .child(div().text_xs().text_color(if warn { Theme::error() } else { Theme::muted() }).child(line))
                .child(div().flex().flex_wrap().gap(px(6.)).children(chips)),
        )
    }

    fn remove_recipient(&mut self, f: Field, ix: usize, cx: &mut Context<Self>) {
        let field = self.field(f).clone();
        let text = without(field.read(cx).text(), ix);
        field.update(cx, |input, cx| input.set_text(text, cx));
        self.hide_suggestions(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review 22 Dec 2026 (B2): only the last address showed in the To field.
    #[test]
    fn removing_one_address_keeps_the_others_and_what_is_being_typed() {
        let text = "a@evil.example, \"Peeters, Anna\" <anna@example.be>; bo";
        assert_eq!(addresses(text), ["a@evil.example", "\"Peeters, Anna\" <anna@example.be>"]);
        assert_eq!(without(text, 0), "\"Peeters, Anna\" <anna@example.be>, bo");
        assert_eq!(without(text, 1), "a@evil.example, bo");
    }
}
