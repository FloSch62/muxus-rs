//! Host icons: the catalog of icons a host can be given (stored in its
//! `metadata.icon`), which drawing each one shows, and the picker.
//! Ported from `client/src/host-icon-catalog.ts` and
//! `client/src/components/{host-icon,HostIconPicker}.tsx`.

pub mod art;
pub mod catalog;
pub mod picker;
pub mod view;

pub use art::{
    chosen_host_icons, host_icon_name, host_icon_patch, managed_host_icon_name,
    session_host_icon_name,
};
pub use catalog::{
    HOST_ICON_SECTIONS, HOST_ICONS, HostIconEntry, HostIconSection, host_icon_entry,
    search_host_icons,
};
pub use view::HostIconPicker;
