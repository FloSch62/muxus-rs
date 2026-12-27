//! Which Option key is held, and whether it sends Meta (port of
//! `client/src/terminal/mac-option-key.ts`).

use serde::{Deserialize, Serialize};

/// The **Option key** setting (`macOptionAsMeta`): Option types the keyboard layout's characters,
/// or one or both Option keys send Meta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MacOptionAsMeta {
    #[default]
    Off,
    Left,
    Right,
    Both,
}

/// The Option keys held right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeldOptionKeys {
    pub left: bool,
    pub right: bool,
}

/// The key of a key event, as far as the Option keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKeyCode {
    AltLeft,
    AltRight,
    Other,
}

/// A key press or release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionKeyEvent {
    /// A press; a release otherwise.
    pub down: bool,
    pub code: OptionKeyCode,
    /// Whether an Option key is down after the event.
    pub alt: bool,
}

/// Follow the Option keys through one key event. The event of a typed key only says that Option
/// is down, not which one, so the side comes from the Option keys' own presses and releases.
pub fn track_option_keys(held: HeldOptionKeys, event: OptionKeyEvent) -> HeldOptionKeys {
    // With no Option down, a release the window never saw is over as well.
    let mut next = if event.alt {
        held
    } else {
        HeldOptionKeys::default()
    };
    match event.code {
        OptionKeyCode::AltLeft => next.left = event.down,
        OptionKeyCode::AltRight => next.right = event.down,
        OptionKeyCode::Other => {}
    }
    next
}

/// Whether Option sends Meta for the key being typed, instead of the character the keyboard
/// layout has there. With one side as Meta, the other side wins while both are held, and so does
/// an Option key whose press was never seen.
pub fn option_is_meta(mode: MacOptionAsMeta, held: HeldOptionKeys) -> bool {
    match mode {
        MacOptionAsMeta::Both => true,
        MacOptionAsMeta::Left => held.left && !held.right,
        MacOptionAsMeta::Right => held.right && !held.left,
        MacOptionAsMeta::Off => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OptionKeyCode::*;

    const NONE: HeldOptionKeys = HeldOptionKeys {
        left: false,
        right: false,
    };

    /// The Option keys held after a run of key events.
    fn after(events: &[(bool, OptionKeyCode, bool)]) -> HeldOptionKeys {
        events.iter().fold(NONE, |held, &(down, code, alt)| {
            track_option_keys(held, OptionKeyEvent { down, code, alt })
        })
    }

    fn held(left: bool, right: bool) -> HeldOptionKeys {
        HeldOptionKeys { left, right }
    }

    #[test]
    fn learns_the_side_from_the_option_key_itself() {
        assert_eq!(after(&[(true, AltLeft, true)]), held(true, false));
        assert_eq!(after(&[(true, AltRight, true)]), held(false, true));
    }

    #[test]
    fn keeps_the_side_while_other_keys_are_typed() {
        assert_eq!(
            after(&[
                (true, AltLeft, true),
                (true, Other, true),
                (false, Other, true)
            ]),
            held(true, false)
        );
    }

    #[test]
    fn follows_each_key_when_both_are_held() {
        let both = after(&[(true, AltLeft, true), (true, AltRight, true)]);
        assert_eq!(both, held(true, true));
        // Releasing one leaves Option down, held by the other.
        assert_eq!(
            track_option_keys(
                both,
                OptionKeyEvent {
                    down: false,
                    code: AltLeft,
                    alt: true
                }
            ),
            held(false, true)
        );
    }

    #[test]
    fn forgets_a_key_on_its_release() {
        assert_eq!(
            after(&[(true, AltLeft, true), (false, AltLeft, false)]),
            NONE
        );
    }

    #[test]
    fn forgets_a_key_whose_release_never_arrived() {
        // Option went up while another window had the keyboard.
        assert_eq!(after(&[(true, AltRight, true), (true, Other, false)]), NONE);
    }

    #[test]
    fn types_characters_unless_asked_otherwise() {
        for keys in [NONE, held(true, false), held(false, true), held(true, true)] {
            assert!(!option_is_meta(MacOptionAsMeta::Off, keys));
        }
    }

    #[test]
    fn is_meta_on_both_keys() {
        for keys in [NONE, held(true, false), held(false, true), held(true, true)] {
            assert!(option_is_meta(MacOptionAsMeta::Both, keys));
        }
    }

    #[test]
    fn is_meta_on_the_chosen_side_only() {
        assert!(option_is_meta(MacOptionAsMeta::Left, held(true, false)));
        assert!(!option_is_meta(MacOptionAsMeta::Left, held(false, true)));
        assert!(option_is_meta(MacOptionAsMeta::Right, held(false, true)));
        assert!(!option_is_meta(MacOptionAsMeta::Right, held(true, false)));
    }

    #[test]
    fn lets_the_typing_key_win_while_both_are_held() {
        assert!(!option_is_meta(MacOptionAsMeta::Left, held(true, true)));
        assert!(!option_is_meta(MacOptionAsMeta::Right, held(true, true)));
    }

    #[test]
    fn types_characters_when_the_side_is_unknown() {
        // The window got the keyboard with Option already down.
        assert!(!option_is_meta(MacOptionAsMeta::Left, NONE));
        assert!(!option_is_meta(MacOptionAsMeta::Right, NONE));
    }

    #[test]
    fn reads_the_stored_preference() {
        assert_eq!(
            serde_json::from_str::<MacOptionAsMeta>("\"both\"").unwrap(),
            MacOptionAsMeta::Both
        );
        assert_eq!(
            serde_json::to_string(&MacOptionAsMeta::Off).unwrap(),
            "\"off\""
        );
    }
}
