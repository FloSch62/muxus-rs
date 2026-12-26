//! The monitor's columns and the column it is ordered by, as the preferences keep them
//! (`monitorColumns`, `monitorSort`): the names and JSON of `client/src/host-monitor.ts`.
//!
//! The store's own module for these preferences has the same types under the same names;
//! once both are in one tree this file is a re-export of it.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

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

/// Shown until the user chooses: the numbers one watches, without the ones that cost
/// extra, and no more than a window of the default size has room for
/// (`DEFAULT_MONITOR_COLUMNS`).
pub const DEFAULT_MONITOR_COLUMNS: [MonitorColumn; 7] = [
    MonitorColumn::Latency,
    MonitorColumn::Cpu,
    MonitorColumn::Load,
    MonitorColumn::Memory,
    MonitorColumn::Disk,
    MonitorColumn::DiskIo,
    MonitorColumn::Network,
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
