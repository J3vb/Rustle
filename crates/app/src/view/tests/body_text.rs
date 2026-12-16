//! The text of the open mail: pictures, marking and copying text, long mails.

use super::*;

const HTML_WITH_PICTURE: &str = "From: Shop <news@shop.example>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"R\"\r\n\r\n--R\r\nContent-Type: text/html\r\n\r\n<h1>Sale</h1><p>Mail <a href=\"mailto:help@shop.example\">us</a></p><img src=\"cid:logo@shop\" alt=\"Logo\"><blockquote>Old text</blockquote>\r\n--R\r\nContent-Type: image/png\r\nContent-ID: <logo@shop>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC\r\n--R--\r\n";

#[gpui::test]
fn html_mail_shows_pictures_and_mail_links_open_compose(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, HTML_WITH_PICTURE.as_bytes()).unwrap());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.state.pictures.contains_key("cid:logo@shop"));
        assert!(v.pictures.contains_key("cid:logo@shop"), "decoded for drawing");
        let BodyView::Ready(_, b) = &v.state.body else { panic!() };
        assert!(b.lines.iter().any(|l| l.quote == 1 && l.text() == "Old text"), "{:#?}", b.lines);
    });
    let pic =
        cx.debug_bounds("picture-4").or_else(|| cx.debug_bounds("picture-3")).or_else(|| cx.debug_bounds("picture-5"));
    let pic = pic.expect("picture drawn");
    assert_eq!(pic.size.height, px(28.), "20px picture plus its spacing");
    assert!(!rec.take().iter().any(|c| matches!(c, Command::FetchImages { .. })), "nothing from the web here");

    view.update(cx, |v, cx| v.open_link("mailto:help@shop.example?subject=Hi", cx));
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("compose opened");
    let to = compose.read_with(cx, |c, cx| c.to_text(cx));
    assert_eq!(to, "help@shop.example");
}

#[gpui::test]
fn dragging_over_text_marks_it_and_ctrl_c_copies_it(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    // Lines: "Hello Jeroen,", an empty one, "See attached."
    let from = letter(&view, cx, 0, 6);
    let to = letter(&view, cx, 2, 3);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen,\n\nSee".to_string()));

    // Moving the mouse with the button up changes nothing.
    let elsewhere = letter(&view, cx, 2, 9);
    cx.simulate_mouse_move(elsewhere, None, Modifiers::none());
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(clipboard(cx).as_deref(), Some("Jeroen,\n\nSee"));
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Copied the marked text".into())));

    // Shift+click moves the end of the marking.
    cx.simulate_click(elsewhere, Modifiers::shift());
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen,\n\nSee attac".to_string()));

    // Esc drops the marking but keeps the message open.
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| {
        assert_eq!(v.marked_text(), None);
        assert!(matches!(v.state.body, BodyView::Ready(..)));
    });
}

/// A long HTML mail: paragraphs with empty lines between, some headings and quotes.
fn long_mail(paragraphs: usize) -> Vec<u8> {
    let mut html = String::new();
    for n in 0..paragraphs {
        if n % 50 == 10 {
            html.push_str(&format!("<h2>Part {n}</h2>"));
        }
        if n % 70 == 20 {
            html.push_str("<blockquote>Quoted words that someone wrote before.</blockquote>");
        }
        html.push_str(&format!(
                "<p>Paragraph {n} has some words in it, enough of them that a narrow window has to wrap this line more than once.</p>"
            ));
    }
    format!(
            "From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body>{html}</body></html>\r\n"
        )
        .into_bytes()
}

/// The numbers of the text lines the last frame drew.
fn drawn_lines(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> Vec<usize> {
    view.read_with(cx, |v, _| v.body_layouts.borrow().iter().map(|(line, _)| *line).collect())
}

/// Draw the window once more, like any mouse move or key press would.
fn redraw(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) {
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// Let a frame that the view asked for itself happen.
fn next_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    cx.run_until_parked();
}

fn scroll_reading(cx: &mut VisualTestContext, down: f32) {
    let position = center(cx, "reading");
    cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-down))),
        ..Default::default()
    });
    cx.run_until_parked();
}

