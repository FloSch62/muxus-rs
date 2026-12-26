//! `components/SidebarSection.tsx`: how the sidebar opens hosts and files, what it looks
//! for on hosts, the checking of Nokia SR configs and the source control view.

use muxus_core::api::OpenSshMetadataPatch;
use muxus_core::js::Patch;
use muxus_store::prefs::state::{
    ENVIRONMENT_REFRESH_SECONDS, FileOpenGesture, SOURCE_CONTROL_REFRESH_SECONDS,
    SidebarOpenGesture,
};
use muxus_ui::gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
};
use muxus_ui::theme::{ActiveTheme, Status, Theme};
use muxus_ui::widgets::Chip;

use super::super::js::number_to_string;
use super::super::texts;
use super::kit::{group, page, row, secondary_text};
use super::window::SettingsWindow;
use crate::hosts::managed::{
    ManagedHost, ManagedHostRef, managed_host_display_name, managed_host_key, managed_host_ref,
};
use crate::model::{ProfileKind, SavedHostProfile, SshHostEntry};

/// A host git is never run on (`OffHost`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OffHost {
    pub key: String,
    pub label: String,
    /// The sidebar host that carries the choice; none for an address that was typed,
    /// which the preferences list.
    pub host: Option<ManagedHostRef>,
}

/// The sidebar's SSH hosts whose own source control choice is off.
pub fn managed_off_hosts(ssh_hosts: &[SshHostEntry], saved: &[SavedHostProfile]) -> Vec<OffHost> {
    ssh_hosts
        .iter()
        .cloned()
        .map(ManagedHost::ssh)
        .chain(saved.iter().cloned().map(ManagedHost::profile))
        .filter(|host| host.kind() == ProfileKind::Ssh)
        .filter(|host| host.metadata().and_then(|metadata| metadata.source_control) == Some(false))
        .map(|host| OffHost {
            key: managed_host_key(&host),
            label: managed_host_display_name(&host).to_string(),
            host: Some(managed_host_ref(&host)),
        })
        .collect()
}

fn gesture_options() -> Vec<(String, String)> {
    vec![
        ("click".into(), "Single click".into()),
        ("double-click".into(), "Double-click".into()),
    ]
}

fn refresh_choices(values: &[u32], manual: &str) -> Vec<(String, String)> {
    texts::refresh_options(values, manual)
        .into_iter()
        .map(|(seconds, text)| (seconds.to_string(), text))
        .collect()
}

impl SettingsWindow {
    /// Read the sidebar's hosts for "Hosts without source control".
    pub fn load_source_control_hosts(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        self.fetch(
            cx,
            async move {
                let config = backend.ssh_config().await?;
                let saved = backend.saved_hosts().await?;
                Ok((config.hosts, saved.profiles))
            },
            |this, result, _| {
                if let Ok((ssh_hosts, saved)) = result {
                    this.data.source_control_off = managed_off_hosts(&ssh_hosts, &saved);
                }
            },
        );
    }

    /// `turnOn`: a sidebar host follows Settings again; a typed address leaves the list.
    fn turn_source_control_on(&mut self, host: &OffHost, cx: &mut Context<Self>) {
        let Some(reference) = host.host.clone() else {
            let key = host.key.clone();
            self.set_prefs(cx, |p| {
                p.source_control_off_hosts.retain(|other| other.key != key)
            });
            return;
        };
        let backend = self.backend.clone();
        let patch = OpenSshMetadataPatch {
            source_control: Patch::Clear,
            ..Default::default()
        };
        self.fetch(
            cx,
            async move {
                match reference {
                    ManagedHostRef::Ssh { alias } => backend
                        .patch_ssh_host_metadata(&alias, patch)
                        .await
                        .map(|_| ()),
                    ManagedHostRef::Profile { id } => backend
                        .patch_saved_host_metadata(&id, patch)
                        .await
                        .map(|_| ()),
                }
            },
            |this, result, cx| match result {
                Ok(()) => this.load_source_control_hosts(cx),
                Err(error) => this.show_toast(Status::Error, error.to_string(), cx),
            },
        );
    }

