//! The hosts tab's table, kept free of the view: what each column says for a
//! host and how a column sorts. Port of `client/src/hosts-table.ts`.

use std::cmp::Ordering;

use chrono::{Local, NaiveTime, TimeZone};
use muxus_core::collate::base_numeric_compare;
use muxus_core::js::parse_timestamp;

use super::sort::{HostsTableColumn, HostsTableSort};
use crate::hosts::managed::{
    ManagedHost, managed_host_address, managed_host_display_name, managed_host_key,
};
use crate::hosts::saved::jump_hop_label;
use crate::hosts::tree::folder_segments;
use crate::model::{SavedHostKind, SavedHostProfile, SavedHostSessionProfile};

/// The connection kind a host opens with: `'ssh' | SavedHostProfile['kind']`,
/// which is every saved host kind.
pub type HostKind = SavedHostKind;

/// The kinds in `HOST_KIND_LABELS` order, which is the order of the kind filters.
pub const HOST_KINDS: [HostKind; 8] = [
    HostKind::Ssh,
    HostKind::Telnet,
    HostKind::Serial,
    HostKind::Rdp,
    HostKind::Vnc,
    HostKind::Gnmi,
    HostKind::Netconf,
    HostKind::Web,
];

/// `HOST_KIND_LABELS`.
pub fn host_kind_label(kind: HostKind) -> &'static str {
    match kind {
        HostKind::Ssh => "SSH",
        HostKind::Telnet => "Telnet",
        HostKind::Serial => "Serial",
        HostKind::Rdp => "RDP",
        HostKind::Vnc => "VNC",
        HostKind::Gnmi => "gNMI",
        HostKind::Netconf => "NETCONF",
        HostKind::Web => "Web",
    }
}

/// The connection kind a host opens with, whichever source it is saved in.
pub fn managed_host_kind(host: &ManagedHost) -> HostKind {
    match host {
        ManagedHost::Ssh(_) => HostKind::Ssh,
        ManagedHost::Profile(entry) => entry.kind,
    }
}

/// When the host was last connected, in epoch milliseconds.
pub fn last_connected_time(host: &ManagedHost) -> Option<i64> {
    let at = host.metadata()?.last_connected_at.as_deref()?;
    parse_timestamp(at).map(|time| time.timestamp_millis())
}

/// The folder a host is filed in, as shown: `Production / Web`, or '' for none.
pub fn host_folder_label(host: &ManagedHost, below_depth: usize) -> String {
    folder_segments(host.group())
        .get(below_depth..)
        .unwrap_or_default()
        .join(" / ")
}

/// The hosts or gateway a connection goes through first: `bastion`, `a → b`, or ''.
pub fn host_jump_route(host: &ManagedHost, saved_profiles: Option<&[SavedHostProfile]>) -> String {
    let entry = match host {
        ManagedHost::Ssh(entry) => return entry.resolved.proxy_jump.join(" → "),
        ManagedHost::Profile(entry) => entry,
    };
    let gateway = match &entry.profile {
        SavedHostSessionProfile::Ssh(profile) => {
            return profile
                .proxy_jump
                .iter()
                .flatten()
                .map(|hop| jump_hop_label(hop, saved_profiles))
                .collect::<Vec<_>>()
                .join(" → ");
        }
        SavedHostSessionProfile::Rdp(profile) => &profile.ssh_gateway,
        SavedHostSessionProfile::Vnc(profile) => &profile.ssh_gateway,
        SavedHostSessionProfile::Gnmi(profile) => &profile.ssh_gateway,
        SavedHostSessionProfile::Netconf(profile) => &profile.ssh_gateway,
        SavedHostSessionProfile::Web(profile) => &profile.ssh_gateway,
        SavedHostSessionProfile::Telnet(_) | SavedHostSessionProfile::Serial(_) => {
            return String::new();
        }
    };
    gateway
        .as_ref()
        .map(|gateway| gateway.target.clone())
        .unwrap_or_default()
}

/// One row of the table: the host and what each column says for it.
#[derive(Clone, Debug, PartialEq)]
pub struct HostsTableRow {
    pub key: String,
    pub host: ManagedHost,
    pub name: String,
    pub address: String,
    pub folder: String,
    pub via: String,
    pub kind: HostKind,
    pub last_used: Option<i64>,
}

