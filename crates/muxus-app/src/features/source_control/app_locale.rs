//! The locale a page of the Electron app formats in. `Intl.*(undefined, …)` takes Chromium's
//! application locale, which Chromium picks for the languages of the system among the locales
//! it ships: `GetApplicationLocaleInternalNonMac` and `CheckAndResolveLocale` of
//! `ui/base/l10n/l10n_util.cc`, `LanguageTagMatcher` of `base/i18n/language_tag_matcher.cc`
//! and `ConvertLegacyCodeToBcp47IfNecessary` of `base/i18n/internal/legacy_icu_converter.cc`,
//! as they are in Chromium 156 (Electron 45). Chromium asks ICU4X how a locale falls back, and
//! so does this.
//!
//! On Linux the languages are those of `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` and `LANG`, as
//! Chromium reads them; `tests/fixtures/source-control/application-locales.json` holds what
//! Electron answers for every locale glibc knows. On Windows and macOS they are the
//! languages the user prefers, in their order, matched the same way.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{LazyLock, OnceLock};

use icu_locale::fallback::{LocaleFallbackConfig, LocaleFallbackPriority};
use icu_locale::{DataLocale, Locale, LocaleCanonicalizer, LocaleFallbacker};

/// The locales Electron ships (its `locales` folder): what a page can format in.
pub const LOCALES: [&str; 55] = [
    "af", "am", "ar", "bg", "bn", "ca", "cs", "da", "de", "el", "en-GB", "en-US", "es", "es-419",
    "et", "fa", "fi", "fil", "fr", "gu", "he", "hi", "hr", "hu", "id", "it", "ja", "kn", "ko",
    "lt", "lv", "ml", "mr", "ms", "nb", "nl", "pl", "pt-BR", "pt-PT", "ro", "ru", "sk", "sl", "sr",
    "sv", "sw", "ta", "te", "th", "tr", "uk", "ur", "vi", "zh-CN", "zh-TW",
];

/// The locale of a system on which nothing else is found.
pub const FALLBACK: &str = "en-US";

/// The keys of ICU's old `@key=value` endings and the ones BCP 47 has for them.
const KEYS: [(&str, &str); 17] = [
    ("calendar", "ca"),
    ("colalternate", "ka"),
    ("colbackwards", "kb"),
    ("colcasefirst", "kf"),
    ("colcaselevel", "kc"),
    ("colhiraganaquaternary", "kh"),
    ("collation", "co"),
    ("colnormalization", "kk"),
    ("colnumeric", "kn"),
    ("colreorder", "kr"),
    ("colstrength", "ks"),
    ("currency", "cu"),
    ("hours", "hc"),
    ("measure", "ms"),
    ("numbers", "nu"),
    ("timezone", "tz"),
    ("variabletop", "vt"),
];

/// The values of those endings that are written otherwise in BCP 47, as `key:value`.
const VALUES: [(&str, &str); 47] = [
    ("calendar:ethiopic-amete-alem", "ethioaa"),
    ("calendar:gregorian", "gregory"),
    ("colalternate:non-ignorable", "noignore"),
    ("colbackwards:no", "false"),
    ("colbackwards:yes", "true"),
    ("colcasefirst:no", "false"),
    ("colcaselevel:no", "false"),
    ("colcaselevel:yes", "true"),
    ("colhiraganaquaternary:no", "false"),
    ("colhiraganaquaternary:yes", "true"),
    ("collation:dictionary", "dict"),
    ("collation:gb2312han", "gb2312"),
    ("collation:phonebook", "phonebk"),
    ("collation:traditional", "trad"),
    ("colnormalization:no", "false"),
    ("colnormalization:yes", "true"),
    ("colnumeric:no", "false"),
    ("colnumeric:yes", "true"),
    ("colstrength:identical", "identic"),
    ("colstrength:primary", "level1"),
    ("colstrength:quaternary", "level4"),
    ("colstrength:secondary", "level2"),
    ("colstrength:tertiary", "level3"),
    ("measure:imperial", "uksystem"),
    ("numbers:traditional", "traditio"),
    ("timezone:aqams", "aqmcm"),
    ("timezone:aukns", "auhba"),
    ("timezone:caffs", "cawnp"),
    ("timezone:camtr", "cator"),
    ("timezone:canpg", "cator"),
    ("timezone:capnt", "caiql"),
    ("timezone:cathu", "cator"),
    ("timezone:cayzf", "caedm"),
    ("timezone:cnckg", "cnsha"),
    ("timezone:cnhrb", "cnsha"),
    ("timezone:cnkhg", "cnurc"),
    ("timezone:cst6cdt", "uschi"),
    ("timezone:est5edt", "usnyc"),
    ("timezone:gaza", "gazastrp"),
    ("timezone:mncoq", "mnuln"),
    ("timezone:mst7mdt", "usden"),
    ("timezone:mxstis", "mxtij"),
    ("timezone:pst8pdt", "uslax"),
    ("timezone:uaozh", "uaiev"),
    ("timezone:uauzh", "uaiev"),
    ("timezone:umjon", "ushnl"),
    ("timezone:usnavajo", "usden"),
];

