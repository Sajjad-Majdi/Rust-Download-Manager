use chrono::{Datelike, NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Sat,
    Sun,
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
}

impl Weekday {
    pub const ALL: [Weekday; 7] =
        [Weekday::Sat, Weekday::Sun, Weekday::Mon, Weekday::Tue, Weekday::Wed, Weekday::Thu, Weekday::Fri];

    fn from_chrono(d: chrono::Weekday) -> Self {
        match d {
            chrono::Weekday::Sat => Weekday::Sat,
            chrono::Weekday::Sun => Weekday::Sun,
            chrono::Weekday::Mon => Weekday::Mon,
            chrono::Weekday::Tue => Weekday::Tue,
            chrono::Weekday::Wed => Weekday::Wed,
            chrono::Weekday::Thu => Weekday::Thu,
            chrono::Weekday::Fri => Weekday::Fri,
        }
    }
}

/// When the Later list runs. Times are local, minutes since midnight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    pub start_minute: u16,
    /// Pause the Later list at this time. `None`: run until it is empty.
    pub stop_minute: Option<u16>,
    /// Days the window may start on. Empty means every day.
    pub days: Vec<Weekday>,
}

impl Default for Schedule {
    fn default() -> Self {
        // 02:00 to 08:00, the classic cheap night window.
        Schedule { enabled: false, start_minute: 2 * 60, stop_minute: Some(8 * 60), days: Vec::new() }
    }
}

impl Schedule {
    fn day_ok(&self, d: chrono::Weekday) -> bool {
        self.days.is_empty() || self.days.contains(&Weekday::from_chrono(d))
    }

    /// True if `now` is inside a window that has a stop time.
    pub fn in_window(&self, now: NaiveDateTime) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(stop) = self.stop_minute else { return false };
        let m = minute_of(now.time());
        let (start, stop) = (self.start_minute, stop);
        if start == stop {
            return false;
        }
        if start < stop {
            m >= start && m < stop && self.day_ok(now.weekday())
        } else if m >= start {
            // Window crosses midnight; started today.
            self.day_ok(now.weekday())
        } else if m < stop {
            // Started yesterday.
            self.day_ok(now.weekday().pred())
        } else {
            false
        }
    }

    /// True during the start minute (for schedules without a stop time).
    pub fn is_start_minute(&self, now: NaiveDateTime) -> bool {
        self.enabled && minute_of(now.time()) == self.start_minute && self.day_ok(now.weekday())
    }

    /// For a schedule without a stop time: the start time of today has
    /// passed (within `catch_up` minutes) and the list has not run today yet.
    /// So a PC that was asleep, or an app that started late, still runs it.
    pub fn due_today(&self, now: NaiveDateTime, last_run: Option<chrono::NaiveDate>, catch_up: u16) -> bool {
        if !self.enabled || self.stop_minute.is_some() || last_run == Some(now.date()) {
            return false;
        }
        let m = minute_of(now.time());
        m >= self.start_minute && m - self.start_minute <= catch_up && self.day_ok(now.weekday())
    }

    /// Whether the Later list should open now, given whether it was open at
    /// the last check. Returns `Some(open)` on a change.
    pub fn transition(&self, prev_in_window: bool, now: NaiveDateTime) -> (bool, Option<bool>) {
        if self.stop_minute.is_some() {
            let inside = self.in_window(now);
            let change = (inside != prev_in_window).then_some(inside);
            (inside, change)
        } else {
            let inside = self.is_start_minute(now);
            let change = (inside && !prev_in_window).then_some(true);
            (inside, change)
        }
    }
}

fn minute_of(t: NaiveTime) -> u16 {
    (t.hour() * 60 + t.minute()) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(d: u32, h: u32, m: u32) -> NaiveDateTime {
        // 2026-12-05 is a Saturday.
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn same_day_window() {
        let s = Schedule { enabled: true, start_minute: 120, stop_minute: Some(480), days: vec![] };
        assert!(!s.in_window(at(5, 1, 59)));
        assert!(s.in_window(at(5, 2, 0)));
        assert!(s.in_window(at(5, 7, 59)));
        assert!(!s.in_window(at(5, 8, 0)));
    }

    #[test]
    fn overnight_window_and_days() {
        let s = Schedule {
            enabled: true,
            start_minute: 23 * 60,
            stop_minute: Some(6 * 60),
            days: vec![Weekday::Sat],
        };
        assert!(s.in_window(at(5, 23, 30))); // Saturday night
        assert!(s.in_window(at(6, 5, 59))); // Sunday early morning, started Saturday
        assert!(!s.in_window(at(6, 23, 30))); // Sunday night: not a start day
        assert!(!s.in_window(at(5, 12, 0)));
    }

    #[test]
    fn disabled_never_opens() {
        let s = Schedule { enabled: false, ..Default::default() };
        assert!(!s.in_window(at(5, 3, 0)));
    }

    #[test]
    fn transitions() {
        let s = Schedule { enabled: true, start_minute: 120, stop_minute: Some(180), days: vec![] };
        assert_eq!(s.transition(false, at(5, 1, 0)), (false, None));
        assert_eq!(s.transition(false, at(5, 2, 0)), (true, Some(true)));
        assert_eq!(s.transition(true, at(5, 2, 30)), (true, None));
        assert_eq!(s.transition(true, at(5, 3, 0)), (false, Some(false)));

        let open_end = Schedule { stop_minute: None, ..s };
        assert_eq!(open_end.transition(false, at(5, 2, 0)), (true, Some(true)));
        assert_eq!(open_end.transition(true, at(5, 2, 0)), (true, None));
        // Leaving the start minute never closes an open-ended run.
        assert_eq!(open_end.transition(true, at(5, 2, 1)), (false, None));
    }

    #[test]
    fn open_ended_catches_up_once_a_day() {
        let s = Schedule { enabled: true, start_minute: 120, stop_minute: None, days: vec![] };
        assert!(!s.due_today(at(5, 1, 59), None, 360));
        assert!(s.due_today(at(5, 2, 0), None, 360));
        // The PC woke at 07:30: still runs.
        assert!(s.due_today(at(5, 7, 30), None, 360));
        assert!(!s.due_today(at(5, 7, 30), Some(at(5, 2, 0).date()), 360));
        // Too long after the start: wait for tomorrow.
        assert!(!s.due_today(at(5, 9, 0), None, 360));
    }
}
