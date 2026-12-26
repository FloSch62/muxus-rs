//! The hosts tab's table, kept free of the UI: what each column says for a host
//! and how a column sorts. Port of `client/src/hosts-table.ts`.

use std::borrow::Borrow;
use std::cmp::Ordering;

use chrono::{Local, NaiveDate, TimeZone};
use muxus_core::collate::base_numeric_compare;
use muxus_core::js::parse_timestamp;

use crate::hosts::managed::{
    ManagedHost, managed_host_address, managed_host_display_name, managed_host_key,
};
use crate::hosts::saved::jump_hop_label;
use crate::hosts::tree::folder_segments;
use crate::model::{SavedHostKind, SavedHostProfile, SavedHostSessionProfile};

pub use muxus_store::prefs::hosts_table_sort::{
    DEFAULT_HOSTS_TABLE_SORT, HOSTS_TABLE_COLUMNS, HostsTableColumn, HostsTableSort,
    is_hosts_table_sort, next_hosts_table_sort,
};

/// How a host connects: as an ssh_config alias, as one of the kinds a saved host has, or as
/// a WSL distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostKind {
    Ssh,
    Telnet,
    Serial,
    Rdp,
    Vnc,
    Gnmi,
    Netconf,
    Web,
    /// A WSL distribution listed as a host. No `ManagedHost` is one yet, so nothing is of
    /// this kind until the WSL hosts add theirs; the name is here for the lists that show it.
    Wsl,
}

/// Every kind with the name it is shown under, in the order lists and filters name them.
pub const HOST_KIND_LABELS: [(HostKind, &str); 9] = [
    (HostKind::Ssh, "SSH"),
    (HostKind::Telnet, "Telnet"),
    (HostKind::Serial, "Serial"),
    (HostKind::Rdp, "RDP"),
    (HostKind::Vnc, "VNC"),
    (HostKind::Gnmi, "gNMI"),
    (HostKind::Netconf, "NETCONF"),
    (HostKind::Web, "Web"),
    (HostKind::Wsl, "WSL"),
];

impl HostKind {
    /// `HOST_KIND_LABELS[kind]`: the table lists the kinds in the order they are declared in.
    pub fn label(self) -> &'static str {
        HOST_KIND_LABELS[self as usize].1
    }

    /// The kind as the TypeScript spells it, for keys made of it.
    pub fn id(self) -> &'static str {
        match self {
            HostKind::Ssh => "ssh",
            HostKind::Telnet => "telnet",
            HostKind::Serial => "serial",
            HostKind::Rdp => "rdp",
            HostKind::Vnc => "vnc",
            HostKind::Gnmi => "gnmi",
            HostKind::Netconf => "netconf",
            HostKind::Web => "web",
            HostKind::Wsl => "wsl",
        }
    }
}

impl From<SavedHostKind> for HostKind {
    fn from(kind: SavedHostKind) -> Self {
        match kind {
            SavedHostKind::Ssh => HostKind::Ssh,
            SavedHostKind::Telnet => HostKind::Telnet,
            SavedHostKind::Serial => HostKind::Serial,
            SavedHostKind::Rdp => HostKind::Rdp,
            SavedHostKind::Vnc => HostKind::Vnc,
            SavedHostKind::Gnmi => HostKind::Gnmi,
            SavedHostKind::Netconf => HostKind::Netconf,
            SavedHostKind::Web => HostKind::Web,
        }
    }
}

/// The connection kind a host opens with, whichever source it is saved in.
pub fn managed_host_kind(host: &ManagedHost) -> HostKind {
    match host {
        ManagedHost::Ssh(_) => HostKind::Ssh,
        ManagedHost::Profile(entry) => entry.kind.into(),
    }
}

/// When the host was last connected, in epoch milliseconds.
pub fn last_connected_time(host: &ManagedHost) -> Option<i64> {
    let at = host.metadata()?.last_connected_at.as_deref()?;
    parse_timestamp(at).map(|time| time.timestamp_millis())
}