/// One `key=value` or word of an old ending, as BCP 47 writes it.
fn extension(old: &str) -> String {
    let Some((key, value)) = old.split_once('=') else {
        if old == "valencia" {
            return "va-valencia".into();
        }
        let key = KEYS.iter().find(|(from, _)| *from == old);
        return key.map_or(old, |(_, to)| to).to_owned();
    };
    let lower = key.to_ascii_lowercase();
    let new_key = KEYS.iter().find(|(from, _)| *from == lower);
    let both = format!("{lower}:{value}");
    let new_value = VALUES.iter().find(|(from, _)| *from == both);
    format!(
        "{}-{}",
        new_key.map_or(key, |(_, to)| to),
        new_value.map_or(value, |(_, to)| to)
    )
}

/// A locale as POSIX or ICU write it (`de_DE.UTF-8@euro`) in the form of BCP 47; the character
/// set is left out.
fn bcp47(code: &str) -> Cow<'_, str> {
    let (dot, at) = (code.find('.'), code.find('@'));
    if dot.is_none() && at.is_none() && !code.contains('_') {
        return Cow::Borrowed(code);
    }
    let end = dot.unwrap_or(code.len()).min(at.unwrap_or(code.len()));
    let mut tag = code[..end].replace('_', "-");
    if let Some(at) = at {
        let endings = &code[at + 1..];
        if !endings.is_empty() {
            tag.push_str("-u");
            for old in endings.split([';', ',']).filter(|old| !old.is_empty()) {
                tag.push('-');
                tag.push_str(&extension(old));
            }
        }
    }
    Cow::Owned(tag)
}

/// The language tag a name of a locale stands for, with outdated subtags replaced
/// (`GetLanguageTagFromString`).
fn parse(name: &str) -> Option<Locale> {
    if name.len() < 2 {
        return None;
    }
    let name = match name {
        _ if cfg!(windows) && name.eq_ignore_ascii_case("zh-chs") => "zh-CN",
        _ if cfg!(windows) && name.eq_ignore_ascii_case("zh-cht") => "zh-TW",
        _ => name,
    };
    let tag = bcp47(name);
    if tag
        .get(..2)
        .is_some_and(|start| start.eq_ignore_ascii_case("x-"))
    {
        return None;
    }
    let mut locale = Locale::try_from_str(&tag).ok()?;
    // Serbo-Croatian is kept as it is written.
    let language = tag.split('-').next().unwrap_or_default();
    if !language.eq_ignore_ascii_case("sh") {
        LocaleCanonicalizer::new_extended().canonicalize(&mut locale);
    }
    Some(locale)
}

/// What a locale falls back to, nearest first, without itself and without the root
/// (`GetFallbackLocales`).
fn fallbacks(locale: &Locale) -> Vec<String> {
    let mut config = LocaleFallbackConfig::default();
    config.priority = LocaleFallbackPriority::Language;
    let fallbacker = LocaleFallbacker::new().for_config(config);
    let mut steps = fallbacker.fallback_for(DataLocale::from(locale));
    let own = locale.to_string();
    // A script that is written out and is not the one its region implies stays through the
    // steps of its language: Chromium's ICU4X does not take it off once the region is gone,
    // the one linked here does.
    let (language, script) = (steps.get().language, steps.get().script);
    let mut found = Vec::new();
    let mut first = true;
    while !steps.get().is_unknown() {
        let mut step = steps.get().clone();
        if !first && step.language == language && step.script.is_none() {
            step.script = script;
        }
        let tag = step.into_locale().to_string();
        if !(first && tag == own) && found.last() != Some(&tag) {
            found.push(tag);
        }
        first = false;
        steps.step();
    }
    // Haitian Creole falls back to the French of Haiti in Chromium's data.
    if found.last().map_or(own.as_str(), String::as_str) == "ht" {
        found.extend(["fr-HT".to_owned(), "fr".to_owned()]);
    }
    found
}

