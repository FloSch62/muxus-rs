//! The pages on screen, by the view that shows them (`client/src/web-page-views.ts`). What
//! happens inside a page stays there: a key or a mouse press reaches the window only as a
//! message naming that view. The window runs its own command for a key, or hands it back to
//! the page here; a press focuses the page's pane.

use std::collections::HashMap;

use muxus_core::web_pages::WebPageKey;

/// What a view can be asked to do with a key the app had no use for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebPageControl {
    Back,
    Forward,
    Reload,
    /// A mouse button went down inside the page.
    Pressed,
}

/// What a browser does with a key the app had no use for: back and forward on Alt+arrow (not
/// on macOS) or the bracket keys, reload on F5 or Ctrl/Cmd+R.
pub fn web_page_key_control(key: &WebPageKey, mac: bool) -> Option<WebPageControl> {
    let modifier = if mac { key.meta_key } else { key.ctrl_key };
    // Option+arrow moves by word in a text field on macOS, so it is no history key there.
    let arrows = !mac && key.alt_key && !key.shift_key;
    if (arrows && key.key == "ArrowLeft") || (modifier && key.key == "[") {
        Some(WebPageControl::Back)
    } else if (arrows && key.key == "ArrowRight") || (modifier && key.key == "]") {
        Some(WebPageControl::Forward)
    } else if key.key == "F5" || (modifier && key.key.to_lowercase() == "r") {
        Some(WebPageControl::Reload)
    } else {
        None
    }
}

/// The views on screen, each with what runs its controls.
pub struct WebPageViews<C> {
    views: HashMap<u64, C>,
}

impl<C> Default for WebPageViews<C> {
    fn default() -> Self {
        Self {
            views: HashMap::new(),
        }
    }
}

impl<C: FnMut(WebPageControl)> WebPageViews<C> {
    /// `registerWebPageView`.
    pub fn register(&mut self, view_id: u64, controls: C) {
        self.views.insert(view_id, controls);
    }

    /// Take a view out again.
    pub fn unregister(&mut self, view_id: u64) {
        self.views.remove(&view_id);
    }

    /// A mouse press inside a page, reported by its view.
    pub fn press(&mut self, view_id: u64) {
        if let Some(controls) = self.views.get_mut(&view_id) {
            controls(WebPageControl::Pressed);
        }
    }

    /// `runWebPageKey`: true when the key was one a browser acts on, for a view that is on
    /// screen.
    pub fn run_key(&mut self, key: &WebPageKey, mac: bool) -> bool {
        let Some(controls) = self.views.get_mut(&key.view_id) else {
            return false;
        };
        match web_page_key_control(key, mac) {
            Some(control) => {
                controls(control);
                true
            }
            None => false,
        }
    }
}
