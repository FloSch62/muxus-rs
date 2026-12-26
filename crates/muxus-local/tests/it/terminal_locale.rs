//! Port of `tests/unit/server/terminal-locale.test.ts`.

use std::collections::HashMap;

use muxus_local::Platform;
use muxus_local::terminal_locale::{posix_locale_name, terminal_locale};

/// A Mac that has these locales and no others.
fn has(names: &'static [&'static str]) -> impl Fn(&str) -> bool {
    move |name| names.contains(&name)
}

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn set(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

#[test]
fn the_name_of_a_system_locale_is_the_one_programs_know_it_by() {
    assert_eq!(
        posix_locale_name(Some("de-DE")).as_deref(),
        Some("de_DE.UTF-8")
    );
    assert_eq!(
        posix_locale_name(Some("en_US")).as_deref(),
        Some("en_US.UTF-8")
    );
    assert_eq!(
        posix_locale_name(Some(" pt-BR ")).as_deref(),
        Some("pt_BR.UTF-8")
    );
    assert_eq!(
        posix_locale_name(Some("FIL-ph")).as_deref(),
        Some("fil_PH.UTF-8")
    );
    assert_eq!(
        posix_locale_name(Some("es-419")).as_deref(),
        Some("es_419.UTF-8")
    );
}

#[test]
fn leaves_out_the_script_and_whatever_follows_the_region() {
    assert_eq!(
        posix_locale_name(Some("zh-Hans-CN")).as_deref(),
        Some("zh_CN.UTF-8")
    );
    assert_eq!(
        posix_locale_name(Some("sr_Latn_RS")).as_deref(),
        Some("sr_RS.UTF-8")
    );
    assert_eq!(
        posix_locale_name(Some("en-US@rg=dezzzz")).as_deref(),
        Some("en_US.UTF-8")
    );
    assert_eq!(
        posix_locale_name(Some("de_AT@calendar=gregorian")).as_deref(),
        Some("de_AT.UTF-8")
    );
}

#[test]
fn is_missing_for_a_locale_without_a_region_and_for_none() {
    for locale in [
        "de",
        "zh-Hans",
        "de-DEU",
        "C",
        "POSIX",
        "../../etc",
        "",
        "  ",
    ] {
        assert_eq!(posix_locale_name(Some(locale)), None, "{locale}");
    }
    assert_eq!(posix_locale_name(None), None);
}

#[test]
fn is_the_systems_on_a_mac_that_started_the_app_without_one() {
    assert_eq!(
        terminal_locale(
            &env(&[]),
            Some("de-DE"),
            Platform::MacOs,
            has(&["de_DE.UTF-8"])
        ),
        set(&[("LANG", "de_DE.UTF-8")])
    );
    assert_eq!(
        terminal_locale(
            &env(&[("PATH", "/usr/bin"), ("TERM", "xterm")]),
            Some("ja-JP"),
            Platform::MacOs,
            has(&["ja_JP.UTF-8"])
        ),
        set(&[("LANG", "ja_JP.UTF-8")])
    );
}

#[test]
fn is_utf8_characters_alone_for_a_language_and_region_macos_has_no_locale_for() {
    let utf8 = set(&[("LC_CTYPE", "UTF-8")]);
    // English in Germany.
    assert_eq!(
        terminal_locale(
            &env(&[]),
            Some("en-DE"),
            Platform::MacOs,
            has(&["en_US.UTF-8", "de_DE.UTF-8"])
        ),
        utf8
    );
    assert_eq!(
        terminal_locale(&env(&[]), Some("de"), Platform::MacOs, |_| true),
        utf8
    );
    assert_eq!(
        terminal_locale(&env(&[]), None, Platform::MacOs, |_| true),
        utf8
    );
}

#[test]
fn stays_as_it_is_when_one_is_set_whatever_it_is() {
    for vars in [
        [("LANG", "C")],
        [("LC_ALL", "POSIX")],
        [("LC_CTYPE", "en_US.UTF-8")],
        [("LANG", "fr_FR.ISO8859-1")],
    ] {
        assert_eq!(
            terminal_locale(&env(&vars), Some("de-DE"), Platform::MacOs, |_| true),
            set(&[]),
            "{vars:?}"
        );
    }
}

#[test]
fn takes_an_empty_variable_for_one_that_is_not_set() {
    assert_eq!(
        terminal_locale(
            &env(&[("LANG", ""), ("LC_ALL", "")]),
            Some("de-DE"),
            Platform::MacOs,
            |_| true
        ),
        set(&[("LANG", "de_DE.UTF-8")])
    );
}

#[test]
fn is_not_held_back_by_variables_that_say_nothing_of_characters() {
    assert_eq!(
        terminal_locale(
            &env(&[("LC_MESSAGES", "en_US.UTF-8"), ("LC_TIME", "de_DE.UTF-8")]),
            Some("de-DE"),
            Platform::MacOs,
            |_| true
        ),
        set(&[("LANG", "de_DE.UTF-8")])
    );
}

#[test]
fn is_left_to_the_desktop_session_on_linux_and_to_the_console_on_windows() {
    assert_eq!(
        terminal_locale(&env(&[]), Some("de-DE"), Platform::Linux, |_| true),
        set(&[])
    );
    assert_eq!(
        terminal_locale(&env(&[]), Some("de-DE"), Platform::Windows, |_| true),
        set(&[])
    );
}