/// How strongly a locale stands for a more special one below it: the lower, the rather.
fn weight(from: &str, to: &str) -> f32 {
    match (from, to) {
        ("es-419", "es-MX")
        | ("en-001", "en-GB")
        | ("en", "en-US")
        | ("es", "es-419")
        | ("pt", "pt-BR")
        | ("zh", "zh-CN")
        | ("zh-Hant", "zh-TW") => 0.8,
        ("en-001", "en-US") | ("en", "en-GB") => 0.9,
        _ => 1.0,
    }
}

/// The shipped locale nearest to each locale that one of them falls back to, and to the few
/// Chromium names itself (`LanguageTagPreferenceGraph`).
struct Matcher {
    closest: HashMap<String, &'static str>,
}

#[derive(Default)]
struct Graph {
    below: HashMap<String, Vec<String>>,
    distance: HashMap<String, f32>,
    closest: HashMap<String, &'static str>,
}

impl Graph {
    fn edge(&mut self, from: &str, to: &str) {
        self.below.entry(from.into()).or_default().push(to.into());
        self.distance.entry(from.into()).or_insert(f32::MAX);
    }

    /// The nearest shipped locale below a locale and how far it is.
    fn nearest(&mut self, tag: &str) -> Option<(f32, &'static str)> {
        if let (Some(distance), Some(closest)) = (self.distance.get(tag), self.closest.get(tag)) {
            return Some((*distance, closest));
        }
        let mut best: Option<(f32, &'static str)> = None;
        for next in self.below.get(tag).cloned().unwrap_or_default() {
            let Some((distance, closest)) = self.nearest(&next) else {
                continue;
            };
            let distance = distance + weight(tag, &next);
            if best.is_none_or(|(least, _)| distance < least) {
                best = Some((distance, closest));
            }
        }
        if let Some((distance, closest)) = best {
            self.distance.insert(tag.into(), distance);
            self.closest.insert(tag.into(), closest);
        }
        best
    }
}

impl Matcher {
    fn new() -> Self {
        let mut graph = Graph::default();
        for shipped in LOCALES {
            let mut previous = shipped.to_owned();
            let steps = Locale::try_from_str(shipped).map(|locale| fallbacks(&locale));
            for step in steps.unwrap_or_default() {
                graph.edge(&step, &previous);
                previous = step;
            }
            graph.distance.insert(shipped.into(), 0.);
            graph.closest.insert(shipped.into(), shipped);
        }
        // The English of Liberia and of the Philippines is the American one, Canada's the
        // British one, and English without a country can be the British one.
        graph.edge("en-PH", "en-US");
        graph.edge("en-LR", "en-US");
        graph.edge("en-CA", "en-GB");
        graph.edge("en", "en-GB");
        let mut tags: Vec<String> = graph.distance.keys().cloned().collect();
        tags.sort();
        for tag in tags {
            graph.nearest(&tag);
        }
        Self {
            closest: graph.closest,
        }
    }

    /// The shipped locale for a locale: its own nearest one, or that of the first locale it
    /// falls back to that has one.
    fn matched(&self, locale: &Locale) -> Option<&'static str> {
        if let Some(closest) = self.closest.get(&locale.to_string()) {
            return Some(closest);
        }
        fallbacks(locale)
            .iter()
            .find_map(|step| self.closest.get(step).copied())
    }
}

/// The locale Chromium takes for the languages of a system, the most wanted first.
pub fn application_locale<S: AsRef<str>>(languages: impl IntoIterator<Item = S>) -> &'static str {
    static MATCHER: LazyLock<Matcher> = LazyLock::new(Matcher::new);
    languages
        .into_iter()
        .filter_map(|language| parse(language.as_ref()))
        .find_map(|locale| MATCHER.matched(&locale))
        .unwrap_or(FALLBACK)
}

