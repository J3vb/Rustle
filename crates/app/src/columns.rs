//! The columns of the mail list: which ones are shown and how wide the name columns
//! are. Saved with the pane sizes in `layout.json`.

use rustle_storage::SortBy;
use serde::{Deserialize, Serialize};

/// A column of the mail list, in the order they are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Column {
    /// A flag to click on and off.
    Flag,
    /// A paperclip on mail that carries files.
    Files,
    From,
    To,
    /// Who the mail is with: the sender, or in Sent and Drafts the people it goes to.
    Who,
    Subject,
    /// A dot to click: unread or read.
    Read,
    /// A mark to click: move to Junk, or out of it.
    Junk,
    Size,
    Date,
}

/// Every column, in the order they are drawn.
pub const ALL: [Column; 10] = [
    Column::Flag,
    Column::Files,
    Column::From,
    Column::To,
    Column::Who,
    Column::Subject,
    Column::Read,
    Column::Junk,
    Column::Size,
    Column::Date,
];

/// Sizes in pixels at Normal text size.
pub const MIN_NAME: f32 = 60.;
pub const MAX_NAME: f32 = 360.;
const NAME: f32 = 116.;
const SIZE: f32 = 56.;
const DATE: f32 = 64.;
/// A column that holds one small mark.
pub const MARK: f32 = 16.;
/// The room the subject keeps, whatever else is shown.
const MIN_SUBJECT: f32 = 60.;
/// The room left and right of a row.
pub const ROW_PAD: f32 = 12.;
/// The first place of a row: the dot of an unread mail or the arrow of a conversation.
pub const LEAD: f32 = 16.;
/// Between two columns. Not scaled with the text size.
pub const GAP: f32 = 10.;

impl Column {
    pub fn title(self) -> &'static str {
        match self {
            Column::Flag => "Flag",
            Column::Files => "Attachment",
            Column::From => "From",
            Column::To => "To",
            Column::Who => "Correspondents",
            Column::Subject => "Subject",
            Column::Read => "Read or unread",
            Column::Junk => "Junk",
            Column::Size => "Size",
            Column::Date => "Date",
        }
    }

    /// The name of the column in tests.
    pub fn name(self) -> &'static str {
        match self {
            Column::Flag => "flag",
            Column::Files => "files",
            Column::From => "from",
            Column::To => "to",
            Column::Who => "who",
            Column::Subject => "subject",
            Column::Read => "read",
            Column::Junk => "junk",
            Column::Size => "size",
            Column::Date => "date",
        }
    }

    /// The name of its line in the menu that chooses the columns.
    pub fn menu_name(self) -> &'static str {
        match self {
            Column::Flag => "menu-column-flag",
            Column::Files => "menu-column-files",
            Column::From => "menu-column-from",
            Column::To => "menu-column-to",
            Column::Who => "menu-column-who",
            Column::Subject => "menu-column-subject",
            Column::Read => "menu-column-read",
            Column::Junk => "menu-column-junk",
            Column::Size => "menu-column-size",
            Column::Date => "menu-column-date",
        }
    }

    /// What a click on the name of the column sorts the list on. Junk has nothing to
    /// sort on: all mail of a folder is junk, or none of it.
    pub fn sorts_by(self) -> Option<SortBy> {
        Some(match self {
            Column::Flag => SortBy::Flag,
            Column::Files => SortBy::Files,
            Column::From => SortBy::From,
            Column::To => SortBy::To,
            Column::Who => SortBy::Who,
            Column::Subject => SortBy::Subject,
            Column::Read => SortBy::Read,
            Column::Junk => return None,
            Column::Size => SortBy::Size,
            Column::Date => SortBy::Date,
        })
    }

    /// A column of names: its width is the user's to choose.
    pub fn is_name(self) -> bool {
        matches!(self, Column::From | Column::To | Column::Who)
    }

    /// A column that holds one small mark and has a picture for a name.
    pub fn is_mark(self) -> bool {
        matches!(self, Column::Flag | Column::Files | Column::Read | Column::Junk)
    }
}