impl HostsTableRow {
    /// The text a column sorts by; `None` for last used, which sorts by time.
    fn text(&self, column: HostsTableColumn) -> Option<&str> {
        match column {
            HostsTableColumn::Name => Some(&self.name),
            HostsTableColumn::Address => Some(&self.address),
            HostsTableColumn::Folder => Some(&self.folder),
            HostsTableColumn::Via => Some(&self.via),
            HostsTableColumn::Kind => Some(host_kind_label(self.kind)),
            HostsTableColumn::LastUsed => None,
        }
    }
}

pub fn hosts_table_row(
    host: &ManagedHost,
    saved_profiles: Option<&[SavedHostProfile]>,
) -> HostsTableRow {
    HostsTableRow {
        key: managed_host_key(host),
        host: host.clone(),
        name: managed_host_display_name(host).to_string(),
        address: managed_host_address(host),
        folder: host_folder_label(host, 0),
        via: host_jump_route(host, saved_profiles),
        kind: managed_host_kind(host),
        last_used: last_connected_time(host),
    }
}

/// Rows in the order a sort asks for. Empty cells sink to the bottom in either
/// direction — a column of blanks above the values it was sorted for helps
/// nobody — and ties fall back to the name, so the order never looks random.
pub fn sort_hosts_table_rows(rows: &[HostsTableRow], sort: HostsTableSort) -> Vec<HostsTableRow> {
    let mut sorted = rows.to_vec();
    let Some(column) = sort.column else {
        return sorted;
    };
    let directed = |order: Ordering| {
        if sort.descending {
            order.reverse()
        } else {
            order
        }
    };
    let by_name = |a: &HostsTableRow, b: &HostsTableRow| base_numeric_compare(&a.name, &b.name);
    sorted.sort_by(|a, b| {
        let (Some(left), Some(right)) = (a.text(column), b.text(column)) else {
            return match (a.last_used, b.last_used) {
                (left, right) if left == right => by_name(a, b),
                (None, _) => Ordering::Greater,
                (_, None) => Ordering::Less,
                (Some(left), Some(right)) => directed(left.cmp(&right)),
            };
        };
        if left == right {
            return by_name(a, b);
        }
        if left.is_empty() {
            return Ordering::Greater;
        }
        if right.is_empty() {
            return Ordering::Less;
        }
        directed(base_numeric_compare(left, right)).then_with(|| by_name(a, b))
    });
    sorted
}

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// Local midnight of the day `time` falls on, in epoch milliseconds.
fn start_of_day(time: i64) -> i64 {
    let Some(moment) = Local.timestamp_millis_opt(time).earliest() else {
        return time;
    };
    let day = moment.date_naive();
    // `setHours(0, 0, 0, 0)` lands after the gap where a clock change skips midnight.
    [0, 1]
        .into_iter()
        .filter_map(|hour| NaiveTime::from_hms_opt(hour, 0, 0))
        .find_map(|midnight| {
            Local
                .from_local_datetime(&day.and_time(midnight))
                .earliest()
        })
        .map_or(time, |midnight| midnight.timestamp_millis())
}

/// Whole calendar days between two moments, in local time.
pub fn calendar_days_between(earlier: i64, later: i64) -> i64 {
    // `Math.round`: halves round up.
    ((start_of_day(later) - start_of_day(earlier)) as f64 / DAY_MS + 0.5).floor() as i64
}

