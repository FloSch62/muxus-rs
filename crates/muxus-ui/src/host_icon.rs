//! `client/src/host-icon-catalog.ts` and `components/host-icon.tsx`: the icon
//! a host can be given instead of the one of its connection kind.
//!
//! The catalog lists every such icon in the order the picker shows them: 36
//! general ones, drawn like the rest of the app's icons, and 63 marks of what
//! a host runs (operating systems, platforms, network vendors, clouds), drawn
//! in one color so that a host's color tints them the same way. An icon is
//! stored with its host by its id, so an id never changes once it has
//! shipped.
//!
//! The table and the marks' artwork are generated from the client
//! (`hack/extract_host_icons.mts`); see `ATTRIBUTION.md` for where the marks
//! come from.

use gpui_kit::{Hsla, Svg};

use crate::icon::icon;

mod catalog;

pub use catalog::{HOST_ICON_SECTIONS, HOST_ICONS};

/// The groups the picker lists the icons in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostIconSection {
    General,
    Os,
    Platform,
    Network,
    Cloud,
}

impl HostIconSection {
    /// The section's id in the client (`'general'`, `'os'`, …).
    pub fn id(self) -> &'static str {
        self.row().1
    }

    /// The heading the picker gives the section.
    pub fn label(self) -> &'static str {
        self.row().2
    }

    fn row(self) -> &'static (HostIconSection, &'static str, &'static str) {
        HOST_ICON_SECTIONS
            .iter()
            .find(|(section, _, _)| *section == self)
            .expect("every section is listed")
    }
}

/// One icon of the catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostIconEntry {
    /// Stored with the host, so an id never changes once it has shipped.
    pub id: &'static str,
    pub label: &'static str,
    pub section: HostIconSection,
    /// Other words a search finds it by, or nothing.
    pub keywords: &'static str,
    /// The drawing, by its name under `assets/icons` ([`crate::icon::icon`]).
    pub asset: &'static str,
}

impl HostIconEntry {
    /// A general icon, drawn like the rest of the app's icons, rather than a mark.
    pub fn is_general(&self) -> bool {
        self.section == HostIconSection::General
    }
}

/// The catalog entry behind a stored icon id; none for an id this build does not know.
pub fn host_icon_entry(id: Option<&str>) -> Option<&'static HostIconEntry> {
    let id = id?;
    HOST_ICONS.iter().find(|entry| entry.id == id)
}

/// The icons a query finds, in catalog order; all of them for an empty query.
/// Every word of the query has to be in the icon's label, id or keywords,
/// whatever the case.
pub fn search_host_icons(query: &str) -> Vec<&'static HostIconEntry> {
    let query = query.trim().to_lowercase();
    let tokens: Vec<&str> = query.split_whitespace().collect();
    HOST_ICONS
        .iter()
        .filter(|entry| {
            let text = format!("{} {} {}", entry.label, entry.id, entry.keywords).to_lowercase();
            tokens.iter().all(|token| text.contains(token))
        })
        .collect()
}

/// The drawing of the icon chosen for a host, by its name under
/// `assets/icons`; none when no icon was chosen or this build has no art for it.
pub fn host_icon_asset(chosen: Option<&str>) -> Option<&'static str> {
    host_icon_entry(chosen).map(|entry| entry.asset)
}

