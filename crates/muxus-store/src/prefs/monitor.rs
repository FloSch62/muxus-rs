//! What the host monitor keeps in the preferences: its columns, the column it is ordered
//! by and how often it reads (`client/src/host-monitor.ts`, with the intervals of
//! `shared/src/host-monitor.ts`).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// How often the host monitor may read each host, in milliseconds
/// (`HOST_MONITOR_INTERVALS_MS`).
pub const HOST_MONITOR_INTERVALS_MS: [u32; 5] = [2_000, 5_000, 10_000, 30_000, 60_000];
pub const DEFAULT_HOST_MONITOR_INTERVAL_MS: u32 = 5_000;

/// A column after the host's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MonitorColumn {
    Latency,
    Cpu,
    Load,
    Memory,
    Swap,
    Disk,
    DiskIo,
    Network,
    Gpu,
    Uptime,
    Users,
    Os,
    Kernel,
}

/// Every column, in table order (`MONITOR_COLUMNS`).
pub const MONITOR_COLUMNS: [MonitorColumn; 13] = [
    MonitorColumn::Latency,
    MonitorColumn::Cpu,
    MonitorColumn::Load,
    MonitorColumn::Memory,
    MonitorColumn::Swap,
    MonitorColumn::Disk,
    MonitorColumn::DiskIo,
    MonitorColumn::Network,
    MonitorColumn::Gpu,
    MonitorColumn::Uptime,
    MonitorColumn::Users,
    MonitorColumn::Os,
    MonitorColumn::Kernel,
];

/// The columns a new installation shows (`DEFAULT_MONITOR_COLUMNS`).
pub const DEFAULT_MONITOR_COLUMNS: [MonitorColumn; 7] = [
    MonitorColumn::Latency,
    MonitorColumn::Cpu,
    MonitorColumn::Load,
    MonitorColumn::Memory,
    MonitorColumn::Disk,
    MonitorColumn::DiskIo,
    MonitorColumn::Network,
];

/// What `DEFAULT_MONITOR_COLUMNS` was before preferences version 23.
pub const PREVIOUS_DEFAULT_MONITOR_COLUMNS: [&str; 8] = [
    "latency", "cpu", "load", "memory", "disk", "diskIo", "network", "uptime",
];

impl MonitorColumn {
    pub fn id(self) -> &'static str {
        match self {
            Self::Latency => "latency",
            Self::Cpu => "cpu",
            Self::Load => "load",
            Self::Memory => "memory",
            Self::Swap => "swap",
            Self::Disk => "disk",
            Self::DiskIo => "diskIo",
            Self::Network => "network",
            Self::Gpu => "gpu",
            Self::Uptime => "uptime",
            Self::Users => "users",
            Self::Os => "os",
            Self::Kernel => "kernel",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        MONITOR_COLUMNS.into_iter().find(|column| column.id() == id)
    }
}

/// `isMonitorColumnList`: known columns, each at most once.
pub fn is_monitor_column_list(value: &Value) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    let mut seen = std::collections::HashSet::new();
    items.iter().all(|item| {
        item.as_str()
            .and_then(MonitorColumn::parse)
            .is_some_and(|column| seen.insert(column))
    })
}

/// Turn a column on or off, keeping the table's order (`withMonitorColumn`).
pub fn with_monitor_column(
    columns: &[MonitorColumn],
    column: MonitorColumn,
    shown: bool,
) -> Vec<MonitorColumn> {
    MONITOR_COLUMNS
        .into_iter()
        .filter(|entry| {
            if *entry == column {
                shown
            } else {
                columns.contains(entry)
            }
        })
        .collect()
}

/// What a column sorts by, the host's name included (`MonitorSortKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MonitorSortKey {
    #[default]
    Host,
    Column(MonitorColumn),
}

impl MonitorSortKey {
    pub fn id(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Column(column) => column.id(),
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        if id == "host" {
            Some(Self::Host)
        } else {
            MonitorColumn::parse(id).map(Self::Column)
        }
    }
}

impl Serialize for MonitorSortKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for MonitorSortKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        Self::parse(&id).ok_or_else(|| serde::de::Error::custom("not a monitor column"))
    }
}