/// The folder a host is filed in, as shown: `Production / Web`, or '' for none.
/// `below_depth` leaves out that many levels from the top.
pub fn host_folder_label(host: &ManagedHost, below_depth: usize) -> String {
    folder_segments(host.group())
        .into_iter()
        .skip(below_depth)
        .collect::<Vec<_>>()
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

/// What a column that sorts as text says for a row; none for the one that sorts by time.
fn text_cell(row: &HostsTableRow, column: HostsTableColumn) -> Option<&str> {
    Some(match column {
        HostsTableColumn::Name => &row.name,
        HostsTableColumn::Address => &row.address,
        HostsTableColumn::Folder => &row.folder,
        HostsTableColumn::Via => &row.via,
        HostsTableColumn::Kind => row.kind.label(),
        HostsTableColumn::LastUsed => return None,
    })
}

/// Rows in the order a sort asks for. Empty cells sink to the bottom in either
/// direction (a column of blanks above the values it was sorted for helps
/// nobody), and ties fall back to the name, so the order never looks random.
///
/// The rows are taken as they are held, owned or borrowed, and come back the same way.
pub fn sort_hosts_table_rows<R: Borrow<HostsTableRow>>(
    mut rows: Vec<R>,
    sort: HostsTableSort,
) -> Vec<R> {
    let Some(column) = sort.column else {
        return rows;
    };
    let directed = |order: Ordering| {
        if sort.descending {
            order.reverse()
        } else {
            order
        }
    };
    let by_name = |a: &HostsTableRow, b: &HostsTableRow| base_numeric_compare(&a.name, &b.name);
    rows.sort_by(|a, b| {
        let (a, b) = (a.borrow(), b.borrow());
        let (Some(left), Some(right)) = (text_cell(a, column), text_cell(b, column)) else {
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
    rows
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The calendar day a moment falls on in `zone`; none for a moment no calendar reaches.
fn day_of<Tz: TimeZone>(time: i64, zone: &Tz) -> Option<NaiveDate> {
    zone.timestamp_millis_opt(time)
        .single()
        .map(|at| at.date_naive())
}

/// Whole calendar days between two moments, in local time.
pub fn calendar_days_between(earlier: i64, later: i64) -> i64 {
    calendar_days_between_in(earlier, later, &Local)
}

/// `calendar_days_between` by the calendar of `zone`, so that what counts days can be
/// tested whatever the machine's time zone is. Each moment is read with the offset the zone
/// had then, so a change of the clocks between the two neither adds nor loses a day.
pub fn calendar_days_between_in<Tz: TimeZone>(earlier: i64, later: i64, zone: &Tz) -> i64 {
    match (day_of(earlier, zone), day_of(later, zone)) {
        (Some(earlier), Some(later)) => (later - earlier).num_days(),
        _ => later.div_euclid(DAY_MS) - earlier.div_euclid(DAY_MS),
    }
}

/// "Today", "Yesterday", "5 days ago", "3 weeks ago", "2 months ago", "Never".
pub fn format_last_used(time: Option<i64>, now: i64) -> String {
    format_last_used_in(time, now, &Local)
}

/// `format_last_used` by the calendar of `zone`.
pub fn format_last_used_in<Tz: TimeZone>(time: Option<i64>, now: i64, zone: &Tz) -> String {
    let Some(time) = time else {
        return "Never".into();
    };
    let days = calendar_days_between_in(time, now, zone).max(0);
    if days == 0 {
        return "Today".into();
    }
    if days == 1 {
        return "Yesterday".into();
    }
    if days < 14 {
        return format!("{days} days ago");
    }
    if days < 60 {
        return format!("{} weeks ago", days / 7);
    }
    if days < 365 {
        return format!("{} months ago", days / 30);
    }
    let years = days / 365;
    if years == 1 {
        "A year ago".into()
    } else {
        format!("{years} years ago")
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use serde_json::json;

    use super::*;
    use crate::hosts::test_support::ssh_host;
    use crate::model::HostMetadata;

    #[derive(Default)]
    struct SshOptions<'a> {
        group: Option<&'a str>,
        last_connected_at: Option<&'a str>,
        proxy_jump: &'a [&'a str],
    }

    fn ssh_host_with(alias: &str, options: SshOptions<'_>) -> ManagedHost {
        let mut entry = ssh_host(alias, options.group);
        entry.resolved.proxy_jump = options
            .proxy_jump
            .iter()
            .map(|hop| hop.to_string())
            .collect();
        if let Some(at) = options.last_connected_at {
            entry
                .metadata
                .get_or_insert_with(|| HostMetadata {
                    profile_id: format!("ssh-{alias}"),
                    ..Default::default()
                })
                .last_connected_at = Some(at.into());
        }
        ManagedHost::ssh(entry)
    }

    fn telnet_host(name: &str) -> ManagedHost {
        let entry = json!({
            "id": name,
            "kind": "telnet",
            "name": name,
            "profile": { "kind": "telnet", "host": format!("{name}.example.test"), "port": 23 },
            "metadata": { "profileId": name, "connectCount": 0 },
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
        });
        ManagedHost::profile(serde_json::from_value(entry).expect("a saved host"))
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

    // describe: what a table row says

    #[test]
    fn reads_the_kind_the_folder_and_the_jump_route_of_a_host() {
        let host = ssh_host_with(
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
        let loose = ssh_host_with("loose", SshOptions::default());
        assert_eq!(host_folder_label(&loose, 0), "");
        assert_eq!(host_jump_route(&host, None), "bastion → edge");
        let direct = ssh_host_with("direct", SshOptions::default());
        assert_eq!(host_jump_route(&direct, None), "");
    }

    #[test]
    fn names_every_kind_in_the_order_it_is_declared_in() {
        for (index, (kind, label)) in HOST_KIND_LABELS.into_iter().enumerate() {
            assert_eq!(kind as usize, index);
            assert_eq!(kind.label(), label);
        }
        assert_eq!(HostKind::Gnmi.label(), "gNMI");
        assert_eq!(HostKind::Wsl.label(), "WSL");
        assert_eq!(HostKind::Netconf.id(), "netconf");
    }

    // describe: sorting the table

    fn hosts() -> Vec<ManagedHost> {
        vec![
            ssh_host_with(
                "web-10",
                SshOptions {
                    group: Some("Production/Web"),
                    last_connected_at: Some("2026-11-20T10:00:00Z"),
                    ..Default::default()
                },
            ),
            ssh_host_with(
                "web-2",
                SshOptions {
                    group: Some("Production/Web"),
                    ..Default::default()
                },
            ),
            telnet_host("console"),
            ssh_host_with(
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
        let sorted = sort_hosts_table_rows(rows(&hosts()), DEFAULT_HOSTS_TABLE_SORT);
        assert_eq!(names(&sorted), ["web-10", "web-2", "console", "build"]);
    }

    #[test]
    fn sorts_names_the_way_people_count() {
        let sorted = sort_hosts_table_rows(rows(&hosts()), sort(HostsTableColumn::Name, false));
        assert_eq!(names(&sorted), ["build", "console", "web-2", "web-10"]);
    }

    #[test]
    fn sinks_empty_cells_to_the_bottom_in_either_direction() {
        let ascending =
            sort_hosts_table_rows(rows(&hosts()), sort(HostsTableColumn::Folder, false));
        let descending =
            sort_hosts_table_rows(rows(&hosts()), sort(HostsTableColumn::Folder, true));
        assert_eq!(names(&ascending), ["build", "web-2", "web-10", "console"]);
        assert_eq!(names(&descending), ["web-2", "web-10", "build", "console"]);
    }

    #[test]
    fn puts_hosts_never_connected_after_every_one_that_was() {
        let newest = sort_hosts_table_rows(rows(&hosts()), sort(HostsTableColumn::LastUsed, true));
        assert_eq!(names(&newest), ["web-10", "build", "console", "web-2"]);
        let oldest = sort_hosts_table_rows(rows(&hosts()), sort(HostsTableColumn::LastUsed, false));
        assert_eq!(names(&oldest), ["build", "web-10", "console", "web-2"]);
    }

    #[test]
    fn sorts_rows_that_are_only_borrowed() {
        let rows = rows(&hosts());
        let sorted =
            sort_hosts_table_rows(rows.iter().collect(), sort(HostsTableColumn::Kind, true));
        let names: Vec<&str> = sorted.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["console", "build", "web-2", "web-10"]);
    }

    // describe: clicking a column header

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

    // describe: a saved sort

    #[test]
    fn is_accepted_only_in_a_shape_the_table_knows() {
        assert!(is_hosts_table_sort(&json!({ "descending": false })));
        assert!(is_hosts_table_sort(
            &json!({ "column": "address", "descending": true })
        ));
        assert!(!is_hosts_table_sort(
            &json!({ "column": "owner", "descending": true })
        ));
        assert!(!is_hosts_table_sort(&json!({ "column": "name" })));
        assert!(!is_hosts_table_sort(&json!(null)));
        assert_eq!(HOSTS_TABLE_COLUMNS.len(), 6);
    }

    // describe: when a host was last used

    /// The tests' own time zone, whatever the machine's is.
    fn zone() -> FixedOffset {
        FixedOffset::east_opt(2 * 60 * 60).expect("an offset")
    }

    /// A moment by the clock of `zone()`, with months counted from 1.
    fn at(year: i32, month: u32, day: u32, hour: u32) -> i64 {
        zone()
            .with_ymd_and_hms(year, month, day, hour, 0, 0)
            .single()
            .expect("a moment")
            .timestamp_millis()
    }

    #[test]
    fn counts_calendar_days_not_hours() {
        let now = at(2026, 11, 21, 15);
        let last_used = |time| format_last_used_in(time, now, &zone());
        assert_eq!(last_used(None), "Never");
        assert_eq!(last_used(Some(at(2026, 11, 21, 1))), "Today");
        assert_eq!(last_used(Some(at(2026, 11, 20, 23))), "Yesterday");
        assert_eq!(last_used(Some(at(2026, 11, 16, 12))), "5 days ago");
        assert_eq!(last_used(Some(at(2026, 10, 31, 12))), "3 weeks ago");
        assert_eq!(last_used(Some(at(2026, 7, 1, 12))), "4 months ago");
        assert_eq!(last_used(Some(at(2025, 7, 1, 12))), "A year ago");
        assert_eq!(last_used(Some(at(2023, 7, 1, 12))), "3 years ago");
    }

    #[test]
    fn counts_the_days_of_the_zone_it_is_given() {
        // 23:00 and 01:00 two hours later: one day apart by this clock, the same day in UTC.
        let (evening, night) = (at(2026, 11, 20, 23), at(2026, 11, 21, 1));
        assert_eq!(calendar_days_between_in(evening, night, &zone()), 1);
        assert_eq!(calendar_days_between_in(evening, night, &chrono::Utc), 0);
        assert_eq!(calendar_days_between_in(night, evening, &zone()), -1);
    }

    #[test]
    fn counts_in_local_time_unless_told_otherwise() {
        // What holds in every time zone: the same moment is the same day.
        let now = at(2026, 11, 21, 15);
        assert_eq!(calendar_days_between(now, now), 0);
        assert_eq!(format_last_used(Some(now), now), "Today");
        assert_eq!(format_last_used(None, now), "Never");
    }

    #[test]
    fn reads_when_a_host_was_last_connected() {
        let connected = |at| {
            last_connected_time(&ssh_host_with(
                "web",
                SshOptions {
                    last_connected_at: at,
                    ..Default::default()
                },
            ))
        };
        assert_eq!(connected(None), None);
        assert_eq!(connected(Some("")), None);
        assert_eq!(connected(Some("not a date")), None);
        assert_eq!(
            connected(Some("2026-11-20T10:00:00.000Z")),
            Some(at(2026, 11, 20, 12))
        );
    }
}
