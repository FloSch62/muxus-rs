//! Every icon a host can be given, with the words the picker finds it by.
//! Port of `client/src/host-icon-catalog.ts`.

use std::sync::LazyLock;

use crate::hosts::search::{matches_tokens, search_tokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostIconSection {
    General,
    Os,
    Platform,
    Network,
    Cloud,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostIconEntry {
    /// Stored with the host, so an id never changes once it has shipped.
    pub id: &'static str,
    pub label: &'static str,
    pub section: HostIconSection,
    /// Other words a search finds it by.
    pub keywords: Option<&'static str>,
}

pub const HOST_ICON_SECTIONS: [(HostIconSection, &str); 5] = [
    (HostIconSection::General, "General"),
    (HostIconSection::Os, "Operating systems"),
    (HostIconSection::Platform, "Platforms"),
    (HostIconSection::Network, "Network"),
    (HostIconSection::Cloud, "Cloud"),
];

const fn entry(
    id: &'static str,
    label: &'static str,
    section: HostIconSection,
    keywords: Option<&'static str>,
) -> HostIconEntry {
    HostIconEntry {
        id,
        label,
        section,
        keywords,
    }
}

use HostIconSection::{Cloud, General, Network, Os, Platform};

/// Every icon a host can be given, in the order the picker lists them. The
/// general ones are drawn like the rest of the app's icons; the others are the
/// marks of what a host runs, drawn in one color so a host's color tints them
/// the same way.
pub const HOST_ICONS: &[HostIconEntry] = &[
    entry("server", "Server", General, Some("host machine")),
    entry("database", "Database", General, Some("db sql")),
    entry("storage", "Storage", General, Some("nas disk san")),
    entry("cloud", "Cloud", General, None),
    entry("container", "Container", General, None),
    entry("vm", "Virtual machine", General, Some("vm hypervisor")),
    entry("cluster", "Cluster", General, Some("node")),
    entry("router", "Router", General, Some("gateway")),
    entry("switch", "Switch", General, Some("ethernet")),
    entry("firewall", "Firewall", General, Some("security shield")),
    entry("load-balancer", "Load balancer", General, Some("proxy")),
    entry("network", "Network", General, Some("lan")),
    entry("wireless", "Wireless", General, Some("wifi access point")),
    entry("vpn", "VPN", General, Some("tunnel")),
    entry("bastion", "Bastion", General, Some("jump host key gateway")),
    entry("secure", "Secure", General, Some("lock")),
    entry("desktop", "Desktop", General, Some("workstation pc")),
    entry("laptop", "Laptop", General, Some("notebook")),
    entry("phone", "Phone", General, Some("mobile")),
    entry("terminal", "Terminal", General, Some("shell console")),
    entry("serial", "Serial", General, Some("usb console")),
    entry("web", "Web", General, Some("site internet")),
    entry("board", "Board", General, Some("embedded sbc")),
    entry("chip", "Chip", General, Some("cpu gpu embedded")),
    entry("sensor", "Sensor", General, Some("iot telemetry")),
    entry("camera", "Camera", General, Some("video")),
    entry("printer", "Printer", General, None),
    entry("media", "Media", General, Some("tv")),
    entry("game", "Game server", General, Some("gaming")),
    entry("mail", "Mail", General, Some("email")),
    entry("backup", "Backup", General, None),
    entry("monitoring", "Monitoring", General, Some("metrics health")),
    entry("code", "Development", General, Some("dev code build")),
    entry("lab", "Lab", General, Some("science test")),
    entry("home", "Home", General, Some("house")),
    entry("star", "Star", General, Some("favorite")),
    entry("linux", "Linux", Os, Some("tux")),
    entry("windows", "Windows", Os, Some("microsoft")),
    entry("macos", "macOS", Os, Some("apple mac darwin")),
    entry("ubuntu", "Ubuntu", Os, Some("linux")),
    entry("debian", "Debian", Os, Some("linux")),
    entry("arch", "Arch Linux", Os, None),
    entry("fedora", "Fedora", Os, Some("linux")),
    entry("redhat", "Red Hat", Os, Some("rhel linux")),
    entry("centos", "CentOS", Os, Some("linux")),
    entry("rocky", "Rocky Linux", Os, None),
    entry("alma", "AlmaLinux", Os, None),
    entry("opensuse", "openSUSE", Os, Some("linux")),
    entry("suse", "SUSE", Os, Some("sles linux")),
    entry("alpine", "Alpine Linux", Os, None),
    entry("nixos", "NixOS", Os, Some("linux")),
    entry("gentoo", "Gentoo", Os, Some("linux")),
    entry("manjaro", "Manjaro", Os, Some("linux")),
    entry("mint", "Linux Mint", Os, None),
    entry("kali", "Kali Linux", Os, None),
    entry("popos", "Pop!_OS", Os, Some("pop os system76 linux")),
    entry("void", "Void Linux", Os, None),
    entry("endeavouros", "EndeavourOS", Os, Some("linux")),
    entry("cachyos", "CachyOS", Os, Some("linux")),
    entry("slackware", "Slackware", Os, Some("linux")),
    entry("raspberrypi", "Raspberry Pi", Os, Some("raspbian linux")),
    entry("freebsd", "FreeBSD", Os, Some("bsd")),
    entry("android", "Android", Os, None),
    entry("docker", "Docker", Platform, Some("container")),
    entry("kubernetes", "Kubernetes", Platform, Some("k8s")),
    entry("proxmox", "Proxmox", Platform, Some("pve hypervisor")),
    entry("openstack", "OpenStack", Platform, None),
    entry("openshift", "OpenShift", Platform, Some("okd")),
    entry("rancher", "Rancher", Platform, None),
    entry("k3s", "K3s", Platform, Some("kubernetes")),
    entry("talos", "Talos", Platform, Some("kubernetes")),
    entry("nutanix", "Nutanix", Platform, Some("hypervisor")),
    entry("qemu", "QEMU", Platform, Some("kvm hypervisor")),
    entry("truenas", "TrueNAS", Platform, Some("freenas storage")),
    entry("unraid", "Unraid", Platform, Some("nas storage")),
    entry(
        "homeassistant",
        "Home Assistant",
        Platform,
        Some("hass smart home"),
    ),
    entry("cisco", "Cisco", Network, Some("ios nx-os")),
    entry("nokia", "Nokia", Network, Some("sros srl")),
    entry("mikrotik", "MikroTik", Network, Some("routeros")),
    entry("ubiquiti", "Ubiquiti", Network, Some("unifi edgeos")),
    entry("fortinet", "Fortinet", Network, Some("fortigate fortios")),
    entry("paloalto", "Palo Alto Networks", Network, Some("pan-os")),
    entry("huawei", "Huawei", Network, Some("vrp")),
    entry("tplink", "TP-Link", Network, Some("omada")),
    entry("openwrt", "OpenWrt", Network, None),
    entry("pfsense", "pfSense", Network, Some("firewall")),
    entry("opnsense", "OPNsense", Network, Some("firewall")),
    entry("tailscale", "Tailscale", Network, Some("vpn")),
    entry("wireguard", "WireGuard", Network, Some("vpn")),
    entry("aws", "AWS", Cloud, Some("amazon ec2")),
    entry("azure", "Azure", Cloud, Some("microsoft")),
    entry("googlecloud", "Google Cloud", Cloud, Some("gcp")),
    entry("digitalocean", "DigitalOcean", Cloud, Some("droplet")),
    entry("hetzner", "Hetzner", Cloud, None),
    entry("ovh", "OVHcloud", Cloud, None),
    entry("akamai", "Akamai", Cloud, Some("linode")),
    entry("vultr", "Vultr", Cloud, None),
    entry("scaleway", "Scaleway", Cloud, None),
    entry("cloudflare", "Cloudflare", Cloud, None),
];

/// The catalog entry behind a stored icon id; none for an id this build does not know.
pub fn host_icon_entry(id: Option<&str>) -> Option<&'static HostIconEntry> {
    HOST_ICONS.iter().find(|entry| Some(entry.id) == id)
}

static SEARCH_TEXT: LazyLock<Vec<String>> = LazyLock::new(|| {
    HOST_ICONS
        .iter()
        .map(|entry| {
            format!(
                "{} {} {}",
                entry.label,
                entry.id,
                entry.keywords.unwrap_or("")
            )
            .to_lowercase()
        })
        .collect()
});

/// The icons a query finds, in catalog order; all of them for an empty query.
pub fn search_host_icons(query: &str) -> Vec<&'static HostIconEntry> {
    let normalized = query.trim().to_lowercase();
    let tokens = search_tokens(&normalized);
    HOST_ICONS
        .iter()
        .zip(SEARCH_TEXT.iter())
        .filter(|(_, text)| matches_tokens(text, &tokens))
        .map(|(entry, _)| entry)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn ids(section: Option<HostIconSection>) -> Vec<&'static str> {
        HOST_ICONS
            .iter()
            .filter(|icon| section.is_none_or(|section| icon.section == section))
            .map(|icon| icon.id)
            .collect()
    }

    fn found(query: &str) -> Vec<&'static str> {
        search_host_icons(query)
            .into_iter()
            .map(|icon| icon.id)
            .collect()
    }

    /// The server's `/^[a-z][a-z0-9-]{0,63}$/`.
    fn accepted_id(id: &str) -> bool {
        let mut chars = id.chars();
        chars.next().is_some_and(|first| first.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && id.len() <= 64
    }

    #[test]
    fn lists_every_icon_once_under_an_id_the_server_accepts() {
        assert_eq!(
            ids(None).into_iter().collect::<HashSet<_>>().len(),
            HOST_ICONS.len()
        );
        for id in ids(None) {
            assert!(accepted_id(id), "{id}");
        }
    }

    #[test]
    fn carries_the_99_icons_of_the_typescript_catalog() {
        assert_eq!(HOST_ICONS.len(), 99);
        assert_eq!(ids(Some(General)).len(), 36);
        assert_eq!(HOST_ICONS.len() - ids(Some(General)).len(), 63);
    }

    #[test]
    fn files_every_icon_in_a_section_the_picker_shows() {
        let sections: HashSet<_> = HOST_ICON_SECTIONS.iter().map(|(id, _)| *id).collect();
        for icon in HOST_ICONS {
            assert!(sections.contains(&icon.section), "{}", icon.id);
        }
    }

    #[test]
    fn resolves_a_stored_id_and_nothing_for_one_it_does_not_know() {
        assert_eq!(
            host_icon_entry(Some("ubuntu")).map(|e| e.label),
            Some("Ubuntu")
        );
        assert_eq!(host_icon_entry(Some("not-an-icon")), None);
        assert_eq!(host_icon_entry(None), None);
        assert_eq!(host_icon_entry(Some("")), None);
    }

    #[test]
    fn lists_everything_in_catalog_order_for_an_empty_query() {
        let all: Vec<&HostIconEntry> = HOST_ICONS.iter().collect();
        assert_eq!(search_host_icons(""), all);
        assert_eq!(search_host_icons("   "), all);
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
