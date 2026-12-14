//! Which drawing a host shows, as the name of an icon under `assets/icons`
//! for [`muxus_ui::icon::icon`]. Port of the pure parts of
//! `client/src/components/host-icon.tsx`.
//!
//! The logos (`host-<id>.svg`, see `hack/extract_host_icons.mjs`) are embedded
//! like every other icon, so unlike the client there is no chunk to wait for:
//! a logo the catalog lists is always there to draw.

use std::borrow::Cow;
use std::collections::HashMap;

use muxus_core::js::Patch;

use super::catalog::{HostIconSection, host_icon_entry};
use crate::hosts::ManagedHost;
use crate::model::{ProfileKind, SavedHostProfile, SessionProfile, SshHostEntry, SshProfile};
use crate::sidebar::kind_icon::host_kind_icon_name;

/// The general icons of the catalog (`catalog.rs` names them for the picker),
/// by the Material icon or glyph that draws each.
pub const GENERAL_HOST_ICONS: &[(&str, &str)] = &[
    ("server", "DnsOutlined"),
    ("database", "HostDatabase"),
    ("storage", "StorageOutlined"),
    ("cloud", "CloudOutlined"),
    ("container", "ViewInArOutlined"),
    ("vm", "LayersOutlined"),
    ("cluster", "HubOutlined"),
    ("router", "RouterOutlined"),
    ("switch", "SettingsEthernetOutlined"),
    ("firewall", "ShieldOutlined"),
    ("load-balancer", "CallSplitOutlined"),
    ("network", "LanOutlined"),
    ("wireless", "WifiOutlined"),
    ("vpn", "VpnLockOutlined"),
    ("bastion", "KeyOutlined"),
    ("secure", "LockOutlined"),
    ("desktop", "DesktopWindowsOutlined"),
    ("laptop", "LaptopOutlined"),
    ("phone", "SmartphoneOutlined"),
    ("terminal", "TerminalOutlined"),
    ("serial", "UsbOutlined"),
    ("web", "PublicOutlined"),
    ("board", "DeveloperBoardOutlined"),
    ("chip", "MemoryOutlined"),
    ("sensor", "SensorsOutlined"),
    ("camera", "VideocamOutlined"),
    ("printer", "PrintOutlined"),
    ("media", "TvOutlined"),
    ("game", "SportsEsportsOutlined"),
    ("mail", "MailOutlined"),
    ("backup", "BackupOutlined"),
    ("monitoring", "MonitorHeartOutlined"),
    ("code", "CodeOutlined"),
    ("lab", "ScienceOutlined"),
    ("home", "HomeOutlined"),
    ("star", "StarBorderOutlined"),
];

/// The asset name of a logo, `host-<id>`.
pub fn host_logo_icon_name(id: &str) -> String {
    format!("host-{id}")
}

/// The icon a host shows: the one chosen for it, or the icon of its connection
/// kind when none was chosen. An id that is not a general icon is taken for a
/// logo, and one this build has no art for shows the kind icon as well.
pub fn host_icon_name(icon: Option<&str>, kind: ProfileKind) -> Cow<'static, str> {
    let Some(icon) = icon.filter(|icon| !icon.is_empty()) else {
        return Cow::Borrowed(host_kind_icon_name(kind));
    };
    if let Some((_, name)) = GENERAL_HOST_ICONS.iter().find(|(id, _)| *id == icon) {
        return Cow::Borrowed(name);
    }
    match host_icon_entry(Some(icon)) {
        Some(entry) if entry.section != HostIconSection::General => {
            Cow::Owned(host_logo_icon_name(entry.id))
        }
        _ => Cow::Borrowed(host_kind_icon_name(kind)),
    }
}

/// The icon of a listed host (`managedHostIcon`).
pub fn managed_host_icon_name(host: &ManagedHost) -> Cow<'static, str> {
    host_icon_name(
        host.metadata()
            .and_then(|metadata| metadata.icon.as_deref()),
        host.kind(),
    )
}

/// What a draft, the organize dialog or bulk edit sends for the icon chosen in
/// the picker: `icon ?? null`, so "Default" clears the stored id. An id the
/// picker does not know is sent back unchanged, as it was read.
pub fn host_icon_patch(icon: Option<&str>) -> Patch<String> {
    match icon {
        Some(icon) => Patch::Set(icon.to_owned()),
        None => Patch::Clear,
    }
}

