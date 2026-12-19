//! The small dialog for a new folder, another name for a folder, or deleting one.

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, Window, actions, div, px,
};
use rustle_domain::{AccountId, Folder, FolderId};
use rustle_engine::Command;

use crate::input::TextInput;
use crate::theme::{Theme, scaled};

actions!(folder_dialog, [Confirm, Cancel]);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("FolderDialog");
    vec![KeyBinding::new("enter", Confirm, ctx), KeyBinding::new("escape", Cancel, ctx)]
}

/// What the dialog asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderAsk {
    /// A new folder, at the top of the account or inside `parent` (id and shown name).
    New {
        account: AccountId,
        parent: Option<(FolderId, String)>,
    },
    /// Hold the original mailbox even if a sync runs while the dialog is open.
    Rename {
        folder: Folder,
    },
    /// `to_trash`: the account has a Trash folder for the mail in it.
    Delete {
        folder: Folder,
        to_trash: bool,
    },
}

pub enum FolderDialogEvent {
    /// The user confirmed: send this to the engine. The dialog closes.
    Do(Box<Command>),
    Close,
}

pub struct FolderDialog {
    ask: FolderAsk,
    name: Entity<TextInput>,
    focus: FocusHandle,
    problem: Option<&'static str>,
}

impl EventEmitter<FolderDialogEvent> for FolderDialog {}

impl FolderDialog {
    pub fn new(ask: FolderAsk, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextInput::new("Folder name", 1, cx));
        if let FolderAsk::Rename { folder } = &ask {
            name.update(cx, |input, cx| {
                input.set_text(folder.display_name(), cx);
                input.select_everything(cx);
            });
        }
        Self { ask, name, focus: cx.focus_handle(), problem: None }
    }

    #[cfg(test)]
    pub fn ask(&self) -> &FolderAsk {
        &self.ask
    }

    #[cfg(test)]
    pub fn typed(&self, cx: &App) -> String {
        self.name.read(cx).text().to_string()
    }

    /// Where typing should go when the dialog opens.
    pub fn first_field(&self, cx: &App) -> FocusHandle {
        match self.ask {
            FolderAsk::Delete { .. } => self.focus.clone(),
            _ => self.name.read(cx).focus_handle(cx),
        }
    }

    fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        let typed = self.name.read(cx).text().trim().to_string();
        let command = match &self.ask {
            FolderAsk::Delete { folder, to_trash: true } => Command::DeleteFolder(folder.clone()),
            FolderAsk::Delete { folder, to_trash: false } => Command::ExpungeFolder(folder.clone()),
            _ if typed.is_empty() => {
                self.problem = Some("Type a name for the folder.");
                cx.notify();
                return;
            }
            FolderAsk::New { account, parent } => {
                Command::CreateFolder { account: *account, parent: parent.as_ref().map(|(id, _)| *id), name: typed }
            }
            FolderAsk::Rename { folder } => Command::RenameFolder { folder: folder.clone(), name: typed },
        };
        cx.emit(FolderDialogEvent::Do(Box::new(command)));
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FolderDialogEvent::Close);
    }
}

impl Render for FolderDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, text, action) = match &self.ask {
            FolderAsk::New { parent: Some((_, parent)), .. } => {
                ("New folder", format!("The new folder goes inside \"{parent}\"."), "Create")
            }
            FolderAsk::New { parent: None, .. } => {
                ("New folder", "The new folder goes at the top.".to_string(), "Create")
            }
            FolderAsk::Rename { folder } => {
                ("Rename folder", format!("A new name for \"{}\".", folder.display_name()), "Rename")
            }
            FolderAsk::Delete { folder, to_trash: true } => (
                "Delete folder",
                format!("Delete the folder \"{}\"? The mail in it goes to Trash.", folder.display_name()),
                "Delete folder",
            ),
            FolderAsk::Delete { folder, to_trash: false } => (
                "Delete folder",
                format!("Delete the folder \"{}\"? The mail in it is deleted for good.", folder.display_name()),
                "Delete folder",
            ),
        };
        let asks_name = !matches!(self.ask, FolderAsk::Delete { .. });
        div()
            .id("folder-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .debug_selector(|| "folder-dialog".into())
            .key_context("FolderDialog")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::cancel))
            .w(scaled(420.))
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
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(title))
            .child(div().debug_selector(|| "folder-dialog-text".into()).child(text))
            .when(asks_name, |d| d.child(self.name.clone()))
            .when_some(self.problem, |d, problem| {
                d.child(
                    div()
                        .debug_selector(|| "folder-dialog-problem".into())
                        .text_xs()
                        .text_color(Theme::error())
                        .child(problem),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .pt_1()
                    .child(
                        crate::account_form::button("folder-dialog-cancel", "Cancel", false)
                            .on_click(cx.listener(|t, _, w, cx| t.cancel(&Cancel, w, cx))),
                    )
                    .child(
                        crate::account_form::button("folder-dialog-ok", action, true)
                            .on_click(cx.listener(|t, _, w, cx| t.confirm(&Confirm, w, cx))),
                    ),
            )
    }
}

impl Focusable for FolderDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
