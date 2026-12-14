//! The columns of the mail list: which ones are shown and how wide the name columns
//! are. Saved with the pane sizes in `layout.json`.

use serde::{Deserialize, Serialize};

/// A column of the mail list, in the order they are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Column {
    From,
    To,
    Subject,
    Size,
    Date,
}

/// Sizes in pixels at Normal text size.
pub const MIN_NAME: f32 = 60.;
pub const MAX_NAME: f32 = 360.;
const NAME: f32 = 116.;
const SIZE: f32 = 56.;
const DATE: f32 = 64.;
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
            Column::From => "From",
            Column::To => "To",
            Column::Subject => "Subject",
            Column::Size => "Size",
            Column::Date => "Date",
        }
    }

    /// The name of the column in tests.
    pub fn name(self) -> &'static str {
        match self {
            Column::From => "from",
            Column::To => "to",
            Column::Subject => "subject",
            Column::Size => "size",
            Column::Date => "date",
        }
    }
}

/// What the user chose for the mail list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListColumns {
    pub from: bool,
    pub to: bool,
    pub size: bool,
    pub date: bool,
    /// Width of the From and To columns at Normal text size.
    pub from_w: f32,
    pub to_w: f32,
}

impl Default for ListColumns {
    fn default() -> Self {
        Self { from: true, to: false, size: false, date: true, from_w: NAME, to_w: NAME }
    }
}

/// The columns that are drawn in the list as it is now, with their width in pixels.
/// `None`: the column is switched off, or the list is too narrow for it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Fit {
    pub from: Option<f32>,
    pub to: Option<f32>,
    pub size: Option<f32>,
    pub date: Option<f32>,
}

impl Fit {
    pub fn width(&self, column: Column) -> Option<f32> {
        match column {
            Column::From => self.from,
            Column::To => self.to,
            Column::Size => self.size,
            Column::Date => self.date,
            Column::Subject => None,
        }
    }

    /// The columns of a row that starts `step` pixels to the right (an older mail of
    /// an open conversation): its first name column is that much narrower, so the
    /// columns after it stay in line with the other rows.
    pub fn stepped(mut self, step: f32) -> Fit {
        if let Some(first) = self.from.as_mut().or(self.to.as_mut()) {
            *first = (*first - step).max(0.);
        }
        self
    }

