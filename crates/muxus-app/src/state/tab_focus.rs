//! Bringing a tab to the front: the part of `client/src/tab-focus.ts` that is not about
//! which element has the keyboard.

use super::tab_state::{TabStatus, TabsState};

/// How a tab comes to the front when that is no request for the keyboard: by a press on
/// something in it, which gives the keyboard to that, or because the tab in front closed by
/// itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arrival {
    Pressed,
    Unattended,
}

/// Bring a tab to the front and connect it again if it had ended (`goToTab`). Whoever calls
/// gives it the keyboard once the change is on screen.
pub fn go_to_tab(state: &mut TabsState, tab_id: &str) {
    let closed = state
        .tab(tab_id)
        .is_some_and(|tab| tab.status == TabStatus::Closed);
    state.activate(tab_id);
    if closed {
        state.reconnect(&[tab_id], None);
    }
}
