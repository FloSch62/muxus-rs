//! Which of a Mac's Option keys is held (`client/src/terminal/mac-option-key.ts`), so one
//! Option key can send Meta while the other keeps typing the keyboard layout's characters.
//!
//! The event of a typed key only says that Option is down, not which one; GPUI's `Modifiers`
//! carry no side either. The TypeScript follows the Option keys' own presses and releases.
//! Here the side comes from the device-dependent bits of the modifier flags, which the system
//! keeps for each key, so a press that came while another window had the keyboard counts too.

/// A pair of Option keys: those held, or those that send Meta.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OptionKeys {
    pub left: bool,
    pub right: bool,
}

impl OptionKeys {
    pub const NONE: OptionKeys = OptionKeys {
        left: false,
        right: false,
    };
    pub const BOTH: OptionKeys = OptionKeys {
        left: true,
        right: true,
    };

    /// The Option keys held according to modifier flags (`CGEventFlags`, the same bits as
    /// `NSEvent.modifierFlags`). With Option up, no side is held, whatever its bit says.
    pub fn from_modifier_flags(flags: u64) -> OptionKeys {
        if flags & NX_ALTERNATEMASK == 0 {
            return OptionKeys::NONE;
        }
        OptionKeys {
            left: flags & NX_DEVICELALTKEYMASK != 0,
            right: flags & NX_DEVICERALTKEYMASK != 0,
        }
    }
}

/// Option is down (`kCGEventFlagMaskAlternate`).
const NX_ALTERNATEMASK: u64 = 0x0008_0000;
/// The device-dependent bits of each Option key (`IOKit/hidsystem/IOLLEvent.h`).
const NX_DEVICELALTKEYMASK: u64 = 0x0000_0020;
const NX_DEVICERALTKEYMASK: u64 = 0x0000_0040;

/// Whether Option sends Meta for the key being typed (`optionIsMeta`), instead of the
/// character the keyboard layout has there. `meta` are the keys the preference makes Meta.
/// With one side as Meta, the other side wins while both are held, and so does an Option key
/// whose side is unknown.
pub fn option_is_meta(meta: OptionKeys, held: OptionKeys) -> bool {
    if meta == OptionKeys::BOTH {
        return true;
    }
    (meta.left && held.left && !held.right) || (meta.right && held.right && !held.left)
}

/// The Option keys held right now. None away from macOS.
pub fn held_option_keys() -> OptionKeys {
    #[cfg(target_os = "macos")]
    {
        OptionKeys::from_modifier_flags(macos::modifier_flags())
    }
    #[cfg(not(target_os = "macos"))]
    {
        OptionKeys::NONE
    }
}

#[cfg(target_os = "macos")]
mod macos {
    /// `kCGEventSourceStateHIDSystemState`: the keys as the hardware reports them.
    const HID_SYSTEM_STATE: i32 = 1;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceFlagsState(state_id: i32) -> u64;
    }

    pub(super) fn modifier_flags() -> u64 {
        // SAFETY: a plain query with a valid state id; it reads no memory of ours.
        unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: OptionKeys = OptionKeys {
        left: true,
        right: false,
    };
    const RIGHT: OptionKeys = OptionKeys {
        left: false,
        right: true,
    };
    const HELD: [OptionKeys; 4] = [OptionKeys::NONE, LEFT, RIGHT, OptionKeys::BOTH];

    // ---- tracking the Option keys ----

    #[test]
    fn learns_the_side_from_the_option_key_itself() {
        assert_eq!(OptionKeys::from_modifier_flags(0x0008_0020), LEFT);
        assert_eq!(OptionKeys::from_modifier_flags(0x0008_0040), RIGHT);
    }

    #[test]
    fn keeps_the_side_while_other_modifiers_are_held() {
        // Shift (with its own left-hand bit) and the non-coalesced flag ride along.
        let flags = 0x0008_0020 | 0x0002_0002 | 0x0000_0100;
        assert_eq!(OptionKeys::from_modifier_flags(flags), LEFT);
    }

    #[test]
    fn follows_each_key_when_both_are_held() {
        assert_eq!(
            OptionKeys::from_modifier_flags(0x0008_0060),
            OptionKeys::BOTH
        );
    }

    #[test]
    fn forgets_a_key_on_its_release() {
        assert_eq!(OptionKeys::from_modifier_flags(0), OptionKeys::NONE);
        assert_eq!(
            OptionKeys::from_modifier_flags(0x0000_0100),
            OptionKeys::NONE
        );
    }

    #[test]
    fn forgets_a_side_bit_without_option_down() {
        assert_eq!(
            OptionKeys::from_modifier_flags(0x0000_0040),
            OptionKeys::NONE
        );
    }

    #[test]
    fn knows_no_side_away_from_macos() {
        // On macOS this only shows that the system call links: the keyboard is the user's.
        let held = held_option_keys();
        if !cfg!(target_os = "macos") {
            assert_eq!(held, OptionKeys::NONE);
        }
    }

    // ---- Option as Meta ----

    #[test]
    fn types_characters_unless_asked_otherwise() {
        for held in HELD {
            assert!(!option_is_meta(OptionKeys::NONE, held));
        }
    }

    #[test]
    fn is_meta_on_both_keys() {
        for held in HELD {
            assert!(option_is_meta(OptionKeys::BOTH, held));
        }
    }

    #[test]
    fn is_meta_on_the_chosen_side_only() {
        assert!(option_is_meta(LEFT, LEFT));
        assert!(!option_is_meta(LEFT, RIGHT));
        assert!(option_is_meta(RIGHT, RIGHT));
        assert!(!option_is_meta(RIGHT, LEFT));
    }

    #[test]
    fn lets_the_typing_key_win_while_both_are_held() {
        assert!(!option_is_meta(LEFT, OptionKeys::BOTH));
        assert!(!option_is_meta(RIGHT, OptionKeys::BOTH));
    }

    #[test]
    fn types_characters_when_the_side_is_unknown() {
        assert!(!option_is_meta(LEFT, OptionKeys::NONE));
        assert!(!option_is_meta(RIGHT, OptionKeys::NONE));
    }
}
