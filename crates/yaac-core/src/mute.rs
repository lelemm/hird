//! The Mute dialog (decision D90): until I unmute it (the default), for a duration, or until a
//! date and time. A duration becomes a fixed moment when the dialog is confirmed; a moment in
//! the past cannot be chosen. Times are the host's local time (D91): the caller passes "now"
//! and the zone.

use crate::key::ThreadKey;
use crate::time::{self, Zone};

/// Which of the three choices is selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MuteChoice {
    /// Until I unmute it.
    #[default]
    Forever,
    /// For a number of minutes, hours, or days.
    For,
    /// Until a date and time of day.
    Until,
}

/// The unit of "For".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DurationUnit {
    /// Minutes.
    Minutes,
    /// Hours.
    #[default]
    Hours,
    /// Days.
    Days,
}

impl DurationUnit {
    /// All, in menu order.
    pub const ALL: [DurationUnit; 3] = [DurationUnit::Minutes, DurationUnit::Hours, DurationUnit::Days];

    /// "hours".
    pub fn label(self) -> &'static str {
        match self {
            DurationUnit::Minutes => "minutes",
            DurationUnit::Hours => "hours",
            DurationUnit::Days => "days",
        }
    }

    fn secs(self) -> i64 {
        match self {
            DurationUnit::Minutes => 60,
            DurationUnit::Hours => 3600,
            DurationUnit::Days => 86_400,
        }
    }
}

/// The dialog's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MuteDialog {
    /// The thread.
    pub key: ThreadKey,
    /// "Mute <title>".
    pub title: String,
    /// The selected choice.
    pub choice: MuteChoice,
    /// "For": the number, as typed.
    pub amount: String,
    /// "For": the unit.
    pub unit: DurationUnit,
    /// "Until": the local date (year, month, day).
    pub date: (i64, u32, u32),
    /// "Until": the local time of day, as typed ("14:30").
    pub time: String,
    /// The month the date picker shows (year, month).
    pub month: (i64, u32),
    /// "Until": the date as typed in its field ("2026-11-21"); the calendar writes it too.
    pub date_text: String,
    /// The calendar dropdown under the date field is open (D112).
    pub calendar_open: bool,
    /// The calendar's keyboard cursor (a day; the shown month follows it).
    pub cursor: (i64, u32, u32),
    /// A bulk mute (D138): every thread the choice applies to (`key` is the first). Empty for
    /// one thread.
    pub many: Vec<ThreadKey>,
}

/// A date as the field shows it.
pub fn date_label((y, m, d): (i64, u32, u32)) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

/// A typed date ("2026-11-21", also with `/` or `.`), if it is a real day.
pub fn parse_date(text: &str) -> Option<(i64, u32, u32)> {
    let mut it = text.trim().split(['-', '/', '.']).map(str::trim);
    let y = it.next()?.parse::<i64>().ok()?;
    let m = it.next()?.parse::<u32>().ok()?;
    let d = it.next()?.parse::<u32>().ok()?;
    if it.next().is_some() || !(1..=12).contains(&m) || d == 0 || d > time::days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

/// The calendar always has this many week rows, so it never changes size (D112).
pub const WEEKS: usize = 6;

/// What the dialog would do, or why it cannot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MuteOutcome {
    /// Mute until this moment (`None`: no end).
    Mute(Option<i64>),
    /// Unavailable, with the reason shown beside the Mute button.
    Unavailable(String),
}

impl MuteDialog {
    /// A fresh dialog: "Until I unmute it" selected; "For 2 hours" and "Until" one hour from
    /// now (on the hour) ready if chosen.
    pub fn new(key: ThreadKey, title: &str, now: i64, zone: Zone) -> Self {
        let later = time::local(now + 3600, zone);
        Self {
            key,
            title: format!("Mute {}", crate::dialog_view::quoted(title)),
            choice: MuteChoice::Forever,
            amount: "2".into(),
            unit: DurationUnit::Hours,
            date: (later.year, later.month, later.day),
            time: format!("{:02}:00", later.hour),
            month: (later.year, later.month),
            date_text: date_label((later.year, later.month, later.day)),
            calendar_open: false,
            cursor: (later.year, later.month, later.day),
            many: Vec::new(),
        }
    }

