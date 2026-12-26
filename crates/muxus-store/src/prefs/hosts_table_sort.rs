//! How the hosts tab's table is sorted (`client/src/hosts-table-sort.ts`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A column of the hosts tab's table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostsTableColumn {
    Name,
    Address,
    Folder,
    Via,
    Kind,
    LastUsed,
}

/// `HOSTS_TABLE_COLUMNS`.
pub const HOSTS_TABLE_COLUMNS: [HostsTableColumn; 6] = [
    HostsTableColumn::Name,
    HostsTableColumn::Address,
    HostsTableColumn::Folder,
    HostsTableColumn::Via,
    HostsTableColumn::Kind,
    HostsTableColumn::LastUsed,
];

impl HostsTableColumn {
    pub fn id(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Address => "address",
            Self::Folder => "folder",
            Self::Via => "via",
            Self::Kind => "kind",
            Self::LastUsed => "lastUsed",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        HOSTS_TABLE_COLUMNS
            .into_iter()
            .find(|column| column.id() == id)
    }
}

/// `column` absent means arranged by folder, in the sidebar's own order: the only
/// arrangement in which dragging a row can say where it should go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct HostsTableSort {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<HostsTableColumn>,
    pub descending: bool,
}

/// `DEFAULT_HOSTS_TABLE_SORT`: arranged by folder.
pub const DEFAULT_HOSTS_TABLE_SORT: HostsTableSort = HostsTableSort {
    column: None,
    descending: false,
};

/// `isHostsTableSort`.
pub fn is_hosts_table_sort(value: &Value) -> bool {
    // An array is an object to JavaScript too, and has neither key.
    let Some(sort) = value.as_object() else {
        return false;
    };
    if !sort.get("descending").is_some_and(Value::is_boolean) {
        return false;
    }
    match sort.get("column") {
        None => true,
        Some(column) => column
            .as_str()
            .is_some_and(|column| HostsTableColumn::parse(column).is_some()),
    }
}

/// A header click: ascending, then descending, then back to the folder arrangement
/// (`nextHostsTableSort`).
pub fn next_hosts_table_sort(current: HostsTableSort, column: HostsTableColumn) -> HostsTableSort {
    let last_used = column == HostsTableColumn::LastUsed;
    if current.column != Some(column) {
        return HostsTableSort {
            column: Some(column),
            descending: last_used,
        };
    }
    // Last used starts with the newest, so its second step is the oldest.
    let second = !last_used;
    if current.descending != second {
        return HostsTableSort {
            column: Some(column),
            descending: second,
        };
    }
    DEFAULT_HOSTS_TABLE_SORT
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_saved_sort_names_a_known_column_or_none() {
        assert!(is_hosts_table_sort(&json!({ "descending": false })));
        assert!(is_hosts_table_sort(
            &json!({ "column": "lastUsed", "descending": true })
        ));
        assert!(!is_hosts_table_sort(
            &json!({ "column": "owner", "descending": false })
        ));
        assert!(!is_hosts_table_sort(
            &json!({ "column": null, "descending": false })
        ));
        assert!(!is_hosts_table_sort(&json!({ "column": "name" })));
        assert!(!is_hosts_table_sort(&json!([])));
        assert!(!is_hosts_table_sort(&json!(null)));
        assert_eq!(
            serde_json::to_string(&DEFAULT_HOSTS_TABLE_SORT).unwrap(),
            r#"{"descending":false}"#
        );
        assert_eq!(
            serde_json::to_string(&HostsTableSort {
                column: Some(HostsTableColumn::LastUsed),
                descending: true
            })
            .unwrap(),
            r#"{"column":"lastUsed","descending":true}"#
        );
    }

    #[test]
    fn a_header_click_goes_up_down_and_back_to_folders() {
        let name = HostsTableColumn::Name;
        let first = next_hosts_table_sort(DEFAULT_HOSTS_TABLE_SORT, name);
        assert_eq!((first.column, first.descending), (Some(name), false));
        let second = next_hosts_table_sort(first, name);
        assert_eq!((second.column, second.descending), (Some(name), true));
        assert_eq!(
            next_hosts_table_sort(second, name),
            DEFAULT_HOSTS_TABLE_SORT
        );
        // Last used starts with the newest.
        let used = HostsTableColumn::LastUsed;
        let newest = next_hosts_table_sort(second, used);
        assert_eq!((newest.column, newest.descending), (Some(used), true));
        let oldest = next_hosts_table_sort(newest, used);
        assert_eq!((oldest.column, oldest.descending), (Some(used), false));
        assert_eq!(
            next_hosts_table_sort(oldest, used),
            DEFAULT_HOSTS_TABLE_SORT
        );
    }
}
