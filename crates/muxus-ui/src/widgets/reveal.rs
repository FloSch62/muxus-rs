//! A box that grows out of a strip of itself (a `clip-path: inset(…)` animated to none):
//! the box is laid out where it ends up and as wide as it ends up from the first frame, so
//! nothing in it is laid out anew while it grows, and only a strip along the side it grows
//! from is drawn and takes the pointer.

use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window, point, size,
};

/// The side a box grows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevealFrom {
    Left,
    Right,
}

/// The strip of `bounds` that shows: `start` wide along the side it grows from when `share`
/// is 0, all of the box when it is 1 (`inset(0 calc(100% - start) 0 0)` on its way to
/// `inset(0 0 0 0)`, or the same from the right).
pub fn shown_strip(
    bounds: Bounds<Pixels>,
    from: RevealFrom,
    start: Pixels,
    share: f32,
) -> Bounds<Pixels> {
    let whole = bounds.size.width;
    let start = start.min(whole);
    let width = start + (whole - start) * share.clamp(0., 1.);
    let left = match from {
        RevealFrom::Left => bounds.origin.x,
        RevealFrom::Right => bounds.origin.x + whole - width,
    };
    Bounds::new(
        point(left, bounds.origin.y),
        size(width, bounds.size.height),
    )
}

/// `child` with only its strip of [`shown_strip`] drawn. Whoever shows it draws it again
/// with the next share for every frame of the way.
pub fn reveal(child: impl IntoElement, from: RevealFrom, start: Pixels, share: f32) -> Reveal {
    Reveal {
        child: child.into_any_element(),
        from,
        start,
        share,
    }
}

/// See [`reveal`].
pub struct Reveal {
    child: AnyElement,
    from: RevealFrom,
    start: Pixels,
    share: f32,
}

impl Reveal {
    fn mask(&self, bounds: Bounds<Pixels>) -> Option<ContentMask<Pixels>> {
        Some(ContentMask {
            bounds: shown_strip(bounds, self.from, self.start, self.share),
        })
    }
}

impl Element for Reveal {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// The box is its content's: it is placed and sized as that is.
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // What takes the pointer is cut to the strip as well.
        let mask = self.mask(bounds);
        window.with_content_mask(mask, |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mask = self.mask(bounds);
        window.with_content_mask(mask, |window| self.child.paint(window, cx));
    }
}