    /// A bulk mute (D138): "Mute 3 threads", one choice for all of `keys`; `None` when there
    /// are none.
    pub fn many(keys: Vec<ThreadKey>, now: i64, zone: Zone) -> Option<Self> {
        let first = keys.first()?.clone();
        let mut d = Self::new(first, "", now, zone);
        d.title = format!("Mute {}", crate::bulk::threads(keys.len()));
        d.many = keys;
        Some(d)
    }

    /// "Change…" on a muted thread: the dialog with its current mute.
    pub fn prefill(key: ThreadKey, title: &str, until: Option<i64>, now: i64, zone: Zone) -> Self {
        let mut d = Self::new(key, title, now, zone);
        if let Some(u) = until {
            let l = time::local(u, zone);
            d.choice = MuteChoice::Until;
            d.date = (l.year, l.month, l.day);
            d.time = format!("{:02}:{:02}", l.hour, l.minute);
            d.month = (l.year, l.month);
            d.date_text = date_label(d.date);
            d.cursor = d.date;
        }
        d
    }

    /// The date field was edited: a real day becomes the date (and the calendar's month).
    pub fn date_typed(&mut self) {
        self.choice = MuteChoice::Until;
        if let Some(date) = parse_date(&self.date_text) {
            self.date = date;
            self.month = (date.0, date.1);
            self.cursor = date;
        }
    }

    /// A day picked in the calendar: it becomes the date, the field shows it, and the
    /// dropdown closes.
    pub fn pick_day(&mut self, day: u32) {
        self.date = (self.month.0, self.month.1, day);
        self.date_text = date_label(self.date);
        self.choice = MuteChoice::Until;
        self.calendar_open = false;
    }

    /// The calendar's cells: always [`WEEKS`] rows of seven (Monday first), `None` outside
    /// the shown month.
    pub fn month_cells(&self) -> [[Option<u32>; 7]; WEEKS] {
        let first = time::first_weekday(self.month.0, self.month.1);
        let days = time::days_in_month(self.month.0, self.month.1);
        let mut out = [[None; 7]; WEEKS];
        for (i, cell) in out.iter_mut().flatten().enumerate() {
            let n = i64::try_from(i).unwrap_or(0) - i64::from(first) + 1;
            if n >= 1 && n <= i64::from(days) {
                *cell = u32::try_from(n).ok();
            }
        }
        out
    }

    fn parse_time(&self) -> Option<(u32, u32)> {
        let (h, m) = self.time.trim().split_once(':')?;
        let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some((h, m))
    }

    /// What confirming would do at `now` in `zone`. A duration becomes a fixed moment here.
    pub fn outcome_in(&self, now: i64, zone: Zone) -> MuteOutcome {
        match self.choice {
            MuteChoice::Forever => MuteOutcome::Mute(None),
            MuteChoice::For => match self.amount.trim().parse::<u32>() {
                Ok(n) if n > 0 => MuteOutcome::Mute(Some(now + i64::from(n) * self.unit.secs())),
                _ => MuteOutcome::Unavailable("Enter a number above zero".into()),
            },
            MuteChoice::Until => {
                if parse_date(&self.date_text) != Some(self.date) {
                    return MuteOutcome::Unavailable("Enter a date like 2026-11-21".into());
                }
                let Some((h, m)) = self.parse_time() else {
                    return MuteOutcome::Unavailable("Enter a time like 14:30".into());
                };
                let (y, mo, d) = self.date;
                let at = time::from_local(y, mo, d, h, m, zone);
                if at <= now { MuteOutcome::Unavailable("That moment has passed".into()) } else { MuteOutcome::Mute(Some(at)) }
            }
        }
    }

    /// The resulting moment, shown beneath "For" in secondary text: "until Sat 21 Nov, 14:30".
    pub fn for_preview(&self, now: i64, zone: Zone) -> Option<String> {
        let probe = Self { choice: MuteChoice::For, ..self.clone() };
        match probe.outcome_in(now, zone) {
            MuteOutcome::Mute(Some(t)) => Some(format!("until {}", time::moment_in(t, zone))),
            _ => None,
        }
    }

    /// Opens or closes the calendar; it opens on the chosen date's month, the cursor on it.
    pub fn toggle_calendar(&mut self) {
        self.calendar_open = !self.calendar_open;
        self.month = (self.date.0, self.date.1);
        self.cursor = self.date;
        self.choice = MuteChoice::Until;
    }