/// What the user chose for the mail list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListColumns {
    pub flag: bool,
    pub files: bool,
    pub from: bool,
    pub to: bool,
    pub who: bool,
    pub read: bool,
    pub junk: bool,
    pub size: bool,
    pub date: bool,
    /// Width of the name columns at Normal text size.
    pub from_w: f32,
    pub to_w: f32,
    pub who_w: f32,
}

impl Default for ListColumns {
    fn default() -> Self {
        Self {
            flag: false,
            files: false,
            from: true,
            to: false,
            who: false,
            read: false,
            junk: false,
            size: false,
            date: true,
            from_w: NAME,
            to_w: NAME,
            who_w: NAME,
        }
    }
}

/// The columns that are drawn in the list as it is now, with their width in pixels.
/// `None`: the column is switched off, or the list is too narrow for it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Fit {
    pub flag: Option<f32>,
    pub files: Option<f32>,
    pub from: Option<f32>,
    pub to: Option<f32>,
    pub who: Option<f32>,
    pub read: Option<f32>,
    pub junk: Option<f32>,
    pub size: Option<f32>,
    pub date: Option<f32>,
}

impl Fit {
    pub fn width(&self, column: Column) -> Option<f32> {
        match column {
            Column::Flag => self.flag,
            Column::Files => self.files,
            Column::From => self.from,
            Column::To => self.to,
            Column::Who => self.who,
            Column::Read => self.read,
            Column::Junk => self.junk,
            Column::Size => self.size,
            Column::Date => self.date,
            Column::Subject => None,
        }
    }

    /// The columns of a row that starts `step` pixels to the right (an older mail of
    /// an open conversation): its first name column is that much narrower, so the
    /// columns after it stay in line with the other rows.
    pub fn stepped(mut self, step: f32) -> Fit {
        if let Some(first) = self.from.as_mut().or(self.to.as_mut()).or(self.who.as_mut()) {
            *first = (*first - step).max(0.);
        }
        self
    }

    /// How far a column starts from the end of the row's first place (the dot or
    /// arrow): the columns drawn before it, each with the gap in front of it.
    pub fn left_of(&self, column: Column) -> f32 {
        let before = ALL.iter().take_while(|c| **c != column).filter_map(|c| self.width(*c));
        GAP + before.map(|w| w + GAP).sum::<f32>()
    }

    fn widths(&self) -> impl Iterator<Item = f32> {
        ALL.into_iter().filter_map(|c| self.width(c))
    }

    /// The width of a row that gives the subject its least room.
    fn needs(&self, scale: f32) -> f32 {
        let columns = self.widths().count() as f32;
        (2. * ROW_PAD + LEAD + MIN_SUBJECT) * scale + GAP * (columns + 1.) + self.widths().sum::<f32>()
    }
}

impl ListColumns {
    pub fn shows(&self, column: Column) -> bool {
        match column {
            Column::Flag => self.flag,
            Column::Files => self.files,
            Column::From => self.from,
            Column::To => self.to,
            Column::Who => self.who,
            Column::Read => self.read,
            Column::Junk => self.junk,
            Column::Size => self.size,
            Column::Date => self.date,
            Column::Subject => true,
        }
    }

    pub fn toggle(&mut self, column: Column) {
        let on = match column {
            Column::Flag => &mut self.flag,
            Column::Files => &mut self.files,
            Column::From => &mut self.from,
            Column::To => &mut self.to,
            Column::Who => &mut self.who,
            Column::Read => &mut self.read,
            Column::Junk => &mut self.junk,
            Column::Size => &mut self.size,
            Column::Date => &mut self.date,
            Column::Subject => return,
        };
        *on = !*on;
    }

    /// The width the user chose for a name column (at Normal text size), kept in range.
    pub fn chosen(&self, column: Column) -> f32 {
        let width = match column {
            Column::From => self.from_w,
            Column::To => self.to_w,
            Column::Who => self.who_w,
            _ => return 0.,
        };
        width.clamp(MIN_NAME, MAX_NAME)
    }

    /// Set the width of a name column (at Normal text size). Other columns have one width.
    pub fn set_width(&mut self, column: Column, width: f32) {
        let width = width.clamp(MIN_NAME, MAX_NAME).round();
        match column {
            Column::From => self.from_w = width,
            Column::To => self.to_w = width,
            Column::Who => self.who_w = width,
            _ => {}
        }
    }

