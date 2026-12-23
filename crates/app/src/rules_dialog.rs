//! The mail rules of one account: a list of "if … then …" lines, and a small editor
//! for one rule. Rules are stored at once; the engine runs them on new Inbox mail
//! after each sync, and on a folder when "Run on Inbox now" is pressed.

use crate::click::once;
use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, Window, actions, div, px,
};
use rustle_domain::{AccountId, Folder, FolderId, FolderRole, Rule, RuleAction, RuleField, RuleId};
use rustle_storage::Store;

use crate::account_form::button;
use crate::input::TextInput;
use crate::theme::{Theme, scaled};

actions!(rules_dialog, [SaveRule, CloseRules]);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("RulesDialog");
    vec![KeyBinding::new("enter", SaveRule, ctx), KeyBinding::new("escape", CloseRules, ctx)]
}

pub enum RulesEvent {
    Close,
    /// Run the rules on everything in this folder now.
    Run(FolderId),
}

/// The rule being written: what the chips show. `action` is `None` until one is picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub id: Option<RuleId>,
    pub field: RuleField,
    pub action: Option<RuleAction>,
    pub enabled: bool,
    original: Option<Rule>,
}

/// One line in plain words: `If the sender has "shop.example": move to News`.
pub fn describe(rule: &Rule, folder_name: impl Fn(FolderId) -> String) -> String {
    let field = match rule.field {
        RuleField::From => "the sender has",
        RuleField::To => "the receiver has",
        RuleField::Subject => "the subject has",
    };
    let action = match rule.action {
        RuleAction::Move(f) => format!("move to {}", folder_name(f)),
        RuleAction::DetachedMove => "choose a new destination".into(),
        RuleAction::Trash => "move to Trash".into(),
        RuleAction::MarkRead => "mark as read".into(),
        RuleAction::Flag => "flag".into(),
    };
    format!("If {field} \"{}\": {action}", rule.contains)
}

pub struct RulesDialog {
    store: Store,
    account: AccountId,
    email: String,
    rules: Vec<Rule>,
    previous_paths: HashMap<RuleId, String>,
    /// Folders a rule can move mail to (not Inbox, Trash, Drafts or Sent).
    targets: Vec<(FolderId, String, Option<u32>)>,
    inbox: Option<FolderId>,
    trash: Option<(FolderId, Option<u32>)>,
    draft: Option<Draft>,
    text: Entity<TextInput>,
    problem: Option<String>,
    focus: FocusHandle,
}

/// Use the same decoded full path for the choices and the saved rule.
fn rule_targets(folders: &[Folder]) -> Vec<(FolderId, String, Option<u32>)> {
    folders
        .iter()
        .filter(|f| {
            f.selectable
                && !matches!(
                    f.role,
                    Some(FolderRole::Inbox | FolderRole::Trash | FolderRole::Drafts | FolderRole::Sent)
                )
        })
        .map(|f| (f.id, f.display_path(), f.uid_validity))
        .collect()
}

impl EventEmitter<RulesEvent> for RulesDialog {}