    /// The calendar's cursor moved by `days` (Left/Right one, Up/Down seven); the shown month
    /// follows it.
    pub fn move_cursor(&mut self, days: i64) {
        let (mut y, mut m, d) = self.cursor;
        let mut d = i64::from(d) + days;
        while d < 1 {
            (y, m) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
            d += i64::from(time::days_in_month(y, m));
        }
        while d > i64::from(time::days_in_month(y, m)) {
            d -= i64::from(time::days_in_month(y, m));
            (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        }
        self.cursor = (y, m, u32::try_from(d).unwrap_or(1));
        self.month = (y, m);
    }

    /// The calendar moved by `delta` months (PageUp/PageDown, its arrows): the cursor keeps its
    /// day where the month has it.
    pub fn shift_cursor_month(&mut self, delta: i32) {
        self.shift_month(delta);
        let (y, m) = self.month;
        self.cursor = (y, m, self.cursor.2.min(time::days_in_month(y, m)));
    }

    /// Enter on the cursor: its day becomes the date (and the calendar closes) unless it is
    /// past. Whether it was chosen.
    pub fn choose_cursor(&mut self, now: i64, zone: Zone) -> bool {
        let (y, m, d) = self.cursor;
        self.month = (y, m);
        if self.day_is_past(d, now, zone) {
            return false;
        }
        self.pick_day(d);
        true
    }

    /// Move the date picker by `delta` months.
    pub fn shift_month(&mut self, delta: i32) {
        let (mut y, mut m) = self.month;
        let total = y * 12 + i64::from(m) - 1 + i64::from(delta);
        y = total.div_euclid(12);
        m = u32::try_from(total.rem_euclid(12)).unwrap_or(0) + 1;
        self.month = (y, m);
    }

    /// Whether a day of the shown month is before today (drawn unavailable in the picker).
    pub fn day_is_past(&self, day: u32, now: i64, zone: Zone) -> bool {
        let t = time::local(now, zone);
        (self.month.0, self.month.1, day) < (t.year, t.month, t.day)
    }
}

/// The ids of the Mute selector's choices.
pub const KIND_FOREVER: &str = "mute.forever";
pub const KIND_FOR: &str = "mute.for";
pub const KIND_UNTIL: &str = "mute.until";

impl MuteDialog {
    /// The dialog (screen 33) on the dialog host, as one form: a `Mute` selector (`kind`: Until I
    /// unmute it, For a while, Until a date and time) revealing its fields — an amount
    /// (`amount`) and its unit (`unit`) with the moment it comes to, or a date (`date`), its
    /// calendar (`calendar`) and a time (`time`) — what muting does, `mute` (Enter, unavailable
    /// with its reason for a moment in the past) and Cancel.
    pub fn view(&self, now: i64, zone: Zone) -> crate::dialog_view::DialogView {
        use crate::dialog_view::{Action, Block, Control, DialogView, DialogWidth, MenuEntry, Selector, Value};
        let mut v = DialogView::new("mute", self.title.clone(), DialogWidth::Confirm);
        let kinds = [
            (KIND_FOREVER, "Until I unmute it", MuteChoice::Forever),
            (KIND_FOR, "For a while", MuteChoice::For),
            (KIND_UNTIL, "Until a date and time", MuteChoice::Until),
        ];
        let value = kinds.iter().find(|k| k.2 == self.choice).map_or("", |k| k.1);
        let menu = kinds.iter().map(|(id, label, c)| MenuEntry::Item { id: (*id).into(), label: (*label).into(), checked: *c == self.choice, trailing: None, detail: None, disabled: None }).collect();
        v.body.push(Block::Selector(Selector { name: "kind".into(), label: "Mute".into(), value: value.into(), reason: None, menu, caption: None }));
        let field = |name: &str, value: &str, placeholder: &str, width: f32| Control::Field { name: name.into(), value: value.into(), placeholder: placeholder.into(), lines: 1, width: Some(width), error: None };
        match self.choice {
            MuteChoice::Forever => {}
            MuteChoice::For => {
                let units = DurationUnit::ALL
                    .iter()
                    .map(|u| MenuEntry::Item { id: format!("mute.unit.{}", u.label()), label: u.label().into(), checked: *u == self.unit, trailing: None, detail: None, disabled: None })
                    .collect();
                v.body.push(Block::Group {
                    label: "For".into(),
                    value: Value::Controls {
                        controls: vec![field("amount", &self.amount, "2", 64.0), Control::Selector(Selector { name: "unit".into(), label: String::new(), value: self.unit.label().into(), reason: None, menu: units, caption: None })],
                    },
                    caption: self.for_preview(now, zone),
                });
            }
            MuteChoice::Until => {
                v.body.push(Block::Group {
                    label: "Until".into(),
                    value: Value::Controls {
                        controls: vec![
                            field("date", &self.date_text, "2026-11-21", 120.0),
                            Control::Icon { name: "calendar".into(), icon: crate::design::icon::CALENDAR, tip: "Choose a date".into() },
                            field("time", &self.time, "14:30", 72.0),
                        ],
                    },
                    caption: Some("Your local time".into()),
                });
            }
        }
        v.body.push(Block::info("The agent keeps working. If it gets blocked it still comes to the top of its group."));
        let why = match self.outcome_in(now, zone) {
            MuteOutcome::Mute(_) => None,
            MuteOutcome::Unavailable(why) => Some(why),
        };
        v.actions = vec![Action::primary("mute", "Mute").disabled(why), Action::cancel()];
        v
    }

