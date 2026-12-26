//! Which Option key is down on macOS. The event of a typed key says only that Option is held,
//! not which one; Chromium told the TypeScript the side with `KeyboardEvent.code` (`AltLeft`,
//! `AltRight`), and here the system is asked for the two keys.

/// Whether the left and the right Option key are held right now. Neither on other systems,
/// where no setting tells the two apart.
pub fn held_option_keys() -> (bool, bool) {
    #[cfg(target_os = "macos")]
    {
        macos::held_option_keys()
    }
    #[cfg(not(target_os = "macos"))]
    {
        (false, false)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    /// `kCGEventSourceStateCombinedSessionState`: the keys as the login session sees them.
    const COMBINED_SESSION_STATE: i32 = 0;
    /// `kVK_Option` and `kVK_RightOption`.
    const LEFT_OPTION: u16 = 0x3a;
    const RIGHT_OPTION: u16 = 0x3d;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    }

    pub(super) fn held_option_keys() -> (bool, bool) {
        // SAFETY: CGEventSourceKeyState reads the key state and has no preconditions.
        unsafe {
            (
                CGEventSourceKeyState(COMBINED_SESSION_STATE, LEFT_OPTION),
                CGEventSourceKeyState(COMBINED_SESSION_STATE, RIGHT_OPTION),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn tells_no_option_key_apart_where_there_is_none() {
        assert_eq!(super::held_option_keys(), (false, false));
    }
}