impl RulesDialog {
    /// `start`: open the editor at once with a new rule on this field and text
    /// ("make a rule from this mail").
    pub fn new(
        store: Store,
        account: AccountId,
        email: String,
        folders: &[Folder],
        start: Option<(RuleField, String)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = cx.new(|cx| TextInput::new("Text to look for, like shop.example", 1, cx));
        let targets = rule_targets(folders);
        let inbox = folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).map(|f| f.id);
        let trash =
            folders.iter().find(|f| f.role == Some(FolderRole::Trash) && f.selectable).map(|f| (f.id, f.uid_validity));
        let mut dialog = Self {
            store,
            account,
            email,
            rules: Vec::new(),
            previous_paths: HashMap::new(),
            targets,
            inbox,
            trash,
            draft: None,
            text,
            problem: None,
            focus: cx.focus_handle(),
        };
        dialog.reload();
        if let Some((field, value)) = start {
            dialog.draft = Some(Draft { id: None, field, action: None, enabled: true, original: None });
            dialog.text.update(cx, |t, cx| t.set_text(value, cx));
        }
        dialog
    }

    fn reload(&mut self) {
        self.previous_paths = self.store.detached_move_paths(self.account).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read previous move destinations");
            HashMap::new()
        });
        self.rules = self.store.rules(self.account).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the mail rules");
            Vec::new()
        });
    }

    pub fn first_field(&self, cx: &App) -> FocusHandle {
        if self.draft.is_some() { self.text.read(cx).focus_handle(cx) } else { self.focus.clone() }
    }

    #[cfg(test)]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    fn folder_name(&self, id: FolderId) -> String {
        self.targets.iter().find(|t| t.0 == id).map(|t| t.1.clone()).unwrap_or_else(|| "a folder".into())
    }

    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = Some(Draft { id: None, field: RuleField::From, action: None, enabled: true, original: None });
        self.problem = None;
        self.text.update(cx, |t, cx| t.set_text("", cx));
        window.focus(&self.text.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn edit(&mut self, rule: &Rule, window: &mut Window, cx: &mut Context<Self>) {
        let was_detached = rule.action == RuleAction::DetachedMove;
        let action = (!was_detached).then_some(rule.action);
        self.draft =
            Some(Draft { id: rule.id, field: rule.field, action, enabled: rule.enabled, original: Some(rule.clone()) });
        self.problem = None;
        let text = rule.contains.clone();
        self.text.update(cx, |t, cx| t.set_text(text, cx));
        window.focus(&self.text.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn persist(&self, rule: &Rule, original: Option<&Rule>) -> rustle_storage::Result<RuleId> {
        let destination = match rule.action {
            RuleAction::Move(id) => {
                let missing = rustle_storage::StoreError::InvalidInput("Reopen Mail rules and choose a destination.");
                Some((id, self.targets.iter().find(|t| t.0 == id).ok_or(missing)?.2))
            }
            RuleAction::Trash => self.trash,
            _ => None,
        };
        self.store.save_rule_as_shown(rule, destination, original)
    }

    fn save(&mut self, _: &SaveRule, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.clone() else { return };
        let contains = self.text.read(cx).text().trim().to_string();
        let problem = if contains.is_empty() {
            Some("Type the text to look for.")
        } else if draft.action.is_none() {
            Some("Pick what the rule does.")
        } else {
            None
        };
        if let Some(p) = problem {
            self.problem = Some(p.into());
            cx.notify();
            return;
        }
        let rule = Rule {
            id: draft.id,
            account: self.account,
            field: draft.field,
            contains,
            action: draft.action.unwrap_or(RuleAction::Flag),
            enabled: draft.enabled,
        };
        match self.persist(&rule, draft.original.as_ref()) {
            Ok(_) => {
                tracing::info!(field = rule.field.name(), new = rule.id.is_none(), "mail rule saved");
                self.draft = None;
                self.problem = None;
                self.reload();
                window.focus(&self.focus, cx);
            }
            Err(e) => self.problem = Some(format!("Could not save the rule: {e}")),
        }
        cx.notify();
    }

    fn toggle(&mut self, rule: &Rule, cx: &mut Context<Self>) {
        let flipped = Rule { enabled: !rule.enabled, ..rule.clone() };
        match self.persist(&flipped, Some(rule)) {
            Ok(_) => {
                if let Some(d) = &mut self.draft
                    && d.id == rule.id
                {
                    d.enabled = flipped.enabled;
                    if let Some(original) = &mut d.original {
                        original.enabled = flipped.enabled;
                    }
                }
            }
            Err(e) => self.problem = Some(format!("Could not change the rule: {e}")),
        }
        self.reload();
        cx.notify();
    }

    fn delete(&mut self, id: RuleId, cx: &mut Context<Self>) {
        if let Err(e) = self.store.delete_rule(id) {
            self.problem = Some(format!("Could not delete the rule: {e}"));
        } else {
            tracing::info!("mail rule deleted");
        }
        if self.draft.as_ref().is_some_and(|d| d.id == Some(id)) {
            self.draft = None;
        }
        self.reload();
        cx.notify();
    }

    fn close(&mut self, _: &CloseRules, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.take().is_some() {
            self.problem = None;
            window.focus(&self.focus, cx);
            cx.notify();
        } else {
            cx.emit(RulesEvent::Close);
        }
    }

    fn set_draft(&mut self, change: impl FnOnce(&mut Draft), cx: &mut Context<Self>) {
        if let Some(d) = &mut self.draft {
            change(d);
            self.problem = None;
            cx.notify();
        }
    }

    fn render_editor(&self, draft: &Draft, cx: &mut Context<Self>) -> gpui::Div {
        let chip = |id: &'static str, label: String, on: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .flex_none()
                .px_2()
                .h(scaled(24.))
                .flex()
                .items_center()
                .rounded(px(12.))
                .border_1()
                .cursor_pointer()
                .text_xs()
                .when(on, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
                .when(!on, |d| {
                    d.border_color(Theme::input_border()).text_color(Theme::muted()).hover(|s| s.bg(Theme::hover()))
                })
                .child(label)
        };
        let mut fields = div().flex().flex_wrap().gap_1().child(div().text_xs().pr_1().child("If"));
        for (field, id, label) in [
            (RuleField::From, "rule-field-from", "the sender"),
            (RuleField::To, "rule-field-to", "the receiver"),
            (RuleField::Subject, "rule-field-subject", "the subject"),
        ] {
            fields = fields.child(
                chip(id, label.into(), draft.field == field)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_draft(|d| d.field = field, cx))),
            );
        }
        let mut actions = div().flex().flex_wrap().gap_1().child(div().text_xs().pr_1().child("then"));
        for (action, id, label) in [
            (RuleAction::MarkRead, "rule-do-read", "mark as read"),
            (RuleAction::Flag, "rule-do-flag", "flag"),
            (RuleAction::Trash, "rule-do-trash", "move to Trash"),
        ] {
            actions = actions.child(
                chip(id, label.into(), draft.action == Some(action))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_draft(|d| d.action = Some(action), cx))),
            );
        }
        let mut folders = div().flex().flex_wrap().gap_1().child(div().text_xs().pr_1().child("or move to"));
        for (ix, (id, name, _)) in self.targets.iter().enumerate() {
            let id = *id;
            folders = folders.child(
                div()
                    .id(("rule-move", ix))
                    .debug_selector(move || format!("rule-move-{ix}"))
                    .flex_none()
                    .px_2()
                    .h(scaled(24.))
                    .flex()
                    .items_center()
                    .rounded(px(12.))
                    .border_1()
                    .cursor_pointer()
                    .text_xs()
                    .when(draft.action == Some(RuleAction::Move(id)), |d| {
                        d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright())
                    })
                    .when(draft.action != Some(RuleAction::Move(id)), |d| {
                        d.border_color(Theme::input_border()).text_color(Theme::muted()).hover(|s| s.bg(Theme::hover()))
                    })
                    .child(name.clone())
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.set_draft(|d| d.action = Some(RuleAction::Move(id)), cx)
                        }),
                    ),
            );
        }
        div()
            .debug_selector(|| "rule-editor".into())
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::border())
            .child(fields)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().child("has"))
                    .child(div().flex_1().child(self.text.clone())),
            )
            .child(actions)
            .when(!self.targets.is_empty(), |d| {
                d.child(div().id("rule-folders").max_h(scaled(120.)).overflow_y_scroll().child(folders))
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("rule-cancel", "Cancel", false)
                            .on_click(cx.listener(|t, _, w, cx| t.close(&CloseRules, w, cx))),
                    )
                    .child(
                        button("rule-save", "Save rule", true)
                            .on_click(cx.listener(|t, _, w, cx| t.save(&SaveRule, w, cx))),
                    ),
            )
    }
}