    fn widths(&self) -> impl Iterator<Item = f32> {
        [self.from, self.to, self.size, self.date].into_iter().flatten()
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
            Column::From => self.from,
            Column::To => self.to,
            Column::Size => self.size,
            Column::Date => self.date,
            Column::Subject => true,
        }
    }

    pub fn toggle(&mut self, column: Column) {
        match column {
            Column::From => self.from = !self.from,
            Column::To => self.to = !self.to,
            Column::Size => self.size = !self.size,
            Column::Date => self.date = !self.date,
            Column::Subject => {}
        }
    }

    /// Set the width of a name column (at Normal text size). Other columns have one width.
    pub fn set_width(&mut self, column: Column, width: f32) {
        let width = width.clamp(MIN_NAME, MAX_NAME).round();
        match column {
            Column::From => self.from_w = width,
            Column::To => self.to_w = width,
            _ => {}
        }
    }

    /// What fits in a list `list_w` pixels wide. `scale` is the text size compared to
    /// Normal. In a narrow list the name columns shrink first. When that is not enough
    /// Size is left out, then To when From is shown too, and the names get back the
    /// room that gives. One name column, the subject and Date always stay: in the
    /// narrowest list the subject gives way.
    pub fn fit(&self, list_w: f32, scale: f32) -> Fit {
        let name = |on: bool, width: f32| on.then(|| width.clamp(MIN_NAME, MAX_NAME) * scale);
        let least = MIN_NAME * scale;
        let mut fit = Fit::default();
        for (size, to) in [(self.size, self.to), (false, self.to), (false, self.to && !self.from)] {
            fit = Fit {
                from: name(self.from, self.from_w),
                to: name(to, self.to_w),
                size: size.then_some(SIZE * scale),
                date: self.date.then_some(DATE * scale),
            };
            let over = fit.needs(scale) - list_w;
            let spare: f32 = [fit.from, fit.to].into_iter().flatten().map(|w| w - least).sum();
            if over > 0. && spare > 0. {
                let part = (over / spare).min(1.);
                for width in [&mut fit.from, &mut fit.to].into_iter().flatten() {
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
        let shrunk = |drawn: Option<f32>, chosen: f32| {
            drawn.is_some_and(|w| w + 0.01 < chosen.clamp(MIN_NAME, MAX_NAME) * scale)
        };
        shrunk(fit.from, self.from_w) || shrunk(fit.to, self.to_w)
    }

    /// The widest a name column can be made (at Normal text size) in a list `list_w`
    /// wide that draws `fit` now, so the other columns and the subject keep their room.
    /// For names that are not shrunk: the width a column has now always fits.
    pub fn widest(&self, column: Column, fit: &Fit, list_w: f32, scale: f32) -> f32 {
        let chosen = match column {
            Column::From => self.from_w,
            Column::To => self.to_w,
            _ => 0.,
        };
        let drawn = fit.width(column).unwrap_or(0.);
        let spare = (list_w - fit.needs(scale)).max(0.);
        ((drawn + spare) / scale).floor().max(chosen).clamp(MIN_NAME, MAX_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_list_shows_from_subject_and_date() {
        let fit = ListColumns::default().fit(470., 1.);
        assert_eq!(fit, Fit { from: Some(116.), to: None, size: None, date: Some(64.) });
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
        assert_eq!(fit, Fit { from: Some(116.), to: Some(116.), size: Some(56.), date: None });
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
        let all = ListColumns { from: true, to: true, size: true, date: true, from_w: 200., to_w: 100. };
        let wide = all.fit(1000., 1.);
        assert_eq!(wide, Fit { from: Some(200.), to: Some(100.), size: Some(56.), date: Some(64.) });

        // 20 pixels short: the names give them up, the wider one more.
        let needs = wide.needs(1.);
        let fit = all.fit(needs - 20., 1.);
        assert!((fit.from.unwrap() + fit.to.unwrap() - 280.).abs() < 0.01, "{fit:?}");
        assert!(fit.from.unwrap() < 200. && fit.to.unwrap() < 100. && fit.to.unwrap() > MIN_NAME);
        assert_eq!((fit.size, fit.date), (Some(56.), Some(64.)));

        // Names at their least and still too wide: Size goes, and the names get its room.
        let least = Fit { from: Some(MIN_NAME), to: Some(MIN_NAME), size: Some(56.), date: Some(64.) };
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
        assert_eq!(all.fit(100., 1.), Fit { from: Some(MIN_NAME), to: None, size: None, date: Some(64.) });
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
        assert_eq!(sent.fit(100., 1.), Fit { from: None, to: Some(MIN_NAME), size: None, date: Some(64.) });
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
                let exact = Fit { from: Some(chosen as f32 * scale), to: None, size: None, date: Some(64. * scale) };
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
        let both = Fit { from: Some(116.), to: Some(100.), size: None, date: Some(64.) };
        assert_eq!(both.stepped(16.), Fit { from: Some(100.), ..both });
        let only_to = Fit { from: None, ..both };
        assert_eq!(only_to.stepped(16.), Fit { to: Some(84.), ..only_to });
        let none = Fit { from: None, to: None, size: None, date: Some(64.) };
        assert_eq!(none.stepped(16.), none);
    }

    #[test]
    fn bigger_text_makes_wider_columns() {
        let fit = ListColumns::default().fit(2000., 1.25);
        assert_eq!(fit, Fit { from: Some(145.), to: None, size: None, date: Some(80.) });
    }

    #[test]
    fn an_old_layout_file_gets_the_default_columns() {
        let columns: ListColumns = serde_json::from_str("{}").unwrap();
        assert_eq!(columns, ListColumns::default());
        let columns: ListColumns = serde_json::from_str(r#"{"to":true,"from_w":150.0}"#).unwrap();
        assert_eq!(columns, ListColumns { to: true, from_w: 150., ..ListColumns::default() });
    }
}