fn text_line_count(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> (usize, usize) {
    view.read_with(cx, |v, _| {
        let BodyView::Ready(_, body) = &v.state.body else { panic!("no message open") };
        let last_text = body.lines.iter().rposition(|l| !l.is_blank() && l.image.is_none()).unwrap();
        (body.lines.iter().filter(|l| !l.is_blank() && l.image.is_none()).count(), last_text)
    })
}

/// Review finding: a long mail laid out every line for every frame.
#[gpui::test]
fn a_long_mail_draws_only_the_lines_near_the_screen(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1200.), px(700.)));
    open_first_with_body(&view, cx, &long_mail(600));
    let (text_lines, last) = text_line_count(&view, cx);
    assert!(text_lines > 600);
    // The first frame draws everything, to learn how tall each line is.
    assert_eq!(drawn_lines(&view, cx).len(), text_lines);
    let whole = height(cx, "body-text");

    // From then on only the lines near the screen; the text stays as tall as it was.
    redraw(&view, cx);
    let near_top = drawn_lines(&view, cx);
    assert!(near_top.len() < text_lines / 5, "{} of {text_lines} lines drawn", near_top.len());
    assert_eq!(near_top[0], 0);
    assert!(near_top.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(height(cx, "body-text"), whole);

    // Scrolling a screen further: the lines there are drawn in the same frame.
    scroll_reading(cx, 5000.);
    let middle = drawn_lines(&view, cx);
    assert!(middle.len() < text_lines / 5 && middle[0] > 0 && *middle.last().unwrap() < last);
    let screen = cx.debug_bounds("reading").unwrap();
    let on_screen = view.read_with(cx, |v, _| {
        let layouts = v.body_layouts.borrow();
        let tops: Vec<f32> = layouts.iter().map(|(_, l)| f32::from(l.bounds().top())).collect();
        // There is drawn text above the screen, below it, and no hole between.
        (tops[0] < f32::from(screen.top()), *tops.last().unwrap() > f32::from(screen.bottom()))
    });
    assert_eq!(on_screen, (true, true), "the screen is covered with a margin on both sides");
    assert_eq!(height(cx, "body-text"), whole);

    // All the way down: the last line is drawn and sits inside the pane.
    scroll_reading(cx, 1_000_000.);
    let end = drawn_lines(&view, cx);
    assert_eq!(*end.last().unwrap(), last);
    assert!(end[0] > middle[0]);
    let last_bottom = view.read_with(cx, |v, _| f32::from(v.body_layouts.borrow().last().unwrap().1.bounds().bottom()));
    assert!(last_bottom <= f32::from(screen.bottom()) && last_bottom > f32::from(screen.top()), "{last_bottom}");
    assert_eq!(height(cx, "body-text"), whole);

    // The switch for trouble draws everything again, at the same height.
    view.update(cx, |v, cx| {
        v.draw_all_lines = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(drawn_lines(&view, cx).len(), text_lines);
    assert_eq!(height(cx, "body-text"), whole);
}

#[gpui::test]
fn a_short_mail_always_draws_every_line(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, &long_mail(40));
    let (text_lines, _) = text_line_count(&view, cx);
    for _ in 0..3 {
        redraw(&view, cx);
        assert_eq!(drawn_lines(&view, cx).len(), text_lines);
    }
}

/// The heights of hidden lines come from an earlier frame. When the lines wrap
/// differently (narrower window, larger text) they must be measured again.
#[gpui::test]
fn a_long_mail_is_measured_again_when_the_width_or_text_size_changes(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1500.), px(700.)));
    open_first_with_body(&view, cx, &long_mail(600));
    let (text_lines, _) = text_line_count(&view, cx);
    redraw(&view, cx);
    scroll_reading(cx, 4000.);
    let wide = height(cx, "body-text");
    assert!(drawn_lines(&view, cx).len() < text_lines / 5);

    // What the whole text measures when every line is drawn, to compare with.
    let whole_height = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| {
            v.draw_all_lines = true;
            cx.notify();
        });
        cx.run_until_parked();
        let whole = height(cx, "body-text");
        view.update(cx, |v, cx| {
            v.draw_all_lines = false;
            v.line_window.borrow_mut().forget();
            cx.notify();
        });
        cx.run_until_parked();
        redraw(view, cx);
        whole
    };

    cx.simulate_resize(gpui::size(px(830.), px(700.)));
    cx.run_until_parked();
    next_frame(cx);
    let narrow = height(cx, "body-text");
    assert!(narrow > wide * 1.2, "lines wrap in the narrow window: {wide} -> {narrow}");
    redraw(&view, cx);
    assert!(drawn_lines(&view, cx).len() < text_lines / 5, "and after measuring, only nearby lines again");
    assert_eq!(height(cx, "body-text"), narrow);
    assert_eq!(whole_height(&view, cx), narrow);

    // Larger text: every line is taller.
    view.update(cx, |v, cx| {
        let mut s = v.settings.clone();
        s.text_size = crate::settings::TextSize::ExtraLarge;
        v.apply_settings(s, cx);
    });
    cx.run_until_parked();
    next_frame(cx);
    let large = height(cx, "body-text");
    assert!(large > narrow * 1.1, "{narrow} -> {large}");
    redraw(&view, cx);
    assert_eq!(height(cx, "body-text"), large);
    assert_eq!(whole_height(&view, cx), large);
}