    /// Applies a choice of the `kind` or `unit` selector.
    pub fn choose(&mut self, selector: &str, item: &str) {
        match (selector, item) {
            ("kind", KIND_FOREVER) => self.choice = MuteChoice::Forever,
            ("kind", KIND_FOR) => self.choice = MuteChoice::For,
            ("kind", KIND_UNTIL) => self.choice = MuteChoice::Until,
            ("unit", id) => {
                if let Some(u) = DurationUnit::ALL.into_iter().find(|u| id == format!("mute.unit.{}", u.label())) {
                    self.unit = u;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use yaac_protocol::{TargetId, ThreadId};

    use super::*;

    fn key() -> ThreadKey {
        ThreadKey::new(TargetId::new("local"), ThreadId::new("t"))
    }

    #[test]
    fn outcomes_table() {
        let zone = Zone::new(-3 * 3600);
        // Fri 20 Nov 2026, 11:00 local.
        let now = time::from_local(2026, 11, 20, 11, 0, zone);
        let base = MuteDialog::new(key(), "billing-service", now, zone);
        assert_eq!(base.title, "Mute “billing-service”");
        let with = |f: &dyn Fn(&mut MuteDialog)| {
            let mut d = base.clone();
            f(&mut d);
            d.outcome_in(now, zone)
        };
        let cases: Vec<(&str, MuteOutcome)> = vec![
            ("default: no end", with(&|_| {})),
            ("for 2 hours", with(&|d| d.choice = MuteChoice::For)),
            ("for 30 minutes", with(&|d| {
                d.choice = MuteChoice::For;
                d.amount = "30".into();
                d.unit = DurationUnit::Minutes;
            })),
            ("for 3 days", with(&|d| {
                d.choice = MuteChoice::For;
                d.amount = "3".into();
                d.unit = DurationUnit::Days;
            })),
            ("for zero", with(&|d| {
                d.choice = MuteChoice::For;
                d.amount = "0".into();
            })),
            ("until tomorrow 09:00", with(&|d| {
                d.choice = MuteChoice::Until;
                d.date = (2026, 11, 21);
                d.date_text = "2026-11-21".into();
                d.time = "09:00".into();
            })),
            ("until earlier today", with(&|d| {
                d.choice = MuteChoice::Until;
                d.date = (2026, 11, 20);
                d.date_text = "2026-11-20".into();
                d.time = "10:59".into();
            })),
            ("until a bad time", with(&|d| {
                d.choice = MuteChoice::Until;
                d.time = "25:00".into();
            })),
        ];
        let want = [
            MuteOutcome::Mute(None),
            MuteOutcome::Mute(Some(now + 7200)),
            MuteOutcome::Mute(Some(now + 1800)),
            MuteOutcome::Mute(Some(now + 3 * 86_400)),
            MuteOutcome::Unavailable("Enter a number above zero".into()),
            MuteOutcome::Mute(Some(time::from_local(2026, 11, 21, 9, 0, zone))),
            MuteOutcome::Unavailable("That moment has passed".into()),
            MuteOutcome::Unavailable("Enter a time like 14:30".into()),
        ];
        for ((name, got), want) in cases.into_iter().zip(want) {
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn the_preview_and_the_until_round_trip_in_local_time_across_a_day_boundary() {
        // 22:30 local in UTC−3 is 01:30 UTC the next day.
        let zone = Zone::new(-3 * 3600);
        let now = time::from_local(2026, 11, 20, 22, 30, zone);
        let mut d = MuteDialog::new(key(), "x", now, zone);
        d.choice = MuteChoice::For;
        assert_eq!(d.for_preview(now, zone).as_deref(), Some("until Sat 21 Nov, 00:30"));
        // "Change…" prefills the same local date and time, and confirming gives the same instant.
        let MuteOutcome::Mute(Some(until)) = d.outcome_in(now, zone) else { panic!() };
        let again = MuteDialog::prefill(key(), "x", Some(until), now, zone);
        assert_eq!((again.choice, again.date, again.time.as_str()), (MuteChoice::Until, (2026, 11, 21), "00:30"));
        assert_eq!(again.outcome_in(now, zone), MuteOutcome::Mute(Some(until)));
        // The same instant in UTC is another day and time.
        let utc = MuteDialog::prefill(key(), "x", Some(until), now, Zone::UTC);
        assert_eq!((utc.date, utc.time.as_str()), ((2026, 11, 21), "03:30"));
    }

    #[test]
    fn the_calendar_always_has_six_rows_and_the_field_follows_it() {
        let zone = Zone::UTC;
        let now = time::from_local(2026, 11, 20, 12, 0, zone);
        let mut d = MuteDialog::new(key(), "x", now, zone);
        // Months that need four, five and six rows: always six, every day once.
        for (y, m) in [(2027, 2), (2026, 11), (2026, 8), (2021, 2), (2026, 3)] {
            d.month = (y, m);
            let cells = d.month_cells();
            assert_eq!(cells.len(), WEEKS);
            let days: Vec<u32> = cells.iter().flatten().flatten().copied().collect();
            assert_eq!(days, (1..=time::days_in_month(y, m)).collect::<Vec<_>>(), "{y}-{m}");
        }
        // February 2021 starts on a Monday and fits four rows: the last two are blank.
        d.month = (2021, 2);
        assert!(d.month_cells()[4].iter().chain(&d.month_cells()[5]).all(Option::is_none));
        // Picking a day fills the field and closes the dropdown; typing a date moves it.
        d.month = (2026, 12);
        d.calendar_open = true;
        d.pick_day(24);
        assert_eq!((d.date, d.date_text.as_str(), d.calendar_open), ((2026, 12, 24), "2026-12-24", false));
        d.date_text = "2027-01-05".into();
        d.date_typed();
        assert_eq!((d.date, d.month), ((2027, 1, 5), (2027, 1)));
        d.date_text = "2027-02-30".into();
        d.date_typed();
        assert_eq!(d.outcome_in(now, zone), MuteOutcome::Unavailable("Enter a date like 2026-11-21".into()));
        assert_eq!(parse_date("2026/11/21"), Some((2026, 11, 21)));
    }

    #[test]
    fn the_month_grid_moves_and_knows_past_days() {
        let zone = Zone::UTC;
        let now = time::from_local(2026, 12, 15, 12, 0, zone);
        let mut d = MuteDialog::new(key(), "x", now, zone);
        assert_eq!(d.month, (2026, 12));
        assert!(d.day_is_past(14, now, zone) && !d.day_is_past(15, now, zone));
        d.shift_month(1);
        assert_eq!(d.month, (2027, 1));
        assert!(!d.day_is_past(1, now, zone));
        d.shift_month(-2);
        assert_eq!(d.month, (2026, 11));
        assert!(d.day_is_past(30, now, zone));
    }

    #[test]
    fn the_calendar_cursor_crosses_months_and_skips_past_days() {
        let zone = Zone::UTC;
        let now = time::from_local(2026, 11, 20, 9, 0, zone);
        let mut d = MuteDialog::new(ThreadKey::new("local", "t"), "t", now, zone);
        d.toggle_calendar();
        assert_eq!(d.cursor, (2026, 11, 20));
        d.move_cursor(14);
        assert_eq!((d.cursor, d.month), ((2026, 12, 4), (2026, 12)));
        d.shift_cursor_month(-1);
        assert_eq!(d.cursor, (2026, 11, 4));
        assert!(!d.choose_cursor(now, zone), "a past day is not chosen");
        d.move_cursor(-7 * 6);
        assert_eq!(d.cursor.1, 9);
        d.cursor = (2026, 11, 30);
        assert!(d.choose_cursor(now, zone));
        assert_eq!((d.date, d.calendar_open), ((2026, 11, 30), false));
    }

}
