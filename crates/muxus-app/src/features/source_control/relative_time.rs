//! How long ago something was, as `Intl.RelativeTimeFormat(locale, { numeric: 'auto', style:
//! 'short' })` of the Electron app says it (`commitAge` of `client/src/source-control.ts`).
//!
//! `relative_time.json` is taken from that engine (Electron 45: ICU 78.2, CLDR 48) by
//! `hack/relative-time-golden.cjs` for every locale Electron ships, and the script checks
//! each locale against the engine for the ages up to 20000 and for a spread of larger ones:
//! the words before and after the number for each plural category, the ages that have a word
//! of their own ("yesterday"), the category of a count, and how a number is written.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

use super::app_locale::FALLBACK;

/// The units an age is said in, in the order of the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelativeUnit {
    Year,
    Month,
    Week,
    Day,
    Hour,
    Minute,
}

/// CLDR's "other", the category every locale has.
const OTHER: usize = 5;

#[derive(Deserialize)]
struct Data {
    plurals: Vec<Plural>,
    locales: HashMap<String, Language>,
}

/// The plural category (zero, one, two, few, many, other as 0 to 5) of a count: of each
/// count up to 200, of the larger ones by their last two digits, and of the whole millions
/// where a language has a category for them.
#[derive(Deserialize)]
struct Plural {
    small: String,
    modulo: String,
    million: Option<usize>,
}

impl Plural {
    fn category(&self, count: u64) -> usize {
        let digit = |digits: &str, at: u64| {
            digits
                .as_bytes()
                .get(at as usize)
                .map_or(OTHER, |digit| usize::from(digit.saturating_sub(b'0')))
        };
        match self.million {
            _ if count <= 200 => digit(&self.small, count),
            Some(million) if count.is_multiple_of(1_000_000) => million,
            _ => digit(&self.modulo, count % 100),
        }
    }
}

#[derive(Deserialize)]
struct Language {
    plural: usize,
    number: Number,
    units: Vec<Unit>,
}

/// How a unit is said: the words around the number for each category, and the ages that are
/// said otherwise.
type Unit = (Vec<Option<Vec<String>>>, Vec<(u64, String)>);

/// How a language writes a whole number: its ten digits, what stands between the groups,
/// how long the last group and the others are, and from how many digits on a number is
/// grouped at all.
#[derive(Deserialize)]
struct Number {
    digits: String,
    separator: String,
    primary: usize,
    secondary: usize,
    from: usize,
}

impl Number {
    fn write(&self, count: u64) -> String {
        let digits: Vec<char> = self.digits.chars().collect();
        let plain: Vec<char> = count
            .to_string()
            .bytes()
            .map(|digit| {
                let own = digits.get(usize::from(digit - b'0'));
                own.copied().unwrap_or(char::from(digit))
            })
            .collect();
        if self.primary == 0 || self.from == 0 || plain.len() < self.from {
            return plain.into_iter().collect();
        }
        let mut groups = Vec::new();
        let (mut end, mut size) = (plain.len(), self.primary);
        while end > 0 {
            let start = end.saturating_sub(size);
            groups.push(plain[start..end].iter().collect::<String>());
            end = start;
            size = self.secondary.max(1);
        }
        groups.reverse();
        groups.join(&self.separator)
    }
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    serde_json::from_str(include_str!("relative_time.json")).unwrap_or_else(|_| Data {
        plurals: Vec::new(),
        locales: HashMap::new(),
    })
});

/// "`count` units ago" in a locale Electron ships; another locale is read as `en-US`.
pub fn ago(locale: &str, count: u64, unit: RelativeUnit) -> String {
    let data = &*DATA;
    let language = data
        .locales
        .get(locale)
        .or_else(|| data.locales.get(FALLBACK));
    let said = language.and_then(|language| {
        let (patterns, special) = language.units.get(unit as usize)?;
        if let Some((_, said)) = special.iter().find(|(age, _)| *age == count) {
            return Some(said.clone());
        }
        let category = data.plurals.get(language.plural)?.category(count);
        let pattern = patterns
            .get(category)?
            .as_ref()
            .or(patterns.get(OTHER)?.as_ref())?;
        Some(match pattern.as_slice() {
            [before, after] => format!("{before}{}{after}", language.number.write(count)),
            words => words.concat(),
        })
    });
    said.unwrap_or_else(|| count.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::app_locale::LOCALES;
    use super::*;

    const UNITS: [RelativeUnit; 6] = [
        RelativeUnit::Year,
        RelativeUnit::Month,
        RelativeUnit::Week,
        RelativeUnit::Day,
        RelativeUnit::Hour,
        RelativeUnit::Minute,
    ];

    #[derive(Deserialize)]
    struct Golden {
        counts: Vec<Vec<u64>>,
        ages: HashMap<String, Vec<Vec<String>>>,
    }

    #[test]
    fn every_locale_says_an_age_as_the_engine_does() {
        let golden: Golden = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/source-control/relative-time.json"
        )))
        .expect("relative-time.json");
        assert_eq!(golden.ages.len(), LOCALES.len());
        let mut wrong = Vec::new();
        for locale in LOCALES {
            let ages = &golden.ages[locale];
            for (unit, (counts, ages)) in UNITS.iter().zip(golden.counts.iter().zip(ages)) {
                assert_eq!(counts.len(), ages.len());
                for (count, expected) in counts.iter().zip(ages) {
                    let said = ago(locale, *count, *unit);
                    if said != *expected {
                        wrong.push(format!(
                            "{locale} {unit:?} {count}: {said:?}, not {expected:?}"
                        ));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn ages_in_english_and_german() {
        assert_eq!(ago("en-US", 1, RelativeUnit::Day), "yesterday");
        assert_eq!(ago("en-US", 2, RelativeUnit::Hour), "2 hr. ago");
        assert_eq!(ago("en-US", 12_345, RelativeUnit::Year), "12,345 yr. ago");
        assert_eq!(ago("en-GB", 2, RelativeUnit::Hour), "2 hr ago");
        assert_eq!(ago("de", 1, RelativeUnit::Day), "gestern");
        assert_eq!(ago("de", 2, RelativeUnit::Day), "vorgestern");
        assert_eq!(ago("de", 2, RelativeUnit::Hour), "vor 2 Std.");
        assert_eq!(ago("de", 12_345, RelativeUnit::Year), "vor 12.345 Jahren");
        // A locale Electron does not ship is not asked for; it would be said in English.
        assert_eq!(ago("xx", 3, RelativeUnit::Week), "3 wk. ago");
    }
}
