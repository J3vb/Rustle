//! The calendar address field in the account dialog (calendars on another
//! domain than the mail, like iCloud).

use super::*;

#[gpui::test]
fn a_typed_calendar_address_is_checked_saved_and_synced(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let gear = cx.debug_bounds("account-settings-1").expect("account header drawn").center();
    cx.simulate_click(gear, Modifiers::none());
    rec.take();

    // Plain http is refused: the address gets the password.
    let form = form_of(&view, cx).unwrap();
    form.update(cx, |f, cx| f.set_calendar_address("http://caldav.icloud.com".into(), cx));
    let save = center(cx, "form-save-calendar");
    cx.simulate_click(save, Modifiers::none());
    assert!(cx.debug_bounds("form-calendar-error").is_some());
    assert!(rec.take().is_empty(), "nothing synced for a refused address");
    view.read_with(cx, |v, _| {
        assert_eq!(rustle_engine::calendar::calendar_address(v.state.store(), account).unwrap(), None);
    });

    form.update(cx, |f, cx| f.set_calendar_address("caldav.icloud.com".into(), cx));
    let save = center(cx, "form-save-calendar");
    cx.simulate_click(save, Modifiers::none());
    assert!(cx.debug_bounds("form-calendar-saved").is_some());
    assert!(cx.debug_bounds("form-calendar-error").is_none());
    assert_eq!(rec.take(), vec![Command::SyncAccount(account)]);
    view.update(cx, |v, cx| v.close_form(cx));
    cx.run_until_parked();

    // The dialog shows the stored, cleaned-up address the next time.
    cx.simulate_click(gear, Modifiers::none());
    assert!(cx.debug_bounds("form-calendar-saved").is_none());
    view.read_with(cx, |v, _| {
        assert_eq!(
            rustle_engine::calendar::calendar_address(v.state.store(), account).unwrap().as_deref(),
            Some("https://caldav.icloud.com/")
        );
    });
}