    /// What fits in a list `list_w` pixels wide. `scale` is the text size compared to
    /// Normal. In a narrow list the name columns shrink first. When that is not enough
    /// columns are left out one by one, and the names get back the room that gives:
    /// Size, Junk, the read dot, the paperclip, the flag, then To and Correspondents
    /// while another name column is shown. One name column, the subject and Date
    /// always stay: in the narrowest list the subject gives way.
    pub fn fit(&self, list_w: f32, scale: f32) -> Fit {
        let name = |on: bool, column: Column| on.then(|| self.chosen(column) * scale);
        let mark = |on: bool| on.then_some(MARK * scale);
        let least = MIN_NAME * scale;
        let mut on = self.clone();
        let mut fit = Fit::default();
        for step in 0..=7 {
            match step {
                1 => on.size = false,
                2 => on.junk = false,
                3 => on.read = false,
                4 => on.files = false,
                5 => on.flag = false,
                6 => on.to = on.to && !(on.from || on.who),
                7 => on.who = on.who && !on.from,
                _ => {}
            }
            fit = Fit {
                flag: mark(on.flag),
                files: mark(on.files),
                from: name(on.from, Column::From),
                to: name(on.to, Column::To),
                who: name(on.who, Column::Who),
                read: mark(on.read),
                junk: mark(on.junk),
                size: on.size.then_some(SIZE * scale),
                date: on.date.then_some(DATE * scale),
            };
            let over = fit.needs(scale) - list_w;
            let spare: f32 = [fit.from, fit.to, fit.who].into_iter().flatten().map(|w| w - least).sum();
            if over > 0. && spare > 0. {
                let part = (over / spare).min(1.);
                for width in [&mut fit.from, &mut fit.to, &mut fit.who].into_iter().flatten() {
                    *width -= (*width - least) * part;
                }
            }
            if fit.needs(scale) <= list_w + 0.01 {
                break;
            }
        }
        fit
    }

    /// Are the name columns drawn narrower than chosen, for lack of room?
    pub fn names_are_shrunk(&self, fit: &Fit, scale: f32) -> bool {
        [Column::From, Column::To, Column::Who]
            .into_iter()
            .any(|c| fit.width(c).is_some_and(|w| w + 0.01 < self.chosen(c) * scale))
    }

