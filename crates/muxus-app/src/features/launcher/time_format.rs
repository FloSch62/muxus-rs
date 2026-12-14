//! Locale date and time labels (`client/src/time-format.ts` and the history
//! dialog's `formatDate`).
//!
//! The TypeScript formats with `Intl.DateTimeFormat` for the user's locale.
//! The short date and medium time (the history dialog, compare sources) follow the
//! UI locale; the other labels are the en-US forms Chromium produces (the
//! documentation screenshots' locale).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};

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

/// `dateStyle: 'short', timeStyle: 'medium'` of one locale: its CLDR pattern (as ICU
/// renders it in Chromium) and its AM/PM markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShortMediumFormat {
    pattern: &'static str,
    meridiem: [&'static str; 2],
}

const H24: [&str; 2] = ["", ""];
const AM_PM: [&str; 2] = ["AM", "PM"];
const LOWER_AM_PM: [&str; 2] = ["am", "pm"];
const DOTTED_AM_PM: [&str; 2] = ["a.m.", "p.m."];

/// The form for a BCP 47 tag (`pt-BR`, `en_GB`): the language and region's own, else the
/// language's default region's, else en-US. Locales whose markers depend on the time of
/// day (Traditional Chinese, Korean) are not listed and get the en-US form.
fn short_medium_format(tag: &str) -> ShortMediumFormat {
    let tag = tag.replace('_', "-").to_ascii_lowercase();
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or_default();
    let region = parts.find(|part| part.len() == 2).unwrap_or_default();
    let (pattern, meridiem) = match (language, region) {
        ("en", "gb" | "ie") => ("dd/MM/y, HH:mm:ss", H24),
        ("en", "au" | "sg") => ("d/M/yy, h:mm:ss a", LOWER_AM_PM),
        ("en", "nz") => ("dd/MM/y, h:mm:ss a", LOWER_AM_PM),
        ("en", "in") => ("dd/MM/yy, h:mm:ss a", AM_PM),
        ("en", "za") => ("y/MM/dd, HH:mm:ss", H24),
        ("en", "ca") => ("y-MM-dd, h:mm:ss a", DOTTED_AM_PM),
        ("fr", "ca") => ("y-MM-dd HH 'h' mm 'min' ss 's'", H24),
        ("pt", "pt") => ("dd/MM/yy, HH:mm:ss", H24),
        ("pt", _) => ("dd/MM/y, HH:mm:ss", H24),
        ("es", "mx") => ("dd/MM/yy, h:mm:ss a", DOTTED_AM_PM),
        ("es", _) => ("d/M/yy, H:mm:ss", H24),
        ("fr", _) => ("dd/MM/y HH:mm:ss", H24),
        ("it" | "gl", _) => ("dd/MM/yy, HH:mm:ss", H24),
        ("el", _) => ("d/M/yy, h:mm:ss a", ["π.μ.", "μ.μ."]),
        ("vi", _) => ("HH:mm:ss d/M/yy", H24),
        ("id", _) => ("d/M/yy, HH.mm.ss", H24),
        ("ca", _) => ("d/M/yy H:mm:ss", H24),
        ("nl", _) => ("dd-MM-y, HH:mm:ss", H24),
        ("sv" | "lt", _) => ("y-MM-dd HH:mm:ss", H24),
        ("de", _) => ("dd.MM.yy, HH:mm:ss", H24),
        ("ru" | "nb" | "no" | "ro", _) => ("dd.MM.y, HH:mm:ss", H24),
        ("pl", _) => ("d.MM.y, HH:mm:ss", H24),
        ("tr", _) => ("d.MM.y HH:mm:ss", H24),
        ("fi", _) => ("d.M.y 'klo' H.mm.ss", H24),
        ("da", _) => ("dd.MM.y, HH.mm.ss", H24),
        ("cs", _) => ("dd.MM.yy H:mm:ss", H24),
        ("uk", _) => ("dd.MM.yy, HH:mm:ss", H24),
        ("ja", _) => ("y/MM/dd H:mm:ss", H24),
        ("zh", "" | "cn" | "sg") => ("y/M/d HH:mm:ss", H24),
        _ => ("M/d/yy, h:mm:ss a", AM_PM),
    };
    ShortMediumFormat { pattern, meridiem }
}

/// The form of the system's preferred language, which Chromium's `Intl` uses
/// (the locale `DateMask::system` reads too).
fn system_short_medium_format() -> ShortMediumFormat {
    static FORMAT: OnceLock<ShortMediumFormat> = OnceLock::new();
    *FORMAT.get_or_init(|| short_medium_format(&sys_locale::get_locale().unwrap_or_default()))
}

