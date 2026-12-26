//! The hosts tab (`client/src/components/hosts/*` at v0.18.0): every saved host as cards
//! or as a table that sorts by any column, one section per folder, with a search, a filter
//! per kind of host, what runs on each host listed beneath it, and hosts dragged from one
//! folder or place to another.
//!
//! - `model`: what the list shows and what clicks and keys do to it (`HostsViewImpl.tsx`),
//!   with no window in sight.
//! - `layout`: where every card, row and heading is, which drawing, the arrow keys and a
//!   drag's drop line all read (`HostListItem.tsx`, the `hitTest` of `useHostsDnd.ts`).
//! - `view`: the view the window mounts in a tab, with its setters and events.
//! - `controls`, `card`, `table`, `rows`: how the parts are drawn (`HostListControls.tsx`,
//!   `HostCard.tsx`, `HostTable.tsx`, and the sidebar's `SessionRow.tsx`).
//! - `dnd`: the drag (`useHostsDnd.ts`).

pub mod layout;
pub mod model;

mod card;
mod controls;
mod dnd;
mod rows;
mod table;
mod view;

pub use dnd::{DraggedHosts, HostsDragPreview};
pub use view::{HostsTab, HostsTabEvent, HostsTabFeed, HostsTabInput};