    /// The widest a name column can be made (at Normal text size) in a list `list_w`
    /// wide that draws `fit` now, so the other columns and the subject keep their room.
    /// For names that are not shrunk: the width a column has now always fits.
    pub fn widest(&self, column: Column, fit: &Fit, list_w: f32, scale: f32) -> f32 {
        let drawn = fit.width(column).unwrap_or(0.);
        let spare = (list_w - fit.needs(scale)).max(0.);
        ((drawn + spare) / scale).floor().max(self.chosen(column)).clamp(MIN_NAME, MAX_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_list_shows_from_subject_and_date() {
        let fit = ListColumns::default().fit(470., 1.);
        assert_eq!(fit, Fit { from: Some(116.), to: None, size: None, date: Some(64.), ..Fit::default() });
    }

    #[test]
    fn columns_switch_on_and_off_but_the_subject_stays() {
        let mut columns = ListColumns::default();
        columns.toggle(Column::To);
        columns.toggle(Column::Size);
        columns.toggle(Column::Date);
        columns.toggle(Column::Subject);
        assert!(columns.shows(Column::To) && columns.shows(Column::Size) && !columns.shows(Column::Date));
        assert!(columns.shows(Column::Subject));
        let fit = columns.fit(900., 1.);
        assert_eq!(fit, Fit { from: Some(116.), to: Some(116.), size: Some(56.), date: None, ..Fit::default() });
    }

    #[test]
    fn a_name_column_keeps_a_sensible_width() {
        let mut columns = ListColumns::default();
        columns.set_width(Column::From, 203.4);
        assert_eq!(columns.from_w, 203.);
        columns.set_width(Column::From, 5.);
        assert_eq!(columns.from_w, MIN_NAME);
        columns.set_width(Column::To, 5000.);
        assert_eq!(columns.to_w, MAX_NAME);
        columns.set_width(Column::Date, 300.);
        assert_eq!(columns, ListColumns { from_w: MIN_NAME, to_w: MAX_NAME, ..ListColumns::default() });
    }

    #[test]
    fn in_a_narrow_list_names_shrink_first_and_then_columns_go() {
        let all = ListColumns {
            from: true,
            to: true,
            size: true,
            date: true,
            from_w: 200.,
            to_w: 100.,
            ..ListColumns::default()
        };
        let wide = all.fit(1000., 1.);
        assert_eq!(wide, Fit { from: Some(200.), to: Some(100.), size: Some(56.), date: Some(64.), ..Fit::default() });

        // 20 pixels short: the names give them up, the wider one more.
        let needs = wide.needs(1.);
        let fit = all.fit(needs - 20., 1.);
        assert!((fit.from.unwrap() + fit.to.unwrap() - 280.).abs() < 0.01, "{fit:?}");
        assert!(fit.from.unwrap() < 200. && fit.to.unwrap() < 100. && fit.to.unwrap() > MIN_NAME);
        assert_eq!((fit.size, fit.date), (Some(56.), Some(64.)));

        // Names at their least and still too wide: Size goes, and the names get its room.
        let least =
            Fit { from: Some(MIN_NAME), to: Some(MIN_NAME), size: Some(56.), date: Some(64.), ..Fit::default() };
        assert_eq!(all.fit(least.needs(1.), 1.), least);
        let fit = all.fit(least.needs(1.) - 1., 1.);
        assert_eq!(fit.size, None);
        let room_given = 56. + GAP - 1.;
        assert!((fit.from.unwrap() + fit.to.unwrap() - (2. * MIN_NAME + room_given)).abs() < 0.01, "{fit:?}");
        assert!((fit.needs(1.) - (least.needs(1.) - 1.)).abs() < 0.01, "the list is used to the last pixel");

        // Then To goes, and From gets its room.
        let without_size = Fit { size: None, ..least };
        let fit = all.fit(without_size.needs(1.) - 1., 1.);
        assert_eq!((fit.size, fit.to), (None, None));
        assert!((fit.from.unwrap() - (2. * MIN_NAME + GAP - 1.)).abs() < 0.01, "{fit:?}");

        // From and Date never go: in the narrowest list the subject gives way.
        assert_eq!(
            all.fit(100., 1.),
            Fit { from: Some(MIN_NAME), to: None, size: None, date: Some(64.), ..Fit::default() }
        );
    }

    fn every_column() -> ListColumns {
        ListColumns {
            flag: true,
            files: true,
            from: true,
            to: true,
            who: true,
            read: true,
            junk: true,
            size: true,
            date: true,
            ..ListColumns::default()
        }
    }

    fn shown(fit: &Fit) -> Vec<&'static str> {
        ALL.into_iter().filter(|c| fit.width(*c).is_some()).map(Column::name).collect()
    }

    #[test]
    fn in_a_narrow_list_the_marks_go_before_the_names() {
        let all = every_column();
        let mut seen = vec![shown(&all.fit(2000., 1.))];
        // Make the list narrower pixel by pixel and note each new set of columns.
        for list_w in (100..=900).rev() {
            let now = shown(&all.fit(list_w as f32, 1.));
            if seen.last() != Some(&now) {
                seen.push(now);
            }
        }
        assert_eq!(
            seen,
            [
                vec!["flag", "files", "from", "to", "who", "read", "junk", "size", "date"],
                vec!["flag", "files", "from", "to", "who", "read", "junk", "date"],
                vec!["flag", "files", "from", "to", "who", "read", "date"],
                vec!["flag", "files", "from", "to", "who", "date"],
                vec!["flag", "from", "to", "who", "date"],
                vec!["from", "to", "who", "date"],
                vec!["from", "who", "date"],
                vec!["from", "date"],
            ]
        );

        // Correspondents alone is the name column that stays.
        let who = ListColumns { from: false, to: true, ..every_column() };
        assert_eq!(shown(&who.fit(100., 1.)), ["who", "date"]);
        let to = ListColumns { from: false, who: false, ..every_column() };
        assert_eq!(shown(&to.fit(100., 1.)), ["to", "date"]);
    }

    #[test]
    fn a_mark_column_is_small_and_grows_with_the_text() {
        let fit = every_column().fit(2000., 1.25);
        assert_eq!((fit.flag, fit.files, fit.read, fit.junk), (Some(20.), Some(20.), Some(20.), Some(20.)));
        assert_eq!(fit.who, Some(145.));
    }

    #[test]
    fn a_column_starts_after_the_ones_before_it() {
        let fit = every_column().fit(2000., 1.);
        assert_eq!(fit.left_of(Column::Flag), GAP);
        assert_eq!(fit.left_of(Column::From), GAP + 2. * (MARK + GAP));
        assert_eq!(fit.left_of(Column::Who), fit.left_of(Column::From) + 2. * (116. + GAP));
        // A column that is not drawn takes no room.
        let fit = ListColumns { who: true, ..ListColumns::default() }.fit(2000., 1.);
        assert_eq!(fit.left_of(Column::Who), GAP + 116. + GAP);
    }

    #[test]
    fn the_width_of_correspondents_is_kept_and_stays_in_range() {
        let mut columns = ListColumns::default();
        columns.set_width(Column::Who, 250.2);
        assert_eq!(columns.who_w, 250.);
        let odd = ListColumns { who_w: 9000., ..ListColumns::default() };
        assert_eq!(odd.chosen(Column::Who), MAX_NAME);
        assert_eq!(columns.chosen(Column::Flag), 0., "a mark column has one width");
    }

    /// A `layout.json` written before the new columns: they are off, nothing else changes.
    #[test]
    fn an_older_file_without_the_new_columns_still_loads() {
        let old = r#"{"from":false,"to":true,"size":true,"date":true,"from_w":150.0,"to_w":90.0}"#;
        let columns: ListColumns = serde_json::from_str(old).unwrap();
        let expected =
            ListColumns { from: false, to: true, size: true, from_w: 150., to_w: 90., ..ListColumns::default() };
        assert_eq!(columns, expected);
        assert!(!columns.flag && !columns.files && !columns.who && !columns.read && !columns.junk);
        let again: ListColumns = serde_json::from_str(&serde_json::to_string(&every_column()).unwrap()).unwrap();
        assert_eq!(again, every_column());
    }

    #[test]
    fn names_are_shrunk_only_when_the_list_is_too_narrow() {
        let columns = ListColumns { from_w: 200., ..ListColumns::default() };
        assert!(!columns.names_are_shrunk(&columns.fit(1000., 1.), 1.));
        assert!(!columns.names_are_shrunk(&columns.fit(1000., 1.25), 1.25));
        assert!(columns.names_are_shrunk(&columns.fit(300., 1.), 1.));
        let without_names = ListColumns { from: false, ..ListColumns::default() };
        assert!(!without_names.names_are_shrunk(&without_names.fit(100., 1.), 1.));
    }

    /// Review: with From switched off, a narrow list dropped To as well and the rows
    /// showed no person at all.
    #[test]
    fn to_stays_when_it_is_the_only_name_column() {
        let sent = ListColumns { from: false, to: true, size: true, date: true, ..ListColumns::default() };
        for scale in [1., 1.25] {
            for list_w in [100., 260., 300.] {
                let fit = sent.fit(list_w, scale);
                assert_eq!(fit.from, None);
                assert!(fit.to.is_some_and(|w| w >= MIN_NAME * scale), "{list_w} at {scale}: {fit:?}");
                assert_eq!(fit.date, Some(64. * scale));
            }
        }
        assert_eq!(
            sent.fit(100., 1.),
            Fit { from: None, to: Some(MIN_NAME), size: None, date: Some(64.), ..Fit::default() }
        );
    }

    /// Review: a width from the file that is out of range counted as "shrunk" for
    /// good, and the edges could not be dragged any more.
    #[test]
    fn a_width_out_of_range_in_the_file_is_not_shrunk() {
        let columns: ListColumns = serde_json::from_str(r#"{"to":true,"from_w":500.0,"to_w":5.0}"#).unwrap();
        let fit = columns.fit(2000., 1.);
        assert_eq!((fit.from, fit.to), (Some(MAX_NAME), Some(MIN_NAME)));
        assert!(!columns.names_are_shrunk(&fit, 1.));
        assert!(columns.names_are_shrunk(&columns.fit(300., 1.), 1.), "a narrow list still shrinks them");
    }

    /// Review: an edge dragged past the room of the list made the names shrink, and
    /// from then on the edge did nothing.
    #[test]
    fn the_widest_name_column_still_fits_the_list() {
        for scale in [0.875, 1., 1.125, 1.25] {
            for list_w in [330., 470., 800.] {
                let mut columns = ListColumns { to: true, ..ListColumns::default() };
                let fit = columns.fit(list_w, scale);
                if columns.names_are_shrunk(&fit, scale) {
                    continue;
                }
                let widest = columns.widest(Column::From, &fit, list_w, scale);
                assert!(widest >= columns.from_w, "{list_w} at {scale}");
                columns.set_width(Column::From, widest);
                let fit = columns.fit(list_w, scale);
                assert!(!columns.names_are_shrunk(&fit, scale), "{list_w} at {scale}: {widest} {fit:?}");
                if widest < MAX_NAME {
                    columns.set_width(Column::From, widest + 1.);
                    assert!(columns.names_are_shrunk(&columns.fit(list_w, scale), scale), "one more does not fit");
                }
            }
        }
        // 470 wide with From and Date: the subject keeps its 60.
        let columns = ListColumns::default();
        let fit = columns.fit(470., 1.);
        assert_eq!(columns.widest(Column::From, &fit, 470., 1.), 276.);
        assert_eq!(columns.widest(Column::From, &fit, 2000., 1.), MAX_NAME);
    }

    /// Review: in a list with no room to spare, rounding could make "the widest" one
    /// less than the width the column has, so a drag to the right made it narrower.
    #[test]
    fn the_widest_is_never_less_than_the_width_a_column_has() {
        for scale in [0.9, 1., 1.1, 1.3] {
            for chosen in 60..=360 {
                let columns = ListColumns { from_w: chosen as f32, ..ListColumns::default() };
                let exact = Fit {
                    from: Some(chosen as f32 * scale),
                    to: None,
                    size: None,
                    date: Some(64. * scale),
                    ..Fit::default()
                };
                let widest = columns.widest(Column::From, &exact, exact.needs(scale), scale);
                assert_eq!(widest, chosen as f32, "{chosen} at {scale}");
            }
        }
    }

    #[test]
    fn the_default_columns_fit_in_the_narrowest_list() {
        let fit = ListColumns::default().fit(crate::layout::MIN_LIST, 1.);
        assert!(fit.from.is_some() && fit.date.is_some(), "{fit:?}");
        assert!(fit.needs(1.) <= crate::layout::MIN_LIST);
    }

    /// Review: with Large text the date vanished from the narrowest list.
    #[test]
    fn the_date_stays_at_every_text_size() {
        for scale in [0.875, 1., 1.125, 1.25] {
            let fit = ListColumns::default().fit(crate::layout::MIN_LIST, scale);
            assert_eq!(fit.date, Some(64. * scale), "at {scale}");
            assert!(fit.from.is_some_and(|w| w >= MIN_NAME * scale), "at {scale}: {fit:?}");
        }
    }

    #[test]
    fn a_row_that_starts_further_right_has_a_narrower_first_name() {
        let both = Fit { from: Some(116.), to: Some(100.), size: None, date: Some(64.), ..Fit::default() };
        assert_eq!(both.stepped(16.), Fit { from: Some(100.), ..both });
        let only_to = Fit { from: None, ..both };
        assert_eq!(only_to.stepped(16.), Fit { to: Some(84.), ..only_to });
        let none = Fit { from: None, to: None, size: None, date: Some(64.), ..Fit::default() };
        assert_eq!(none.stepped(16.), none);
    }

    #[test]
    fn bigger_text_makes_wider_columns() {
        let fit = ListColumns::default().fit(2000., 1.25);
        assert_eq!(fit, Fit { from: Some(145.), to: None, size: None, date: Some(80.), ..Fit::default() });
    }

    #[test]
    fn an_old_layout_file_gets_the_default_columns() {
        let columns: ListColumns = serde_json::from_str("{}").unwrap();
        assert_eq!(columns, ListColumns::default());
        let columns: ListColumns = serde_json::from_str(r#"{"to":true,"from_w":150.0}"#).unwrap();
        assert_eq!(columns, ListColumns { to: true, from_w: 150., ..ListColumns::default() });
    }
}
