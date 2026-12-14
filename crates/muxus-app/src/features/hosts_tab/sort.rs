//! How the hosts tab's table is sorted. Port of `client/src/hosts-table-sort.ts`.
//!
//! The sort itself is the `hostsTabSort` preference, so its types and the check
//! of a saved sort live in `muxus_store`; this adds what a header click does.

pub use muxus_store::prefs::migrate::is_hosts_table_sort;
pub use muxus_store::prefs::state::{HostsTabView, HostsTableColumn, HostsTableSort};

/// `HOSTS_TABLE_COLUMNS`, in the table's order.
pub const HOSTS_TABLE_COLUMNS: [HostsTableColumn; 6] = [
    HostsTableColumn::Name,
    HostsTableColumn::Address,
    HostsTableColumn::Folder,
    HostsTableColumn::Via,
    HostsTableColumn::Kind,
    HostsTableColumn::LastUsed,
];

/// No column: arranged by folder, in the sidebar's own order — the only
/// arrangement in which dragging a row can say where it should go.
pub const DEFAULT_HOSTS_TABLE_SORT: HostsTableSort = HostsTableSort {
    column: None,
    descending: false,
};

/// The header text of a column (`COLUMN_LABELS` in `HostsViewImpl.tsx`).
pub fn hosts_table_column_label(column: HostsTableColumn) -> &'static str {
    match column {
        HostsTableColumn::Name => "Name",
        HostsTableColumn::Address => "Address",
        HostsTableColumn::Folder => "Folder",
        HostsTableColumn::Via => "Via",
        HostsTableColumn::Kind => "Kind",
        HostsTableColumn::LastUsed => "Last used",
    }
}

/// A header click: ascending, then descending, then back to the folder arrangement.
pub fn next_hosts_table_sort(current: HostsTableSort, column: HostsTableColumn) -> HostsTableSort {
    if current.column != Some(column) {
        return HostsTableSort {
            column: Some(column),
            descending: column == HostsTableColumn::LastUsed,
        };
    }
    // Last used starts with the newest, so its second step is the oldest.
    let second = column != HostsTableColumn::LastUsed;
    if current.descending != second {
        return HostsTableSort {
            column: Some(column),
            descending: second,
        };
    }
    DEFAULT_HOSTS_TABLE_SORT
}

/// Whether the hosts follow their folders: cards always do, the table until a
/// column is picked.
pub fn is_arranged_by_folder(view: HostsTabView, sort: HostsTableSort) -> bool {
    view == HostsTabView::Cards || sort.column.is_none()
}
