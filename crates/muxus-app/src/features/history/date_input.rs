//! The mask of Chromium's `<input type="date">`, which follows the UI locale: the locale's
//! short date pattern with two-digit day and month and a four-digit year (`mm/dd/yyyy` in
//! en-US, `dd/mm/aaaa` in pt-BR, `TT.MM.JJJJ` in German).

use std::sync::OnceLock;

use chrono::NaiveDate;
use muxus_core::js::js_trim;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Day,
    Month,
    Year,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateMask {
    order: [Field; 3],
    separator: &'static str,
    /// Chromium's localized placeholders for the day, month and year fields.
    letters: [&'static str; 3],
}

const DMY: [Field; 3] = [Field::Day, Field::Month, Field::Year];
const MDY: [Field; 3] = [Field::Month, Field::Day, Field::Year];
const YMD: [Field; 3] = [Field::Year, Field::Month, Field::Day];

impl DateMask {
    /// The mask for a BCP 47 tag (`pt-BR`, `en_GB`): the field order and separator of its
    /// CLDR short date pattern. A locale not listed gets the en-US form.
    pub fn for_locale(tag: &str) -> Self {
        let tag = tag.replace('_', "-").to_ascii_lowercase();
        let mut parts = tag.split('-');
        let language = parts.next().unwrap_or_default();
        let region = parts.find(|part| part.len() == 2).unwrap_or_default();
        let (order, separator) = match (language, region) {
            ("en", "za") => (YMD, "/"),
            ("en", "gb" | "au" | "nz" | "ie" | "in" | "sg") => (DMY, "/"),
            ("en" | "fr", "ca") | ("sv" | "lt", _) => (YMD, "-"),
            ("en", _) => (MDY, "/"),
            ("pt" | "es" | "fr" | "it" | "el" | "vi" | "id" | "ca" | "gl", _) => (DMY, "/"),
            ("nl", _) => (DMY, "-"),
            ("de" | "ru" | "pl" | "tr" | "fi" | "nb" | "no" | "da" | "cs" | "uk" | "ro", _) => {
                (DMY, ".")
            }
            ("ja" | "zh", _) => (YMD, "/"),
            _ => (MDY, "/"),
        };
        let letters = match language {
            "pt" | "es" | "ca" | "gl" => ["dd", "mm", "aaaa"],
            "fr" => ["jj", "mm", "aaaa"],
            "it" => ["gg", "mm", "aaaa"],
            "de" => ["TT", "MM", "JJJJ"],
            "nl" => ["dd", "mm", "jjjj"],
            _ => ["dd", "mm", "yyyy"],
        };
        Self {
            order,
            separator,
            letters,
        }
    }

    /// The mask of the system's preferred language, which Chromium uses for its UI.
    pub fn system() -> &'static Self {
        static MASK: OnceLock<DateMask> = OnceLock::new();
        MASK.get_or_init(|| Self::for_locale(&sys_locale::get_locale().unwrap_or_default()))
    }

    fn join(&self, field: impl Fn(Field) -> String) -> String {
        self.order
            .iter()
            .map(|&f| field(f))
            .collect::<Vec<_>>()
            .join(self.separator)
    }

    pub fn placeholder(&self) -> String {
        self.join(|field| {
            let [day, month, year] = self.letters;
            match field {
                Field::Day => day,
                Field::Month => month,
                Field::Year => year,
            }
            .to_owned()
        })
    }

    fn chrono_format(&self) -> String {
        self.join(|field| {
            match field {
                Field::Day => "%d",
                Field::Month => "%m",
                Field::Year => "%Y",
            }
            .to_owned()
        })
    }

    /// Read what was typed (in the mask's order, or `yyyy-mm-dd`) as the `yyyy-mm-dd` value
    /// a date input holds; anything else is no date.
    pub fn parse(&self, text: &str) -> String {
        let text = js_trim(text);
        if text.is_empty() {
            return String::new();
        }
        [self.chrono_format().as_str(), "%Y-%m-%d"]
            .iter()
            .find_map(|format| NaiveDate::parse_from_str(text, format).ok())
            .map(|date| date.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_locale_short_date_pattern() {
        assert_eq!(DateMask::for_locale("en-US").placeholder(), "mm/dd/yyyy");
        assert_eq!(DateMask::for_locale("en").placeholder(), "mm/dd/yyyy");
        assert_eq!(DateMask::for_locale("en-GB").placeholder(), "dd/mm/yyyy");
        assert_eq!(DateMask::for_locale("pt_BR").placeholder(), "dd/mm/aaaa");
        assert_eq!(DateMask::for_locale("de-DE").placeholder(), "TT.MM.JJJJ");
        assert_eq!(DateMask::for_locale("fr-CA").placeholder(), "aaaa-mm-jj");
        assert_eq!(DateMask::for_locale("ja-JP").placeholder(), "yyyy/mm/dd");
        assert_eq!(DateMask::for_locale("zz").placeholder(), "mm/dd/yyyy");
    }

    #[test]
    fn reads_typed_dates_in_the_mask_order() {
        let us = DateMask::for_locale("en-US");
        assert_eq!(us.parse("07/25/2026"), "2026-07-25");
        assert_eq!(us.parse("2026-07-25"), "2026-07-25");
        assert_eq!(us.parse("07/25"), "");
        let br = DateMask::for_locale("pt-BR");
        assert_eq!(br.parse(" 25/07/2026 "), "2026-07-25");
        assert_eq!(br.parse("07/25/2026"), "");
    }
}
