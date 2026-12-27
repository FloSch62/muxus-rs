//! The monitor's columns and the column it is ordered by, as the preferences keep them
//! (`monitorColumns`, `monitorSort`): the names and JSON of `client/src/host-monitor.ts`.
//!
//! They are the store's own, which reads, checks and writes these preferences; the monitor
//! names them from here. What a column is called and says of itself is the monitor's
//! ([`super::model::MonitorColumnText`]).

pub use muxus_store::prefs::monitor::{
    DEFAULT_MONITOR_COLUMNS, DEFAULT_MONITOR_SORT, MONITOR_COLUMNS, MonitorColumn, MonitorSort,
    MonitorSortKey, next_monitor_sort, with_monitor_column,
};