/// The languages POSIX variables ask for, in Chromium's order: each of `LANGUAGE`, `LC_ALL`,
/// `LC_MESSAGES` and `LANG` that is set, a list split at its colons.
pub fn posix_languages(variable: impl Fn(&str) -> Option<String>) -> Vec<String> {
    ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(variable)
        .flat_map(|value| {
            value
                .split(':')
                .map(|language| language.trim().to_owned())
                .filter(|language| !language.is_empty())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The languages of this system, the most wanted first.
fn system_languages() -> Vec<String> {
    if cfg!(any(windows, target_os = "macos")) {
        sys_locale::get_locales().collect()
    } else {
        posix_languages(|name| std::env::var(name).ok())
    }
}

/// The locale the Electron app formats in on this system. It is found once: Chromium picks
/// its locale when it starts.
pub fn system() -> &'static str {
    static LOCALE: OnceLock<&'static str> = OnceLock::new();
    LOCALE.get_or_init(|| application_locale(system_languages()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_locale_of_a_system_is_the_one_electron_takes() {
        let probes: Vec<(HashMap<String, String>, String)> =
            serde_json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/source-control/application-locales.json"
            )))
            .expect("application-locales.json");
        assert!(probes.len() > 500);
        let mut wrong = Vec::new();
        for (variables, expected) in &probes {
            let found = application_locale(posix_languages(|name| variables.get(name).cloned()));
            if found != expected {
                wrong.push(format!("{variables:?}: {found}, not {expected}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn names_of_posix_and_of_icu_are_read_as_language_tags() {
        assert_eq!(bcp47("de-DE"), "de-DE");
        assert_eq!(bcp47("de_DE.UTF-8"), "de-DE");
        assert_eq!(bcp47("ca_ES.UTF-8@valencia"), "ca-ES-u-va-valencia");
        assert_eq!(bcp47("de_DE@euro"), "de-DE-u-euro");
        assert_eq!(
            bcp47("de@collation=phonebook;calendar=gregorian"),
            "de-u-co-phonebk-ca-gregory"
        );
        assert_eq!(bcp47("en_US@"), "en-US");
        let tag = |name: &str| parse(name).map(|locale| locale.to_string());
        assert_eq!(tag("iw_IL.UTF-8").as_deref(), Some("he-IL"));
        assert_eq!(tag("cmn_TW").as_deref(), Some("zh-TW"));
        assert_eq!(tag("sh_RS").as_deref(), Some("sh-RS"));
        assert_eq!(tag("C"), None);
        assert_eq!(tag("x-private"), None);
        assert_eq!(tag("de_"), None);
    }

    /// Electron was asked with `LANG` set to every language code of two letters, to the codes
    /// of three letters ICU has a name for, and to each language it ships (and some of their
    /// scripts) with every region: the fixture holds the answers that are not the usual one.
    #[test]
    fn every_language_and_every_region_is_taken_as_electron_takes_it() {
        #[derive(serde::Deserialize)]
        struct Sweep {
            regions: String,
            three: String,
            languages: HashMap<String, String>,
            prefixes: HashMap<String, (String, HashMap<String, String>)>,
        }
        let sweep: Sweep = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/source-control/application-locales-sweep.json"
        )))
        .expect("application-locales-sweep.json");
        let mut wrong = Vec::new();
        let mut asked = 0;
        let mut check = |name: &str, expected: &str| {
            asked += 1;
            let found = application_locale([name]);
            if found != expected {
                wrong.push(format!("{name}: {found}, not {expected}"));
            }
        };
        let letters = || (b'a'..=b'z').map(char::from);
        let two =
            letters().flat_map(|first| letters().map(move |second| format!("{first}{second}")));
        for code in two.chain(sweep.three.split(' ').map(str::to_owned)) {
            let expected = sweep.languages.get(&code).map_or(FALLBACK, String::as_str);
            check(&code, expected);
        }
        for (prefix, (usual, others)) in &sweep.prefixes {
            for region in sweep.regions.split(' ') {
                let other = others
                    .iter()
                    .find(|(_, regions)| regions.split(' ').any(|other| other == region));
                let expected = other.map_or(usual.as_str(), |(locale, _)| locale.as_str());
                check(&format!("{prefix}_{region}"), expected);
            }
        }
        assert!(asked > 22_000, "{asked}");
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_locale_falls_back_as_icu4x_has_it() {
        let steps = |tag: &str| fallbacks(&Locale::try_from_str(tag).unwrap());
        assert_eq!(steps("en-US"), ["en"]);
        assert_eq!(steps("es-AR"), ["es-419", "es"]);
        assert_eq!(steps("zh-TW"), ["zh-Hant"]);
        assert_eq!(steps("en-GB"), ["en-001", "en"]);
        assert!(steps("de").is_empty());
    }
}