impl Render for RulesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_1();
        if self.rules.is_empty() {
            list = list.child(div().text_xs().text_color(Theme::muted()).child("No rules yet."));
        }
        for (ix, rule) in self.rules.clone().into_iter().enumerate() {
            let mut line = describe(&rule, |f| self.folder_name(f));
            if let Some(path) = rule.id.and_then(|id| self.previous_paths.get(&id)) {
                line.push_str(&format!(" (previously {})", Folder::display_text(path)));
            }
            let (r1, r2) = (rule.clone(), rule.clone());
            let id = rule.id;
            list = list.child(
                div()
                    .debug_selector(move || format!("rule-{ix}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(!rule.enabled, |d| d.text_color(Theme::muted()))
                            .child(if rule.enabled { line } else { format!("{line} (off)") }),
                    )
                    .child(
                        div()
                            .id(("rule-edit", ix))
                            .debug_selector(move || format!("rule-edit-{ix}"))
                            .px_1()
                            .cursor_pointer()
                            .text_color(Theme::link())
                            .child("Change")
                            .on_click(cx.listener(move |this, _, w, cx| this.edit(&r1, w, cx))),
                    )
                    .when(rule.action != RuleAction::DetachedMove, |d| {
                        d.child(
                            div()
                                .id(("rule-toggle", ix))
                                .debug_selector(move || format!("rule-toggle-{ix}"))
                                .px_1()
                                .cursor_pointer()
                                .text_color(Theme::link())
                                .child(if rule.enabled { "Turn off" } else { "Turn on" })
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle(&r2, cx))),
                        )
                    })
                    .when_some(id, |d, id| {
                        d.child(
                            div()
                                .id(("rule-delete", ix))
                                .debug_selector(move || format!("rule-delete-{ix}"))
                                .px_1()
                                .cursor_pointer()
                                .text_color(Theme::error())
                                .child("Delete")
                                .on_click(once(cx.listener(move |this, _, _, cx| this.delete(id, cx)))),
                        )
                    }),
            );
        }
        let draft = self.draft.clone();
        let inbox = self.inbox;
        div()
            .id("rules-dialog")
            .debug_selector(|| "rules-dialog".into())
            .key_context("RulesDialog")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::close))
            .w(scaled(560.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_3()
            .px(px(20.))
            .py(px(18.))
            .bg(Theme::bar())
            .border_1()
            .border_color(Theme::input_border())
            .rounded(px(6.))
            .shadow_lg()
            .text_sm()
            .text_color(Theme::text())
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(format!("Mail rules for {}", self.email)))
            .child(div().text_xs().text_color(Theme::muted()).child(
                "Rules run on new mail in the Inbox, top to bottom. A rule that moves mail is the last one for that mail.",
            ))
            .child(div().id("rules-list").max_h(scaled(220.)).overflow_y_scroll().child(list))
            .when_some(draft, |d, draft| d.child(self.render_editor(&draft, cx)))
            .when_some(self.problem.clone(), |d, p| {
                d.child(div().debug_selector(|| "rules-problem".into()).text_xs().text_color(Theme::error()).child(p))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(self.draft.is_none(), |d| {
                                d.child(button("rule-new", "New rule", false).on_click(cx.listener(|t, _, w, cx| t.start_new(w, cx))))
                            })
                            .when_some(inbox.filter(|_| !self.rules.is_empty()), |d, inbox| {
                                d.child(
                                    button("rules-run", "Run on Inbox now", false)
                                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(RulesEvent::Run(inbox)))),
                                )
                            }),
                    )
                    .child(button("rules-close", "Close", true).on_click(cx.listener(|_, _, _, cx| cx.emit(RulesEvent::Close)))),
            )
    }
}

