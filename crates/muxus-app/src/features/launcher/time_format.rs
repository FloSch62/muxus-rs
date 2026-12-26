//! Locale date and time labels (`client/src/time-format.ts` and the history
//! dialog's `formatDate`).
//!
//! The TypeScript formats with `Intl.DateTimeFormat` for the user's locale.
//! These are the en-US forms Chromium produces (the documentation
//! screenshots' locale); other locales are not reproduced yet.

use std::cell::RefCell;
use std::collections::HashMap;

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Timelike};

use crate::hosts::managed::ManagedHost;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// ICU 72 puts U+202F (narrow no-break space) before AM/PM, but V8 keeps a
/// plain space there for web compatibility, and so does the client.
const MERIDIEM_SPACE: char = ' ';

/// Each distinct timestamp is rendered once: lists that show them re-render
/// on every keystroke, selection and refetch.
const CACHE_LIMIT: usize = 500;

thread_local! {
    static TIMESTAMP_LABELS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

fn clock(hour: u32, minute: u32, second: Option<u32>) -> String {
    let (h, meridiem) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    match second {
        Some(second) => format!("{h}:{minute:02}:{second:02}{MERIDIEM_SPACE}{meridiem}"),
        None => format!("{h}:{minute:02}{MERIDIEM_SPACE}{meridiem}"),
    }
}

/// `dateStyle: 'medium', timeStyle: 'short'`: `Jul 25, 2026, 8:20 PM`.
pub fn medium_date_short_time<Tz: TimeZone>(at: &DateTime<Tz>) -> String {
    format!(
        "{} {}, {}, {}",
        MONTHS[at.month0() as usize],
        at.day(),
        at.year(),
        clock(at.hour(), at.minute(), None)
    )
}

/// `dateStyle: 'short', timeStyle: 'medium'`: `7/25/26, 8:54:05 PM`.
pub fn short_date_medium_time<Tz: TimeZone>(at: &DateTime<Tz>) -> String {
    format!(
        "{}/{}/{:02}, {}",
        at.month(),
        at.day(),
        at.year().rem_euclid(100),
        clock(at.hour(), at.minute(), Some(at.second()))
    )
}

fn parse(value: &str) -> Option<DateTime<Local>> {
    muxus_core::js::parse_timestamp(value).map(|at| at.with_timezone(&Local))
}

/// `formatTimestamp`: the local date and time of an ISO timestamp, medium
/// date and short time. An unparsable value renders as `Invalid Date`, as
/// `Intl` does for `new Date('garbage')`.
pub fn format_timestamp(value: &str) -> String {
    if let Some(label) = TIMESTAMP_LABELS.with(|cache| cache.borrow().get(value).cloned()) {
        return label;
    }
    let label = parse(value)
        .map(|at| medium_date_short_time(&at))
        .unwrap_or_else(|| "Invalid Date".to_owned());
    TIMESTAMP_LABELS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(value.to_owned(), label.clone());
    });
    label
}

/// The history dialog's `formatDate`: short date and medium time; a value
/// that does not parse is shown as it is.
pub fn format_history_date(value: &str) -> String {
    parse(value)
        .map(|at| short_date_medium_time(&at))
        .unwrap_or_else(|| value.to_owned())
}