/// The column the host monitor is ordered by (`MonitorSort`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct MonitorSort {
    pub key: MonitorSortKey,
    pub descending: bool,
}

/// `DEFAULT_MONITOR_SORT`: by host name, from A.
pub const DEFAULT_MONITOR_SORT: MonitorSort = MonitorSort {
    key: MonitorSortKey::Host,
    descending: false,
};

/// `isMonitorSort`.
pub fn is_monitor_sort(value: &Value) -> bool {
    let Some(sort) = value.as_object() else {
        return false;
    };
    sort.get("descending").is_some_and(Value::is_boolean)
        && sort
            .get("key")
            .and_then(Value::as_str)
            .is_some_and(|key| MonitorSortKey::parse(key).is_some())
}

/// A header click: the same column turns around, another one starts with what one looks
/// for there, the busiest host first and names from A (`nextMonitorSort`).
pub fn next_monitor_sort(current: MonitorSort, key: MonitorSortKey) -> MonitorSort {
    if current.key == key {
        return MonitorSort {
            key,
            descending: !current.descending,
        };
    }
    let text = matches!(
        key,
        MonitorSortKey::Host
            | MonitorSortKey::Column(MonitorColumn::Os)
            | MonitorSortKey::Column(MonitorColumn::Kernel)
    );
    MonitorSort {
        key,
        descending: !text,
    }
}

/// `isMonitorInterval`: one of the offered intervals.
pub fn is_monitor_interval(value: &Value) -> bool {
    value.as_f64().is_some_and(|interval| {
        HOST_MONITOR_INTERVALS_MS
            .iter()
            .any(|&offered| f64::from(offered) == interval)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn column_lists_hold_known_columns_once() {
        assert!(is_monitor_column_list(&json!([])));
        assert!(is_monitor_column_list(&json!(["cpu", "diskIo", "kernel"])));
        assert!(!is_monitor_column_list(&json!(["cpu", "cpu"])));
        assert!(!is_monitor_column_list(&json!(["cpu", "temperature"])));
        assert!(!is_monitor_column_list(&json!("cpu")));
        for column in MONITOR_COLUMNS {
            assert_eq!(serde_json::to_value(column).unwrap(), json!(column.id()));
        }
        assert!(is_monitor_column_list(&json!(
            PREVIOUS_DEFAULT_MONITOR_COLUMNS
        )));
    }

    #[test]
    fn columns_turn_on_and_off_in_table_order() {
        assert_eq!(
            with_monitor_column(&[MonitorColumn::Disk], MonitorColumn::Cpu, true),
            [MonitorColumn::Cpu, MonitorColumn::Disk]
        );
        assert_eq!(
            with_monitor_column(&[MonitorColumn::Disk], MonitorColumn::Disk, false),
            []
        );
    }

    #[test]
    fn sorts_name_a_column_or_the_host() {
        assert!(is_monitor_sort(
            &json!({ "key": "host", "descending": false })
        ));
        assert!(is_monitor_sort(
            &json!({ "key": "diskIo", "descending": true })
        ));
        assert!(!is_monitor_sort(
            &json!({ "key": "owner", "descending": true })
        ));
        assert!(!is_monitor_sort(&json!({ "key": "cpu" })));
        assert!(!is_monitor_sort(&json!(null)));
        assert_eq!(
            serde_json::to_string(&DEFAULT_MONITOR_SORT).unwrap(),
            r#"{"key":"host","descending":false}"#
        );
        let cpu = MonitorSortKey::Column(MonitorColumn::Cpu);
        let first = next_monitor_sort(DEFAULT_MONITOR_SORT, cpu);
        assert_eq!(
            first,
            MonitorSort {
                key: cpu,
                descending: true
            }
        );
        assert!(!next_monitor_sort(first, cpu).descending);
        assert!(!next_monitor_sort(first, MonitorSortKey::Host).descending);
    }

    #[test]
    fn intervals_are_the_offered_ones() {
        assert!(is_monitor_interval(&json!(5000)));
        assert!(is_monitor_interval(&json!(60000.0)));
        assert!(!is_monitor_interval(&json!(1000)));
        assert!(!is_monitor_interval(&json!("5000")));
    }
}