impl Focusable for RulesDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_destinations_show_decoded_parent_paths_in_the_editor_and_saved_rule() {
        let folder = |id, path: &str| Folder {
            id: FolderId(id),
            account_id: AccountId(1),
            path: path.into(),
            delimiter: Some("/".into()),
            role: None,
            uid_validity: None,
            unread: 0,
            total: 0,
            selectable: true,
        };
        let targets = rule_targets(&[folder(1, "Klant A/Facturen"), folder(2, "Verk&APY-ft/Facturen")]);
        assert_eq!(targets[0].1, "Klant A/Facturen");
        assert_eq!(targets[1].1, "Verköft/Facturen");
        let rule = Rule {
            id: None,
            account: AccountId(1),
            field: RuleField::Subject,
            contains: "sale".into(),
            action: RuleAction::Move(FolderId(2)),
            enabled: true,
        };
        let line = describe(&rule, |id| targets.iter().find(|t| t.0 == id).unwrap().1.clone());
        assert!(line.ends_with("move to Verköft/Facturen"));
    }

    #[test]
    fn a_rule_reads_as_one_plain_line() {
        let rule = Rule {
            id: None,
            account: AccountId(1),
            field: RuleField::From,
            contains: "shop.example".into(),
            action: RuleAction::Move(FolderId(3)),
            enabled: true,
        };
        assert_eq!(describe(&rule, |_| "News".into()), "If the sender has \"shop.example\": move to News");
        let read = Rule { field: RuleField::Subject, action: RuleAction::MarkRead, ..rule };
        assert_eq!(describe(&read, |_| String::new()), "If the subject has \"shop.example\": mark as read");
    }
}