/// `hostIcon(icon, kind)`: the icon a host shows at `size` px in `color`: the
/// one chosen for it, or `kind_icon` (the icon of its connection kind, by its
/// name under `assets/icons`) when none was chosen or this build does not
/// know the id.
pub fn host_icon(chosen: Option<&str>, kind_icon: &str, size: f32, color: Hsla) -> Svg {
    icon(host_icon_asset(chosen).unwrap_or(kind_icon), size, color)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui_kit::AssetSource;

    use super::*;

    fn ids(section: Option<HostIconSection>) -> Vec<&'static str> {
        HOST_ICONS
            .iter()
            .filter(|icon| section.is_none_or(|section| icon.section == section))
            .map(|icon| icon.id)
            .collect()
    }

    fn found(query: &str) -> Vec<&'static str> {
        search_host_icons(query)
            .iter()
            .map(|icon| icon.id)
            .collect()
    }

    fn drawing(asset: &str) -> Option<String> {
        let file = crate::assets::Assets
            .load(&format!("icons/{asset}.svg"))
            .ok()
            .flatten()?;
        Some(String::from_utf8_lossy(&file).into_owned())
    }

    #[test]
    fn lists_every_icon_once_under_an_id_the_server_accepts() {
        let all = ids(None);
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len());
        for id in all {
            // `^[a-z][a-z0-9-]{0,63}$`
            let mut letters = id.chars();
            assert!(
                letters
                    .next()
                    .is_some_and(|first| first.is_ascii_lowercase()),
                "{id}"
            );
            assert!(
                letters.all(|l| l.is_ascii_lowercase() || l.is_ascii_digit() || l == '-'),
                "{id}"
            );
            assert!(id.len() <= 64, "{id}");
        }
    }

    #[test]
    fn has_the_36_general_icons_and_the_63_marks_of_0_16() {
        assert_eq!(HOST_ICONS.len(), 99);
        let count = |section| ids(Some(section)).len();
        assert_eq!(count(HostIconSection::General), 36);
        assert_eq!(
            count(HostIconSection::Os)
                + count(HostIconSection::Platform)
                + count(HostIconSection::Network)
                + count(HostIconSection::Cloud),
            63
        );
        let sections: Vec<&str> = HOST_ICON_SECTIONS.iter().map(|(_, id, _)| *id).collect();
        assert_eq!(sections, ["general", "os", "platform", "network", "cloud"]);
        assert_eq!(HostIconSection::Os.label(), "Operating systems");
        assert_eq!(HostIconSection::Platform.id(), "platform");
    }

    #[test]
    fn has_a_drawing_for_every_icon_in_the_24px_box_the_icons_share() {
        for icon in &HOST_ICONS {
            let svg = drawing(icon.asset).unwrap_or_else(|| panic!("no drawing for {}", icon.id));
            assert!(svg.contains(r#"viewBox="0 0 24 24""#), "{}", icon.id);
            assert!(
                svg.contains("<path d=\"M") || svg.contains("<path d=\"m"),
                "{}",
                icon.id
            );
            // A general icon is one of the app's own; a mark has its own art.
            assert_eq!(
                icon.asset.starts_with("host-"),
                !icon.is_general(),
                "{}",
                icon.id
            );
        }
    }

    #[test]
    fn has_no_art_nobody_can_pick() {
        let marks: HashSet<String> = HOST_ICONS
            .iter()
            .filter(|icon| !icon.is_general())
            .map(|icon| format!("icons/{}.svg", icon.asset))
            .collect();
        let bundled: HashSet<String> = crate::assets::Assets
            .list("icons/host-")
            .unwrap()
            .into_iter()
            .map(|name| name.to_string())
            .collect();
        assert_eq!(bundled, marks);
    }

    #[test]
    fn resolves_a_stored_id_and_nothing_for_one_it_does_not_know() {
        assert_eq!(
            host_icon_entry(Some("ubuntu")).map(|icon| icon.label),
            Some("Ubuntu")
        );
        assert_eq!(host_icon_entry(Some("not-an-icon")), None);
        assert_eq!(host_icon_entry(None), None);
        assert_eq!(host_icon_asset(Some("server")), Some("DnsOutlined"));
        assert_eq!(host_icon_asset(Some("database")), Some("HostDatabase"));
        assert_eq!(host_icon_asset(Some("ubuntu")), Some("host-ubuntu"));
        assert_eq!(host_icon_asset(Some("not-an-icon")), None);
    }

    #[test]
    fn lists_everything_in_catalog_order_for_an_empty_query() {
        assert_eq!(found(""), ids(None));
        assert_eq!(found("   "), ids(None));
    }

    #[test]
    fn matches_the_label_whatever_the_case() {
        assert_eq!(found("UBUN"), ["ubuntu"]);
        assert_eq!(found("raspberry pi"), ["raspberrypi"]);
    }

    #[test]
    fn finds_an_icon_by_the_other_names_it_goes_by() {
        assert_eq!(found("k8s"), ["kubernetes"]);
        assert_eq!(found("rhel"), ["redhat"]);
        let nas = found("nas");
        for id in ["storage", "truenas", "unraid"] {
            assert!(nas.contains(&id), "{id}");
        }
    }

    #[test]
    fn finds_every_linux_distribution_under_linux() {
        let linux = found("linux");
        for id in ["linux", "ubuntu", "debian", "arch", "fedora", "alpine"] {
            assert!(linux.contains(&id), "{id}");
        }
        assert!(!linux.contains(&"windows"));
        assert!(!linux.contains(&"freebsd"));
    }

    #[test]
    fn needs_every_word_of_the_query() {
        assert_eq!(found("linux mint"), ["mint"]);
        assert!(found("linux windows").is_empty());
    }
}