/// "Today", "Yesterday", "5 days ago", "3 weeks ago", "2 months ago", "Never".
pub fn format_last_used(time: Option<i64>, now: i64) -> String {
    let Some(time) = time else {
        return "Never".into();
    };
    let days = calendar_days_between(time, now).max(0);
    match days {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..14 => format!("{days} days ago"),
        14..60 => format!("{} weeks ago", days / 7),
        60..365 => format!("{} months ago", days / 30),
        _ => match days / 365 {
            1 => "A year ago".into(),
            years => format!("{years} years ago"),
        },
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Local, TimeZone};
    use serde_json::json;

    use super::*;
    use crate::features::hosts_tab::sort::{
        DEFAULT_HOSTS_TABLE_SORT, is_hosts_table_sort, next_hosts_table_sort,
    };
    use crate::hosts::test_support::ROOT;
    use crate::model::{HostMetadata, ResolvedHostSettings, SshHostEntry, TelnetProfile};

    #[derive(Default)]
    struct SshOptions<'a> {
        group: Option<&'a str>,
        last_connected_at: Option<&'a str>,
        proxy_jump: &'a [&'a str],
    }

    fn ssh_host(alias: &str, options: SshOptions<'_>) -> ManagedHost {
        ManagedHost::ssh(SshHostEntry {
            alias: alias.into(),
            aliases: vec![alias.into()],
            file: ROOT.into(),
            resolved: ResolvedHostSettings {
                hostname: format!("{alias}.example.test"),
                port: 22,
                proxy_jump: options
                    .proxy_jump
                    .iter()
                    .map(|hop| hop.to_string())
                    .collect(),
                ..Default::default()
            },
            metadata: Some(HostMetadata {
                profile_id: format!("ssh-{alias}"),
                group: options.group.map(Into::into),
                last_connected_at: options.last_connected_at.map(Into::into),
                ..Default::default()
            }),
            description: None,
            options: Default::default(),
        })
    }

    fn telnet_host(name: &str) -> ManagedHost {
        ManagedHost::profile(SavedHostProfile {
            id: name.into(),
            kind: SavedHostKind::Telnet,
            name: name.into(),
            profile: SavedHostSessionProfile::Telnet(TelnetProfile {
                profile_id: None,
                host: format!("{name}.example.test"),
                port: 23,
            }),
            metadata: HostMetadata::default(),
            created_at: String::new(),
            updated_at: String::new(),
        })
    }

    fn rows(hosts: &[ManagedHost]) -> Vec<HostsTableRow> {
        hosts
            .iter()
            .map(|host| hosts_table_row(host, None))
            .collect()
    }

    fn names(sorted: &[HostsTableRow]) -> Vec<&str> {
        sorted.iter().map(|row| row.name.as_str()).collect()
    }

    fn sort(column: HostsTableColumn, descending: bool) -> HostsTableSort {
        HostsTableSort {
            column: Some(column),
            descending,
        }
    }

    // what a table row says

    #[test]
    fn reads_the_kind_the_folder_and_the_jump_route_of_a_host() {
        let host = ssh_host(
            "db-01",
            SshOptions {
                group: Some("Production/Data"),
                proxy_jump: &["bastion", "edge"],
                ..Default::default()
            },
        );
        assert_eq!(managed_host_kind(&host), HostKind::Ssh);
        assert_eq!(managed_host_kind(&telnet_host("console")), HostKind::Telnet);
        assert_eq!(host_folder_label(&host, 0), "Production / Data");
        assert_eq!(host_folder_label(&host, 1), "Data");
        assert_eq!(
            host_folder_label(&ssh_host("loose", SshOptions::default()), 0),
            ""
        );
        assert_eq!(host_jump_route(&host, None), "bastion → edge");
        assert_eq!(
            host_jump_route(&ssh_host("direct", SshOptions::default()), None),
            ""
        );
    }

    // sorting the table

    fn sorting_hosts() -> Vec<ManagedHost> {
        vec![
            ssh_host(
                "web-10",
                SshOptions {
                    group: Some("Production/Web"),
                    last_connected_at: Some("2026-11-20T10:00:00Z"),
                    ..Default::default()
                },
            ),
            ssh_host(
                "web-2",
                SshOptions {
                    group: Some("Production/Web"),
                    ..Default::default()
                },
            ),
            telnet_host("console"),
            ssh_host(
                "build",
                SshOptions {
                    group: Some("Lab"),
                    last_connected_at: Some("2026-11-01T10:00:00Z"),
                    ..Default::default()
                },
            ),
        ]
    }

    #[test]
    fn keeps_the_given_order_while_no_column_is_picked() {
        let sorted = sort_hosts_table_rows(&rows(&sorting_hosts()), DEFAULT_HOSTS_TABLE_SORT);
        assert_eq!(names(&sorted), ["web-10", "web-2", "console", "build"]);
    }

    #[test]
    fn sorts_names_the_way_people_count() {
        let sorted =
            sort_hosts_table_rows(&rows(&sorting_hosts()), sort(HostsTableColumn::Name, false));
        assert_eq!(names(&sorted), ["build", "console", "web-2", "web-10"]);
    }

    #[test]
    fn sinks_empty_cells_to_the_bottom_in_either_direction() {
        let all = rows(&sorting_hosts());
        let ascending = sort_hosts_table_rows(&all, sort(HostsTableColumn::Folder, false));
        let descending = sort_hosts_table_rows(&all, sort(HostsTableColumn::Folder, true));
        assert_eq!(names(&ascending), ["build", "web-2", "web-10", "console"]);
        assert_eq!(names(&descending), ["web-2", "web-10", "build", "console"]);
    }

    #[test]
    fn puts_hosts_never_connected_after_every_one_that_was() {
        let all = rows(&sorting_hosts());
        let newest = sort_hosts_table_rows(&all, sort(HostsTableColumn::LastUsed, true));
        let oldest = sort_hosts_table_rows(&all, sort(HostsTableColumn::LastUsed, false));
        assert_eq!(names(&newest), ["web-10", "build", "console", "web-2"]);
        assert_eq!(names(&oldest), ["build", "web-10", "console", "web-2"]);
    }

    // clicking a column header

    #[test]
    fn goes_ascending_descending_then_back_to_the_folders() {
        let first = next_hosts_table_sort(DEFAULT_HOSTS_TABLE_SORT, HostsTableColumn::Name);
        assert_eq!(first, sort(HostsTableColumn::Name, false));
        let second = next_hosts_table_sort(first, HostsTableColumn::Name);
        assert_eq!(second, sort(HostsTableColumn::Name, true));
        assert_eq!(
            next_hosts_table_sort(second, HostsTableColumn::Name),
            DEFAULT_HOSTS_TABLE_SORT
        );
    }

    #[test]
    fn starts_last_used_with_the_newest() {
        let first = next_hosts_table_sort(DEFAULT_HOSTS_TABLE_SORT, HostsTableColumn::LastUsed);
        assert_eq!(first, sort(HostsTableColumn::LastUsed, true));
        assert_eq!(
            next_hosts_table_sort(first, HostsTableColumn::LastUsed),
            sort(HostsTableColumn::LastUsed, false)
        );
    }

    #[test]
    fn starts_over_on_another_column() {
        assert_eq!(
            next_hosts_table_sort(sort(HostsTableColumn::Name, true), HostsTableColumn::Kind),
            sort(HostsTableColumn::Kind, false)
        );
    }

    // a saved sort

    #[test]
    fn a_saved_sort_is_accepted_only_in_a_shape_the_table_knows() {
        assert!(is_hosts_table_sort(&json!({ "descending": false })));
        assert!(is_hosts_table_sort(
            &json!({ "column": "address", "descending": true })
        ));
        assert!(!is_hosts_table_sort(
            &json!({ "column": "owner", "descending": true })
        ));
        assert!(!is_hosts_table_sort(&json!({ "column": "name" })));
        assert!(!is_hosts_table_sort(&json!(null)));
    }

    // when a host was last used

    #[test]
    fn counts_calendar_days_not_hours() {
        // `new Date(year, month, day, hour)`: local time, months counted from 0.
        let at = |year: i32, month: u32, day: u32, hour: u32| {
            Local
                .with_ymd_and_hms(year, month + 1, day, hour, 0, 0)
                .earliest()
                .unwrap()
                .timestamp_millis()
        };
        let now = at(2026, 10, 21, 15);
        assert_eq!(format_last_used(None, now), "Never");
        assert_eq!(format_last_used(Some(at(2026, 10, 21, 1)), now), "Today");
        assert_eq!(
            format_last_used(Some(at(2026, 10, 20, 23)), now),
            "Yesterday"
        );
        assert_eq!(
            format_last_used(Some(at(2026, 10, 16, 12)), now),
            "5 days ago"
        );
        assert_eq!(
            format_last_used(Some(at(2026, 9, 31, 12)), now),
            "3 weeks ago"
        );
        assert_eq!(
            format_last_used(Some(at(2026, 6, 1, 12)), now),
            "4 months ago"
        );
        assert_eq!(
            format_last_used(Some(at(2025, 6, 1, 12)), now),
            "A year ago"
        );
        assert_eq!(
            format_last_used(Some(at(2023, 6, 1, 12)), now),
            "3 years ago"
        );
    }
}
