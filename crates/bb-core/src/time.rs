//! Clocks and partial dates (`cross-cutting-contracts.md`, "Time").
//!
//! Application code takes time from an injected [`Clock`] so that tests and
//! the eval harness are deterministic. Real-world event dates can be partial:
//! a `date` plus a [`DatePrecision`].

use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime};

use crate::enums::DatePrecision;

/// Source of "now".
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Current UTC time.
    fn now(&self) -> OffsetDateTime;

    /// Today's UTC date.
    fn today(&self) -> Date {
        self.now().date()
    }
}

/// The wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }
}

/// A clock that only moves when told to (tests, `eval` profile).
#[derive(Debug)]
pub struct FixedClock {
    now: Mutex<OffsetDateTime>,
}

impl FixedClock {
    /// A clock frozen at `at`.
    #[must_use]
    pub fn new(at: OffsetDateTime) -> Self {
        Self {
            now: Mutex::new(at),
        }
    }

    /// Moves the clock forward.
    pub fn advance(&self, by: Duration) {
        if let Ok(mut g) = self.now.lock() {
            *g += by;
        }
    }

    /// Sets the clock.
    pub fn set(&self, at: OffsetDateTime) {
        if let Ok(mut g) = self.now.lock() {
            *g = at;
        }
    }
}

impl Clock for FixedClock {
    fn now(&self) -> OffsetDateTime {
        self.now.lock().map_or(OffsetDateTime::UNIX_EPOCH, |g| *g)
    }
}

/// A real-world date that may be known only to the month or year.
///
/// Stored as `date` + `date_precision`. A year-only date is stored as
/// January 1st of that year; a month-only date as the 1st of the month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialDate {
    /// The stored date (padded with 1s below the precision).
    pub date: Date,
    /// How much of `date` is real.
    pub precision: DatePrecision,
}

impl PartialDate {
    /// A date known to the day.
    #[must_use]
    pub const fn day(date: Date) -> Self {
        Self {
            date,
            precision: DatePrecision::Day,
        }
    }

    /// A date known to the year. Returns `None` for an impossible year.
    #[must_use]
    pub fn year(year: i32) -> Option<Self> {
        Date::from_calendar_date(year, Month::January, 1)
            .ok()
            .map(|date| Self {
                date,
                precision: DatePrecision::Year,
            })
    }

    /// A date known to the month. Returns `None` for an impossible value.
    #[must_use]
    pub fn month(year: i32, month: u8) -> Option<Self> {
        let m = Month::try_from(month).ok()?;
        Date::from_calendar_date(year, m, 1).ok().map(|date| Self {
            date,
            precision: DatePrecision::Month,
        })
    }

    /// The calendar year.
    #[must_use]
    pub const fn year_of(&self) -> i32 {
        self.date.year()
    }

    /// Display form that respects the precision: `2004`, `2004-03`,
    /// `2004-03-17`. Empty for `Unknown`.
    #[must_use]
    pub fn display(&self) -> String {
        match self.precision {
            DatePrecision::Year => format!("{:04}", self.date.year()),
            DatePrecision::Month => {
                format!("{:04}-{:02}", self.date.year(), u8::from(self.date.month()))
            }
            DatePrecision::Day => format!(
                "{:04}-{:02}-{:02}",
                self.date.year(),
                u8::from(self.date.month()),
                self.date.day()
            ),
            DatePrecision::Unknown => String::new(),
        }
    }
}

/// Parses a `HH:MM-HH:MM` window (e.g. the teacher window `01:00-07:00`) into
/// minutes after midnight `(start, end)`. A window may wrap past midnight.
pub fn parse_window(s: &str) -> crate::Result<(u16, u16)> {
    fn hm(part: &str) -> Option<u16> {
        let (h, m) = part.trim().split_once(':')?;
        let h: u16 = h.parse().ok()?;
        let m: u16 = m.parse().ok()?;
        (h < 24 && m < 60).then_some(h * 60 + m)
    }
    let (a, b) = s
        .split_once('-')
        .ok_or_else(|| crate::Error::Invalid(format!("window must be HH:MM-HH:MM: {s}")))?;
    match (hm(a), hm(b)) {
        (Some(a), Some(b)) => Ok((a, b)),
        _ => Err(crate::Error::Invalid(format!(
            "window must be HH:MM-HH:MM: {s}"
        ))),
    }
}

/// Whether `now` (UTC offset already applied by the caller) falls inside a
/// window from [`parse_window`].
#[must_use]
pub fn in_window(window: (u16, u16), now: OffsetDateTime) -> bool {
    let minute = u16::from(now.hour()) * 60 + u16::from(now.minute());
    let (start, end) = window;
    if start <= end {
        minute >= start && minute < end
    } else {
        minute >= start || minute < end
    }
}

/// RFC 3339 formatting used in logs, stamps and API bodies.
#[must_use]
pub fn rfc3339(t: OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| t.unix_timestamp().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn fixed_clock_moves_only_when_told() {
        let c = FixedClock::new(datetime!(2026-12-01 00:00 UTC));
        assert_eq!(c.now(), datetime!(2026-12-01 00:00 UTC));
        c.advance(Duration::from_secs(3600));
        assert_eq!(c.now(), datetime!(2026-12-01 01:00 UTC));
    }

    #[test]
    fn partial_date_display() {
        assert_eq!(PartialDate::year(2004).unwrap().display(), "2004");
        assert_eq!(PartialDate::month(2004, 3).unwrap().display(), "2004-03");
        assert!(PartialDate::month(2004, 13).is_none());
    }

    #[test]
    fn windows_wrap_midnight() {
        let w = parse_window("23:00-02:00").unwrap();
        assert!(in_window(w, datetime!(2026-12-01 23:30 UTC)));
        assert!(in_window(w, datetime!(2026-12-01 01:59 UTC)));
        assert!(!in_window(w, datetime!(2026-12-01 02:00 UTC)));
        let w = parse_window("01:00-07:00").unwrap();
        assert!(in_window(w, datetime!(2026-12-01 01:00 UTC)));
        assert!(!in_window(w, datetime!(2026-12-01 07:00 UTC)));
        assert!(parse_window("nope").is_err());
    }
}
