//! `client/src/host-name-parts.ts` and `components/HostName.tsx`: a host's
//! name in a row of a list. One that does not fit is cut in its middle, so
//! that names which differ only at their end ("customer-east-prod-web-01",
//! "customer-east-prod-web-02") can be told apart.
//!
//! [`host_name`] is the label: where the name fits it is plain text; where it
//! does not, the letters of its start that fit, the dots and its end. In a
//! place too narrow for both (110px and less) only the start is kept, cut at
//! its end as any label is.

use gpui_kit::SharedString;

use crate::label::{Label, label};

/// Names up to this long are left whole: there is hardly anything to leave out of them.
const WHOLE_NAME: usize = 14;
/// How far from its end the end of a name may start.
const END_REACH: usize = 10;
/// The end of a name that has no separator there.
const PLAIN_END: usize = 6;

/// Room for hardly more than the end of a name, which then says less than its
/// start (`@container (max-width: 110px)`).
pub const NARROW: f32 = 110.;
/// From this width on the letters of the start are spread to fill their line
/// (`@container (min-width: 120px)`); below it that would tear them apart.
pub const JUSTIFIED_FROM: f32 = 120.;

fn is_separator(letter: char) -> bool {
    matches!(letter, '-' | '.' | '_' | ' ')
}

/// A letter of a script written from the right: Arabic, Hebrew, Syriac,
/// Thaana or N'Ko, by their blocks.
fn is_right_to_left(letter: char) -> bool {
    matches!(
        u32::from(letter),
        0x0591..=0x05F4      // Hebrew
        | 0xFB1D..=0xFB4F    // Hebrew presentation forms
        | 0x0600..=0x06FF    // Arabic
        | 0x0750..=0x077F    // Arabic supplement
        | 0x0870..=0x08FF    // Arabic extended
        | 0xFB50..=0xFDFF    // Arabic presentation forms A
        | 0xFE70..=0xFEFF    // Arabic presentation forms B
        | 0x10E60..=0x10E7E  // Rumi numerals
        | 0x1EE00..=0x1EEFF  // Arabic mathematical symbols
        | 0x0700..=0x074F    // Syriac
        | 0x0860..=0x086F    // Syriac supplement
        | 0x0780..=0x07BF    // Thaana
        | 0x07C0..=0x07FF    // N'Ko
    )
}

/// The end of a domain, which hosts share: "web-01.example.com" is told by
/// its start. A dot, letters and an optional port (`/\.\p{L}+(:\d+)?$/u`).
fn ends_with_domain(name: &str) -> bool {
    let letters_after_dot = |text: &str| {
        let host = text.trim_end_matches(char::is_alphabetic);
        host.len() < text.len() && host.ends_with('.')
    };
    if letters_after_dot(name) {
        return true;
    }
    let host = name.trim_end_matches(|letter: char| letter.is_ascii_digit());
    host.len() < name.len() && host.strip_suffix(':').is_some_and(letters_after_dot)
}

/// A long name in two parts, for a row too narrow for all of it: the end,
/// from a separator on, is what tells "customer-east-prod-web-01" from its
/// neighbours. `None` for a name that is only ever cut at its end.
pub fn host_name_parts(name: &str) -> Option<(&str, &str)> {
    let letters: Vec<(usize, char)> = name.char_indices().collect();
    let count = letters.len();
    if count <= WHOLE_NAME || name.chars().any(is_right_to_left) || ends_with_domain(name) {
        return None;
    }
    let from = count - END_REACH;
    let separator = letters.iter().enumerate().position(|(index, (_, letter))| {
        index >= from && index < count - 1 && is_separator(*letter)
    });
    let at = separator.unwrap_or(count - PLAIN_END);
    Some(name.split_at(letters[at].0))
}

/// `<HostName name=… />`: the name as a one-line label that is cut in its
/// middle where it does not fit. Style it as any [`Label`].
pub fn host_name(name: impl Into<SharedString>) -> Label {
    let name: SharedString = name.into();
    let end_from = host_name_parts(&name).map(|(start, _)| start.len());
    label(name).elide_middle(end_from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ends(name: &str) -> Option<&str> {
        host_name_parts(name).map(|(_, end)| end)
    }

    #[test]
    fn starts_at_a_separator_near_the_end() {
        assert_eq!(
            host_name_parts("customer-east-prod-web-01"),
            Some(("customer-east-prod", "-web-01"))
        );
        assert_eq!(ends("customer.east.prod.db_primary"), Some("_primary"));
        assert_eq!(ends("rack 12 top of rack switch"), Some(" switch"));
    }

    #[test]
    fn is_the_last_six_characters_of_a_name_without_a_separator_there() {
        assert_eq!(ends("averylongnamewithoutseparators"), Some("rators"));
        assert_eq!(ends("web-averylongnamewithoutany"), Some("outany"));
    }

    #[test]
    fn is_more_than_the_separator_a_name_ends_with() {
        assert_eq!(ends("averylongnamewithoutany-"), Some("utany-"));
    }

    #[test]
    fn does_not_cut_a_character_in_two() {
        assert_eq!(
            ends("averylongnamewithout🚀🚀🚀🚀🚀🚀"),
            Some("🚀🚀🚀🚀🚀🚀")
        );
    }

    #[test]
    fn is_left_out_where_it_is_only_a_domain_which_says_nothing_about_the_host() {
        for name in [
            "core-sw-01.example.com",
            "deploy@web-01.example.com",
            "grafana.example.com:8443",
        ] {
            assert_eq!(host_name_parts(name), None, "{name}");
        }
        assert_eq!(ends("192.168.100.254"), Some(".100.254"));
        assert_eq!(ends("root@192.168.100.254"), Some(".100.254"));
    }

    #[test]
    fn is_left_out_of_short_names_and_of_names_read_from_the_right() {
        assert_eq!(host_name_parts("customer-web-1"), None);
        assert_eq!(host_name_parts("שרת-הייצור-הראשי-01"), None);
        assert_eq!(host_name_parts("خادم-الإنتاج-الرئيسي"), None);
    }

    #[test]
    fn gives_back_the_whole_name_with_its_start() {
        for name in [
            "customer-east-prod-web-01",
            "averylongnamewithoutseparators",
        ] {
            let (start, end) = host_name_parts(name).unwrap();
            assert_eq!(format!("{start}{end}"), name);
        }
    }

    #[test]
    fn a_port_alone_or_a_dot_alone_is_no_domain() {
        // `(:\d+)?` needs digits, and `\p{L}+` letters.
        assert_eq!(ends("averylongname.example.com:"), Some(".com:"));
        assert_eq!(ends("averylongnamewithoutany."), Some("utany."));
        assert_eq!(ends("averylongname-with-a-port:22"), Some("-a-port:22"));
    }
}
