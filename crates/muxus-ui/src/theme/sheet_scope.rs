//! `<ThemeProvider theme={sheetTheme}>` of `layout/Sidebar.tsx`: what is drawn inside the
//! sidebar's card reads the sheet's theme ([`super::Theme::sheet`]), where the canvas color is
//! the sheet's own. The views in the card ask for the theme as they do anywhere else and
//! get the sheet's, so a sticky header or the ring around a status dot matches the sheet it
//! sits on without knowing where it is drawn.
//!
//! GPUI renders a view while its parent lays it out, so the scope holds for whatever is
//! laid out, measured and painted inside the element. What is drawn later (a menu, a
//! tooltip) and what runs on an event reads the window's theme; the two differ in the
//! canvas color only, which neither uses.

use std::cell::Cell;

use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Window,
};

thread_local! {
    /// How many sheet scopes are around what is being laid out or painted.
    static SCOPES: Cell<usize> = const { Cell::new(0) };
}

/// Whether the theme asked for now is a sheet's.
pub(crate) fn inside() -> bool {
    SCOPES.with(Cell::get) > 0
}

/// One scope more until it is dropped, also when what it surrounds panics.
struct Entered;

impl Entered {
    fn new() -> Self {
        SCOPES.with(|scopes| scopes.set(scopes.get() + 1));
        Entered
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        SCOPES.with(|scopes| scopes.set(scopes.get().saturating_sub(1)));
    }
}

/// Draw `child` with the sheet's theme.
pub fn sheet_scope(child: impl IntoElement) -> SheetScope {
    SheetScope {
        child: child.into_any_element(),
    }
}

/// See [`sheet_scope`].
pub struct SheetScope {
    child: AnyElement,
}

impl Element for SheetScope {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let _scope = Entered::new();
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let _scope = Entered::new();
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _scope = Entered::new();
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_lasts_until_it_is_left_and_scopes_nest() {
        assert!(!inside());
        {
            let _outer = Entered::new();
            assert!(inside());
            {
                let _inner = Entered::new();
                assert!(inside());
            }
            assert!(inside());
        }
        assert!(!inside());
    }
}