/// The icon chosen for each listed host, by the key a session finds its host
/// with (`chosenHostIcons`): `ssh:<alias>` for every alias of an ssh_config
/// host, `profile:<id>` for a saved host.
pub fn chosen_host_icons(
    hosts: &[SshHostEntry],
    profiles: &[SavedHostProfile],
) -> HashMap<String, String> {
    let mut by_host = HashMap::new();
    for host in hosts {
        let Some(icon) = host
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.icon.as_deref())
            .filter(|icon| !icon.is_empty())
        else {
            continue;
        };
        for alias in &host.aliases {
            by_host.insert(format!("ssh:{alias}"), icon.to_owned());
        }
    }
    for profile in profiles {
        if let Some(icon) = profile
            .metadata
            .icon
            .as_deref()
            .filter(|icon| !icon.is_empty())
        {
            by_host.insert(format!("profile:{}", profile.id), icon.to_owned());
        }
    }
    by_host
}

/// The icon of the host a session was opened from, for tabs and session lists
/// (`useSessionHostIcon`). It is read from the host lists rather than copied
/// onto the tab, so giving a host another icon changes its open sessions too.
pub fn session_host_icon_name(
    profile: &SessionProfile,
    chosen: &HashMap<String, String>,
) -> Cow<'static, str> {
    let icon = if let Some(profile_id) = profile.profile_id() {
        chosen.get(&format!("profile:{profile_id}"))
    } else if let SessionProfile::Ssh(SshProfile {
        target, use_config, ..
    }) = profile
        && *use_config != Some(false)
    {
        chosen.get(&format!("ssh:{target}"))
    } else {
        None
    };
    host_icon_name(icon.map(String::as_str), profile.kind())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::host_icons::catalog::HOST_ICONS;
    use crate::hosts::test_support::ssh_host;
    use crate::model::{HostMetadata, SavedHostSessionProfile, TelnetProfile, ssh_profile};
    use muxus_ui::assets::Assets;
    use muxus_ui::gpui_kit::AssetSource;

    fn sorted(mut ids: Vec<String>) -> Vec<String> {
        ids.sort();
        ids
    }

    fn asset(name: &str) -> Option<String> {
        Assets
            .load(&format!("icons/{name}.svg"))
            .unwrap()
            .map(|data| String::from_utf8(data.into_owned()).unwrap())
    }

    #[test]
    fn has_a_drawing_for_every_general_icon_and_no_drawing_nobody_can_pick() {
        let drawn = GENERAL_HOST_ICONS
            .iter()
            .map(|(id, _)| id.to_string())
            .collect();
        let general = HOST_ICONS
            .iter()
            .filter(|icon| icon.section == HostIconSection::General)
            .map(|icon| icon.id.to_string())
            .collect();
        assert_eq!(sorted(drawn), sorted(general));
        for (id, name) in GENERAL_HOST_ICONS {
            assert!(
                asset(name).is_some(),
                "{id}: icons/{name}.svg is not embedded"
            );
        }
    }

    #[test]
    fn has_the_vendored_art_for_every_logo_and_no_art_nobody_can_pick() {
        let art = Assets
            .list("icons/host-")
            .unwrap()
            .into_iter()
            .map(|path| {
                path.strip_prefix("icons/host-")
                    .and_then(|name| name.strip_suffix(".svg"))
                    .unwrap()
                    .to_string()
            })
            .collect();
        let logos = HOST_ICONS
            .iter()
            .filter(|icon| icon.section != HostIconSection::General)
            .map(|icon| icon.id.to_string())
            .collect();
        assert_eq!(sorted(art), sorted(logos));
    }

    /// The client's `/^[Mm][\d\s.,a-zA-Z-]+$/` over each vendored path.
    #[test]
    fn draws_each_vendored_path_in_the_24px_box_the_icons_share() {
        let names = HOST_ICONS
            .iter()
            .filter(|icon| icon.section != HostIconSection::General)
            .map(|icon| host_logo_icon_name(icon.id))
            .chain(["HostDatabase".to_string()]);
        for name in names {
            let svg = asset(&name).unwrap();
            assert!(svg.contains(r#"viewBox="0 0 24 24""#), "{name}");
            let d = svg
                .split(r#" d=""#)
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            assert_eq!(svg.matches("<path").count(), 1, "{name}");
            assert!(d.starts_with(['M', 'm']), "{name}");
            assert!(
                d.chars()
                    .all(|c| c.is_ascii_alphanumeric() || " \t\n.,-".contains(c)),
                "{name}"
            );
        }
    }

    #[test]
    fn shows_the_kind_icon_when_none_was_chosen() {
        assert_eq!(host_icon_name(None, ProfileKind::Ssh), "DnsOutlined");
        assert_eq!(host_icon_name(Some(""), ProfileKind::Serial), "UsbOutlined");
        assert_eq!(
            host_icon_name(None, ProfileKind::Rdp),
            "DesktopWindowsOutlined"
        );
    }

    #[test]
    fn draws_a_general_icon_with_its_glyph_and_a_logo_with_its_mark() {
        assert_eq!(
            host_icon_name(Some("switch"), ProfileKind::Ssh),
            "SettingsEthernetOutlined"
        );
        assert_eq!(
            host_icon_name(Some("database"), ProfileKind::Ssh),
            "HostDatabase"
        );
        assert_eq!(
            host_icon_name(Some("ubuntu"), ProfileKind::Telnet),
            "host-ubuntu"
        );
    }

    #[test]
    fn falls_back_to_the_kind_icon_for_an_id_this_build_has_no_art_for() {
        assert_eq!(
            host_icon_name(Some("not-an-icon"), ProfileKind::Telnet),
            "LanguageOutlined"
        );
        assert_eq!(
            host_icon_name(Some("not-an-icon"), ProfileKind::Vnc),
            "ScreenShareOutlined"
        );
    }

    #[test]
    fn writes_the_chosen_id_and_clears_it_for_default() {
        assert_eq!(host_icon_patch(Some("cisco")), Patch::Set("cisco".into()));
        assert_eq!(
            host_icon_patch(Some("not-an-icon")),
            Patch::Set("not-an-icon".into())
        );
        assert_eq!(host_icon_patch(None), Patch::Clear);
    }

    fn with_icon(mut host: SshHostEntry, icon: &str) -> SshHostEntry {
        host.metadata = Some(HostMetadata {
            profile_id: format!("ssh-{}", host.alias),
            icon: Some(icon.into()),
            ..Default::default()
        });
        host
    }

    fn telnet(id: &str, icon: Option<&str>) -> SavedHostProfile {
        let profile = SavedHostSessionProfile::Telnet(TelnetProfile {
            profile_id: Some(id.into()),
            host: "switch.example.test".into(),
            port: 23,
        });
        SavedHostProfile {
            id: id.into(),
            kind: profile.kind(),
            name: id.into(),
            profile,
            metadata: HostMetadata {
                profile_id: id.into(),
                icon: icon.map(Into::into),
                ..Default::default()
            },
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn draws_a_listed_host_with_its_icon_or_its_kind() {
        let ssh = ManagedHost::ssh(with_icon(ssh_host("web", None), "ubuntu"));
        assert_eq!(managed_host_icon_name(&ssh), "host-ubuntu");
        let plain = ManagedHost::ssh(ssh_host("db", None));
        assert_eq!(managed_host_icon_name(&plain), "DnsOutlined");
        let saved = ManagedHost::profile(telnet("t1", None));
        assert_eq!(managed_host_icon_name(&saved), "LanguageOutlined");
        let saved = ManagedHost::profile(telnet("t2", Some("cisco")));
        assert_eq!(managed_host_icon_name(&saved), "host-cisco");
    }

    #[test]
    fn finds_a_sessions_icon_by_the_host_it_was_opened_from() {
        let mut host = with_icon(ssh_host("web", None), "debian");
        host.aliases.push("web-alt".into());
        let chosen = chosen_host_icons(
            &[host, ssh_host("db", None)],
            &[telnet("t1", Some("cisco")), telnet("t2", None)],
        );
        assert_eq!(chosen.len(), 3);
        assert_eq!(
            session_host_icon_name(&ssh_profile("web-alt"), &chosen),
            "host-debian"
        );
        assert_eq!(
            session_host_icon_name(&ssh_profile("db"), &chosen),
            "DnsOutlined"
        );

        let SessionProfile::Ssh(mut direct) = ssh_profile("web") else {
            unreachable!()
        };
        direct.use_config = Some(false);
        let direct = SessionProfile::Ssh(direct);
        assert_eq!(session_host_icon_name(&direct, &chosen), "DnsOutlined");

        let saved = telnet("t1", None).profile.session_profile().unwrap();
        assert_eq!(session_host_icon_name(&saved, &chosen), "host-cisco");
        let saved = telnet("t2", None).profile.session_profile().unwrap();
        assert_eq!(session_host_icon_name(&saved, &chosen), "LanguageOutlined");
    }
}