/// Renders the subset of CLDR date patterns [`short_medium_format`] uses: `y`, `yy`, `M`,
/// `MM`, `d`, `dd`, `H`, `HH`, `h`, `mm`, `ss`, `a` and `'quoted'` text.
fn format_pattern<Tz: TimeZone>(at: &DateTime<Tz>, format: ShortMediumFormat) -> String {
    let mut out = String::new();
    let mut chars = format.pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            out.extend(chars.by_ref().take_while(|&c| c != '\''));
            continue;
        }
        let mut width = 1;
        while chars.next_if_eq(&c).is_some() {
            width += 1;
        }
        let number = |value: u32| {
            if width == 2 {
                format!("{value:02}")
            } else {
                value.to_string()
            }
        };
        match c {
            'y' if width == 2 => out.push_str(&format!("{:02}", at.year().rem_euclid(100))),
            'y' => out.push_str(&at.year().to_string()),
            'M' => out.push_str(&number(at.month())),
            'd' => out.push_str(&number(at.day())),
            'H' => out.push_str(&number(at.hour())),
            'h' => out.push_str(&number(at.hour12().1)),
            'm' => out.push_str(&number(at.minute())),
            's' => out.push_str(&number(at.second())),
            'a' => out.push_str(format.meridiem[usize::from(at.hour12().0)]),
            literal => out.extend(std::iter::repeat_n(literal, width)),
        }
    }
    out
}

/// `dateStyle: 'short', timeStyle: 'medium'` in the UI locale.
pub fn short_date_medium_time<Tz: TimeZone>(at: &DateTime<Tz>) -> String {
    format_pattern(at, system_short_medium_format())
}

/// The history dialog's `formatDate`: short date and medium time in the UI
/// locale; a value that does not parse is shown as it is.
pub fn format_history_date(value: &str) -> String {
    parse(value)
        .map(|at| short_date_medium_time(&at))
        .unwrap_or_else(|| value.to_owned())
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
    fn formats_history_dates_in_the_locale_short_and_medium_forms() {
        let cases = [
            ("en-US", "7/25/26, 8:54:05 PM", "1/2/05, 9:03:04 AM"),
            ("en", "7/25/26, 8:54:05 PM", "1/2/05, 9:03:04 AM"),
            ("zz", "7/25/26, 8:54:05 PM", "1/2/05, 9:03:04 AM"),
            ("en-GB", "25/07/2026, 20:54:05", "02/01/2005, 09:03:04"),
            ("en_AU", "25/7/26, 8:54:05 pm", "2/1/05, 9:03:04 am"),
            (
                "en-CA",
                "2026-07-25, 8:54:05 p.m.",
                "2005-01-02, 9:03:04 a.m.",
            ),
            (
                "fr-CA",
                "2026-07-25 20 h 54 min 05 s",
                "2005-01-02 09 h 03 min 04 s",
            ),
            ("pt-BR", "25/07/2026, 20:54:05", "02/01/2005, 09:03:04"),
            ("pt", "25/07/2026, 20:54:05", "02/01/2005, 09:03:04"),
            ("pt-PT", "25/07/26, 20:54:05", "02/01/05, 09:03:04"),
            ("es-ES", "25/7/26, 20:54:05", "2/1/05, 9:03:04"),
            ("el-GR", "25/7/26, 8:54:05 μ.μ.", "2/1/05, 9:03:04 π.μ."),
            ("vi-VN", "20:54:05 25/7/26", "09:03:04 2/1/05"),
            ("de-DE", "25.07.26, 20:54:05", "02.01.05, 09:03:04"),
            ("pl-PL", "25.07.2026, 20:54:05", "2.01.2005, 09:03:04"),
            ("fi-FI", "25.7.2026 klo 20.54.05", "2.1.2005 klo 9.03.04"),
            ("ja-JP", "2026/07/25 20:54:05", "2005/01/02 9:03:04"),
            ("zh-CN", "2026/7/25 20:54:05", "2005/1/2 09:03:04"),
        ];
        for (tag, evening, morning) in cases {
            let format = short_medium_format(tag);
            assert_eq!(
                format_pattern(&at("2026-07-25T20:54:05+00:00"), format),
                evening,
                "{tag}"
            );
            assert_eq!(
                format_pattern(&at("2005-01-02T09:03:04+00:00"), format),
                morning,
                "{tag}"
            );
        }
        assert_eq!(
            format_pattern(
                &at("2026-12-31T00:05:09+00:00"),
                short_medium_format("en-US")
            ),
            "12/31/26, 12:05:09 AM"
        );
        assert_eq!(
            format_pattern(
                &at("2026-12-31T00:05:09+00:00"),
                short_medium_format("es-ES")
            ),
            "31/12/26, 0:05:09"
        );
    }

    #[test]
    fn keeps_values_that_do_not_parse() {
        assert_eq!(format_history_date("yesterday"), "yesterday");
        assert_eq!(format_timestamp("yesterday"), "Invalid Date");
    }
}
