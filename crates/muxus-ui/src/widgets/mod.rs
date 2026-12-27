//! MUI components as Muxus uses them, drawn with plain GPUI elements so the
//! geometry is exactly MUI's under the Muxus theme.

pub mod autocomplete;
pub mod button;
pub mod controls;
pub mod dialog;
pub mod display;
pub mod focus;
pub mod form_control;
pub mod form_field;
pub mod hover;
pub mod layer;
pub mod link;
pub mod list;
pub mod listbox;
pub mod menu;
pub mod menu_keyboard;
pub mod meter;
pub mod occlusion;
pub mod pane_notice;
pub mod panel_header;
pub mod progress;
pub mod resize_handle;
pub mod reveal;
pub mod scrollbar;
pub mod search_field;
pub mod select;
pub mod slider;
pub mod submenu;
pub mod table;
pub mod tabs;
pub mod text_field;
pub mod toggle_button;
pub mod tooltip;
pub mod tooltip_lines;
pub mod transition;
pub mod typography;
pub mod window_frame;

pub use autocomplete::{Autocomplete, AutocompleteOption};
pub use button::{Button, ButtonColor, ButtonVariant, IconButton};
pub use controls::{Checkbox, Switch};
pub use dialog::{Dialog, DialogWidth};
pub use display::{Alert, Chip};
pub use menu::{MenuChoice, MenuItem};
pub use meter::{UsageLevel, UsageMeter, usage_meter};
pub use pane_notice::pane_notice;
pub use panel_header::{PanelHeader, panel_fill_button, panel_header_button};
pub use progress::{CircularProgress, WorkingRing};
pub use resize_handle::{PanelEdge, PanelResizeHandle};
pub use select::Select;
pub use slider::{Slider, SliderRange};
pub use submenu::Submenu;
pub use tabs::Tab;
pub use text_field::TextField;
pub use tooltip::{AnchorBounds, Placement, Tooltip, bounds_probe};

use gpui_kit::App;

pub fn init(cx: &mut App) {
    focus::init(cx);
    menu_keyboard::init(cx);
}
