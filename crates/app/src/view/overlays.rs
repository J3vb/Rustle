//! Overlay stack (dialogs, warnings, settings, forms, and window chrome) for [`MailView`].

use gpui::prelude::*;
use gpui::{AnyElement, Context, ParentElement, Styled, Window, div};

use super::{MailView, web_calendars};
use crate::theme::Theme;

impl MailView {
    pub(super) fn render_overlays(&self, main: AnyElement, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let pdf_big = self.render_pdf_big(f32::from(window.viewport_size().width), cx);
        let link_warning = self.render_link_warning(cx);
        let delete_question = self.render_delete_question(cx);
        let unsubscribe = self.render_unsubscribe_card(cx);
        let remove_question = self.render_remove_question(cx);
        let close_question = self.render_close_question(cx);
        let covered = self.dims_window(
            pdf_big.is_some()
                || link_warning.is_some()
                || delete_question.is_some()
                || unsubscribe.is_some()
                || remove_question.is_some()
                || close_question.is_some(),
        );
        div()
            .relative()
            .size_full()
            .font_family(self.font_family())
            .text_color(Theme::text())
            .child(main)
            .children(self.render_corner_card(cx))
            // A mail file dropped on the window opens; other files only count in a message being written.
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                if this.compose.is_none() {
                    this.open_mail_files(paths.paths().to_vec(), cx);
                }
            }))
            .child(self.overlay_layer().children(pdf_big))
            .when_some(self.menu, |d, menu| d.child(self.render_menu(menu, cx)))
            .when(self.search_panel_shown() || self.suggestions_shown(), |d| d.child(self.render_search_backdrop(cx)))
            .child(
                self.overlay_layer()
                    .children(self.render_rules_dialog())
                    .when(self.keys_open, |d| d.child(self.render_key_list(cx)))
                    .when_some(self.folder_dialog.as_deref().cloned(), |d, dialog| {
                        d.child(
                            div()
                                .id("folder-dialog-overlay")
                                .absolute()
                                .inset_0()
                                .occlude()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_4()
                                .bg(gpui::hsla(0., 0., 0., 0.55))
                                .child(dialog),
                        )
                    })
                    .when_some(self.password_dialog.as_deref().cloned(), |d, dialog| {
                        d.child(
                            div()
                                .id("password-dialog-overlay")
                                .absolute()
                                .inset_0()
                                .occlude()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_4()
                                .bg(gpui::hsla(0., 0., 0., 0.55))
                                .child(dialog),
                        )
                    })
                    .when_some(self.settings_view.as_deref().cloned(), |d, view| {
                        d.child(
                            div()
                                .id("settings-overlay")
                                .debug_selector(|| "settings-overlay".into())
                                .absolute()
                                .inset_0()
                                .occlude()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_4()
                                .bg(gpui::hsla(0., 0., 0., 0.55))
                                .child(view),
                        )
                    })
                    .when_some(self.web_form.as_deref().cloned(), |d, form| d.child(web_calendars::overlay(form)))
                    .when_some(self.event_form.as_deref().cloned(), |d, form| {
                        d.child(
                            div()
                                .id("event-form-overlay")
                                .absolute()
                                .inset_0()
                                .occlude()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(gpui::hsla(0., 0., 0., 0.55))
                                .child(form),
                        )
                    })
                    .when_some(self.form.as_deref().cloned(), |d, form| {
                        d.child(
                            div()
                                .id("form-overlay")
                                .absolute()
                                .inset_0()
                                .occlude()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(gpui::hsla(0., 0., 0., 0.55))
                                .child(form),
                        )
                    })
                    .children(link_warning)
                    .children(delete_question)
                    .children(unsubscribe)
                    .children(remove_question)
                    .children(close_question),
            )
            .when(self.own_title_bar, |d| d.child(self.render_window_buttons(covered, window)))
            .into_any_element()
    }
}