/// Found while building the above: the reading pane kept its scroll position, so
/// the next message opened somewhere in the middle.
#[gpui::test]
fn another_message_starts_at_its_top(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1200.), px(700.)));
    let second = view.read_with(cx, |v, _| v.state.messages[1].id);
    view.read_with(cx, |v, _| v.state.store().save_body(second, &long_mail(300)).unwrap());
    open_first_with_body(&view, cx, &long_mail(300));
    scroll_reading(cx, 3000.);
    let scrolled = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| f32::from(v.reading_scroll.offset().y))
    };
    assert_eq!(scrolled(&view, cx), -3000.);
    // The same message stays where it is when the window is drawn again.
    redraw(&view, cx);
    assert_eq!(scrolled(&view, cx), -3000.);

    cx.simulate_keystrokes("j");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(matches!(&v.state.body, BodyView::Ready(id, _) if *id == second)));
    assert_eq!(scrolled(&view, cx), 0.);
    assert_eq!(drawn_lines(&view, cx)[0], 0);
    let (reading, text) = (cx.debug_bounds("reading").unwrap(), cx.debug_bounds("body-text").unwrap());
    assert!(text.top() > reading.top(), "the text starts below the header, inside the pane");
}

/// Marking text uses the lines that are drawn: it must find the right line when
/// most of the message is left out.
#[gpui::test]
fn text_can_be_marked_far_down_a_long_mail(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1200.), px(700.)));
    open_first_with_body(&view, cx, &long_mail(600));
    redraw(&view, cx);
    scroll_reading(cx, 9000.);
    let screen = cx.debug_bounds("reading").unwrap();
    // A line in the middle of the screen.
    let line = view.read_with(cx, |v, _| {
        let layouts = v.body_layouts.borrow();
        layouts.iter().find(|(_, l)| l.bounds().top() > screen.center().y).map(|(line, _)| *line).unwrap()
    });
    let expected = view.read_with(cx, |v, _| {
        let BodyView::Ready(_, body) = &v.state.body else { panic!() };
        body.lines[line].text()
    });
    assert!(expected.starts_with("Paragraph "), "{expected}");
    let at = letter(&view, cx, line, 2);
    cx.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some(expected));
}

#[gpui::test]
fn dragging_backwards_and_past_the_text_still_marks(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    let from = letter(&view, cx, 2, 3);
    let area = cx.debug_bounds("body-text").unwrap();
    // Up and to the left of the first letter, still inside the text area.
    let to = gpui::point(area.left(), area.top());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Hello Jeroen,\n\nSee".to_string()));

    // Far to the right of a short line: up to the end of that line.
    let from = letter(&view, cx, 0, 6);
    let line_y = letter(&view, cx, 2, 0).y;
    let to = gpui::point(area.right() - px(2.), line_y);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen,\n\nSee attached.".to_string()));
}

#[gpui::test]
fn double_click_marks_a_word_and_triple_click_the_line(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    let at = letter(&view, cx, 0, 8);
    let click = |cx: &mut VisualTestContext, count: usize| {
        cx.simulate_event(MouseDownEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    };
    click(cx, 1);
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), None, "a plain click marks nothing");
    click(cx, 2);
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Jeroen".to_string()));
    click(cx, 3);
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Hello Jeroen,".to_string()));
}

#[gpui::test]
fn copy_without_marking_takes_the_whole_message(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    let button = center(cx, "copy-text");
    cx.simulate_click(button, Modifiers::none());
    assert_eq!(clipboard(cx).as_deref(), Some("Hello Jeroen,\n\nSee attached."));
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Copied the text of this message".into())));
}

#[gpui::test]
fn marking_does_not_carry_over_to_the_next_message(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let second = view.read_with(cx, |v, _| v.state.messages[1].id);
    view.read_with(cx, |v, _| v.state.store().save_body(second, b"Subject: s\r\n\r\nOther mail here\r\n").unwrap());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    let at = letter(&view, cx, 0, 0);
    let to = letter(&view, cx, 0, 5);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    assert_eq!(view.read_with(cx, |v, _| v.marked_text()), Some("Hello".to_string()));

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.marked_text(), None));
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(clipboard(cx).as_deref(), Some("Other mail here"));
}
