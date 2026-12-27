//! The host monitor (upstream 0.16 to 0.18): this computer and every host Muxus is
//! connected to in one sortable table, read over the connections that already exist.
//! Hosts on the keep-connected list get a connection of their own while the monitor is
//! open; nothing else is ever dialed for it.
//!
//! - [`columns`]: the columns and the order, as the preferences keep them.
//! - [`model`]: rates, cells and sorting (`host-monitor.ts`).
//! - [`rows`]: the rows, named the way the sidebar names them (`host-monitor-rows.ts`).
//! - [`stream`]: what the backend's stream last said (`api/host-monitor.ts`).
//! - [`keep`]: the monitor's own connections (`host-monitor-keep.ts`).
//! - [`layout`]: the widths of the table's columns.
//! - [`pace`]: when the tooltips appear (MUI's delays).
//! - [`view`]: the tab a window mounts (`HostMonitorViewImpl.tsx`).
//! - [`stats_pane`]: the statistics of one host beside its terminals
//!   (`HostStatsPane.tsx`, `api/host-stats.ts`).

pub mod columns;
pub mod keep;
pub mod layout;
pub mod model;
pub mod pace;
pub mod rows;
pub mod stats_pane;
pub mod stream;
pub mod view;