/// When the host was last connected, in epoch milliseconds (`lastConnectedTime` of
/// `hosts-table.ts`).
pub fn last_connected_time(host: &ManagedHost) -> Option<i64> {
    let at = host.metadata()?.last_connected_at.as_deref()?;
    muxus_core::js::parse_timestamp(at).map(|time| time.timestamp_millis())
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The calendar day a moment falls on in `zone`; none for a moment no calendar reaches.
fn day_of<Tz: TimeZone>(time: i64, zone: &Tz) -> Option<NaiveDate> {
    zone.timestamp_millis_opt(time)
        .single()
        .map(|at| at.date_naive())
}

/// Whole calendar days between two moments by the calendar of `zone`
/// (`calendarDaysBetween`). Each moment is read with the offset the zone had then, so a
/// change of the clocks between the two neither adds nor loses a day.
fn calendar_days_between_in<Tz: TimeZone>(earlier: i64, later: i64, zone: &Tz) -> i64 {
    match (day_of(earlier, zone), day_of(later, zone)) {
        (Some(earlier), Some(later)) => (later - earlier).num_days(),
        _ => later.div_euclid(DAY_MS) - earlier.div_euclid(DAY_MS),
    }
}

/// `formatLastUsed`: "Today", "Yesterday", "5 days ago", "3 weeks ago", "2 months ago",
/// "Never", by the calendar of this computer.
pub fn format_last_used(time: Option<i64>, now: i64) -> String {
    format_last_used_in(time, now, &Local)
}

/// [`format_last_used`] by the calendar of `zone`.
pub fn format_last_used_in<Tz: TimeZone>(time: Option<i64>, now: i64, zone: &Tz) -> String {
    let Some(time) = time else {
        return "Never".into();
    };
    let days = calendar_days_between_in(time, now, zone).max(0);
    if days == 0 {
        return "Today".into();
    }
    if days == 1 {
        return "Yesterday".into();
    }
    if days < 14 {
        return format!("{days} days ago");
    }
    if days < 60 {
        return format!("{} weeks ago", days / 7);
    }
    if days < 365 {
        return format!("{} months ago", days / 30);
    }
    let years = days / 365;
    if years == 1 {
        "A year ago".into()
    } else {
        format!("{years} years ago")
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    fn at(value: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(value).unwrap()
    }

    #[test]
    fn formats_medium_dates_with_short_times() {
        assert_eq!(
            medium_date_short_time(&at("2026-07-25T20:20:00+00:00")),
            "Jul 25, 2026, 8:20\u{20}PM"
        );
        assert_eq!(
            medium_date_short_time(&at("2026-08-03T00:05:59+00:00")),
            "Aug 3, 2026, 12:05\u{20}AM"
        );
        assert_eq!(
            medium_date_short_time(&at("2026-12-31T12:00:00+00:00")),
            "Dec 31, 2026, 12:00\u{20}PM"
        );
    }

    #[test]
    fn formats_short_dates_with_medium_times() {
        assert_eq!(
            short_date_medium_time(&at("2026-07-25T20:54:05+00:00")),
            "7/25/26, 8:54:05\u{20}PM"
        );
        assert_eq!(
            short_date_medium_time(&at("2005-01-02T09:03:04+00:00")),
            "1/2/05, 9:03:04\u{20}AM"
        );
    }

    #[test]
    fn says_when_a_host_was_last_used_by_the_calendar() {
        let zone = FixedOffset::east_opt(2 * 3600).unwrap();
        let ms = |value: &str| at(value).timestamp_millis();
        let now = ms("2026-12-22T10:00:00+02:00");
        let used = |value: &str| format_last_used_in(Some(ms(value)), now, &zone);
        assert_eq!(format_last_used_in(None, now, &zone), "Never");
        assert_eq!(used("2026-12-22T00:10:00+02:00"), "Today");
        // Ten hours and a few minutes ago, but the day before.
        assert_eq!(used("2026-12-21T23:50:00+02:00"), "Yesterday");
        assert_eq!(used("2026-12-17T10:00:00+02:00"), "5 days ago");
        assert_eq!(used("2026-12-01T10:00:00+02:00"), "3 weeks ago");
        assert_eq!(used("2026-10-10T10:00:00+02:00"), "2 months ago");
        assert_eq!(used("2025-12-01T10:00:00+02:00"), "A year ago");
        assert_eq!(used("2023-12-01T10:00:00+02:00"), "3 years ago");
        // A clock that ran ahead does not make a host used tomorrow.
        assert_eq!(used("2026-12-23T10:00:00+02:00"), "Today");
    }

    #[test]
    fn keeps_values_that_do_not_parse() {
        assert_eq!(format_history_date("yesterday"), "yesterday");
        assert_eq!(format_timestamp("yesterday"), "Invalid Date");
    }
}