    /// `SourceControlOffHosts`: every host git is never run on, each removable.
    fn source_control_off_hosts(
        &mut self,
        theme: &Theme,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hosts: Vec<OffHost> = self
            .data
            .source_control_off
            .iter()
            .cloned()
            .chain(
                self.prefs(cx)
                    .source_control_off_hosts
                    .iter()
                    .map(|host| OffHost {
                        key: host.key.clone(),
                        label: host.label.clone(),
                        host: None,
                    }),
            )
            .collect();
        if hosts.is_empty() {
            return secondary_text(theme, "None");
        }
        let mut chips = div().flex().flex_wrap().gap(px(6.));
        for (index, host) in hosts.into_iter().enumerate() {
            let mut chip = Chip::new(host.label.clone());
            if disabled {
                chip = chip.opacity(theme.palette.action.disabled_opacity);
            } else {
                chip = chip.on_delete(
                    SharedString::from(format!("source-control-off-{index}")),
                    "CancelRounded",
                    None,
                    cx.listener(move |this, _, _, cx| this.turn_source_control_on(&host, cx)),
                );
            }
            chips = chips.child(chip);
        }
        chips.into_any_element()
    }

    pub fn sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let prefs = self.prefs(cx).clone();
        let gesture = self.select_row(
            &theme,
            "Open hosts with",
            Some("With double-click, a single click selects a host, as in a file manager. Local terminals open the same way, and Enter opens either way."),
            "sidebar-open-gesture",
            220.,
            gesture_options(),
            match prefs.sidebar_open_gesture {
                SidebarOpenGesture::Click => "click",
                SidebarOpenGesture::DoubleClick => "double-click",
            },
            cx,
            |this, value, _, cx| {
                let gesture = if value == "double-click" {
                    SidebarOpenGesture::DoubleClick
                } else {
                    SidebarOpenGesture::Click
                };
                this.set_prefs(cx, |p| p.sidebar_open_gesture = gesture);
            },
        );
        let discover = self.switch_row(
            &theme,
            "settings-discover-environments",
            "Find containers, clusters and VMs",
            Some("When an SSH session connects, and for this computer when Muxus starts, ask docker, podman, kubectl, pvesh and virsh what runs there, and count it beside the host. Hosts that cannot run commands, such as routers, are never asked."),
            prefs.discover_environments,
            |p, value| p.discover_environments = value,
        );
        let refresh = self.select_row(
            &theme,
            "Refresh containers, clusters and VMs",
            Some("How often hosts with a connected session, and this computer, are asked again. The host editor can switch finding them on or off for one host."),
            "settings-environment-refresh",
            220.,
            refresh_choices(&ENVIRONMENT_REFRESH_SECONDS, "Only when connecting"),
            &number_to_string(prefs.environment_refresh_seconds),
            cx,
            |this, value, _, cx| {
                if let Ok(seconds) = value.parse::<f64>() {
                    this.set_prefs(cx, |p| p.environment_refresh_seconds = seconds);
                }
            },
        );
        let files = self.select_row(
            &theme,
            "Open files and folders with",
            Some("A single click shows a file in a temporary tab that the next file takes over; a double-click keeps it. With double-click, a single click only selects, as in a file manager. Ctrl-click and Shift-click select either way."),
            "file-browser-open-gesture",
            220.,
            gesture_options(),
            match prefs.file_browser_open_gesture {
                FileOpenGesture::Click => "click",
                FileOpenGesture::DoubleClick => "double-click",
            },
            cx,
            |this, value, _, cx| {
                let gesture = if value == "double-click" {
                    FileOpenGesture::DoubleClick
                } else {
                    FileOpenGesture::Click
                };
                this.set_prefs(cx, |p| p.file_browser_open_gesture = gesture);
            },
        );
        // `SrLanguageDownloads` is the editor's: it knows what srpls keeps here.
        let downloads = match super::super::hooks::settings_hooks(cx).sr_language_downloads {
            Some(downloads) => downloads(window, cx),
            None => secondary_text(&theme, "Could not read what is downloaded."),
        };
        let source_control = prefs.source_control_enabled;
        let source_refresh = self.row_select(
            &theme,
            "settings-source-control-refresh",
            220.,
            refresh_choices(&SOURCE_CONTROL_REFRESH_SECONDS, "Only when asked"),
            &number_to_string(prefs.source_control_refresh_seconds),
            !source_control,
            cx,
            |this, value, _, cx| {
                if let Ok(seconds) = value.parse::<f64>() {
                    this.set_prefs(cx, |p| p.source_control_refresh_seconds = seconds);
                }
            },
        );
        let off_hosts = self.source_control_off_hosts(&theme, !source_control, cx);
        page(
            &theme,
            "Sidebar & files",
            Some(secondary_text(
                &theme,
                "How the sidebar opens hosts and files, what it looks for on hosts, and its source control view.",
            )),
            vec![
                group("Hosts")
                    .row(gesture)
                    .row(discover)
                    .row(refresh)
                    .render(&theme),
                group("File browser").row(files).render(&theme),
                group("Nokia SR configs")
                    .row(self.switch_row(
                        &theme,
                        "settings-sr-language",
                        "Check SR OS and SR Linux configs",
                        Some("Config files of Nokia routers open with completions, descriptions and checks against the YANG models of their release, from the srpls language server. Nothing is downloaded until the editor asks you; a running check of SR OS holds about half a gigabyte of memory and stops three minutes after the last such file closes."),
                        prefs.sr_language_server,
                        |p, value| p.sr_language_server = value,
                    ))
                    .row(
                        row(&theme, "Downloaded for checking")
                            .description_text(
                                &theme,
                                "Remove the models of a release you no longer need; they download again when a file asks for them.",
                            )
                            .stacked()
                            .control(downloads)
                            .render(),
                    )
                    .render(&theme),
                group("Source control")
                    .row(self.switch_row(
                        &theme,
                        "settings-source-control",
                        "Show source control",
                        Some("Show the active session\u{2019}s git repositories in the sidebar. The icon counts changed files even when the view is closed."),
                        source_control,
                        |p, value| p.source_control_enabled = value,
                    ))
                    .row(
                        row(&theme, "Read repositories on SSH hosts")
                            .disabled(&theme, "Read repositories on SSH hosts", !source_control)
                            .description_text(
                                &theme,
                                "Run git on the hosts SSH sessions are connected to, over the session's own connection. Off, only this computer's folders are read. Hosts that cannot run commands, such as routers, are never asked.",
                            )
                            .control(self.pref_switch(
                                "settings-source-control-remote",
                                prefs.source_control_remote,
                                !source_control,
                                |p, value| p.source_control_remote = value,
                            ))
                            .render(),
                    )
                    .row(
                        row(&theme, "Refresh source control")
                            .disabled(&theme, "Refresh source control", !source_control)
                            .description_text(
                                &theme,
                                "How often to refresh the view and its badge while the window has focus. Choose Only when asked to skip checks while the view is closed.",
                            )
                            .control(source_refresh)
                            .render(),
                    )
                    .row(
                        row(&theme, "Hosts without source control")
                            .disabled(&theme, "Hosts without source control", !source_control)
                            .description_text(
                                &theme,
                                "Hosts git is never run on. Turn one off from its menu in the source control view or in its editor, under Advanced; remove it here to follow this page again.",
                            )
                            .stacked()
                            .control(off_hosts)
                            .render(),
                    )
                    .render(&theme),
            ],
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_choices_of_the_refresh_selects() {
        assert_eq!(
            refresh_choices(&ENVIRONMENT_REFRESH_SECONDS, "Only when connecting"),
            [
                ("0".to_string(), "Only when connecting".to_string()),
                ("15".into(), "Every 15 seconds".into()),
                ("30".into(), "Every 30 seconds".into()),
                ("60".into(), "Every minute".into()),
                ("120".into(), "Every 2 minutes".into()),
                ("300".into(), "Every 5 minutes".into()),
            ]
        );
        assert_eq!(
            refresh_choices(&SOURCE_CONTROL_REFRESH_SECONDS, "Only when asked")
                .into_iter()
                .map(|(_, text)| text)
                .collect::<Vec<_>>(),
            [
                "Only when asked",
                "Every 5 seconds",
                "Every 10 seconds",
                "Every 30 seconds",
                "Every minute",
            ]
        );
    }
}
