//! The folder list header: the new mail button, the arrows and the unread pills.

use super::*;

/// Jeroen, Dec 2026: the folder list in the look he picked ("Night refined"): a New mail
/// button, icons, an orange pill with the unread mail, subfolders moved to the right.
#[gpui::test]
fn the_folder_list_has_a_new_mail_button_arrows_and_unread_pills(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    let sidebar = cx.debug_bounds("sidebar").unwrap();
    let new_mail = cx.debug_bounds("new-message").unwrap();
    assert!(sidebar.contains(&new_mail.center()), "the New mail button is at the top of the folder list");

    assert_eq!(
        drawn(cx, &["folder-unread-INBOX", "folder-unread-INBOX/Jobs", "folder-unread-Sent", "folder-unread-Trash"]),
        ["folder-unread-INBOX", "folder-unread-INBOX/Jobs"],
        "a pill only where there is unread mail"
    );
    assert_eq!(
        drawn(
            cx,
            &["folder-toggle-INBOX", "folder-toggle-INBOX/Jobs", "folder-toggle-INBOX/Jobs/Old", "folder-toggle-Sent"]
        ),
        ["folder-toggle-INBOX", "folder-toggle-INBOX/Jobs"],
        "an arrow only where there are subfolders"
    );
    let left = |cx: &mut VisualTestContext, s: &'static str| f32::from(cx.debug_bounds(s).unwrap().left());
    assert_eq!(left(cx, "folder-toggle-INBOX/Jobs") - left(cx, "folder-toggle-INBOX"), 16., "one level in");
    assert!(drawn(cx, &["account-unread-1", "account-unread-2"]).is_empty(), "an open account shows no numbers");

    click(cx, "new-message");
    assert!(view.read_with(cx, |v, _| v.compose.is_some()));
    cx.simulate_keystrokes("escape");

    // Away from the mail screen there is no folder list: the title bar has the button.
    click(cx, "screen-calendar");
    assert!(cx.debug_bounds("sidebar").is_none());
    click(cx, "new-message");
    assert!(view.read_with(cx, |v, _| v.compose.is_some()));
}
