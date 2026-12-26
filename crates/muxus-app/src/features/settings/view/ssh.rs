//! `components/SshSection.tsx`: where new hosts are saved, what a new session reports,
//! how connections stay up and come back, X11 forwarding (`x11.rs`) and which program
//! opens ssh:// links (`desktop/links_view.rs`).

use muxus_store::prefs::state::NewSshHostStorage;
use muxus_ui::gpui_kit::{AnyElement, Context, IntoElement, Window};
use muxus_ui::theme::ActiveTheme;

use super::super::js::number_to_string;
use super::super::texts;
use super::kit::{group, page, secondary_text};
use super::window::SettingsWindow;

impl SettingsWindow {
    pub fn ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let prefs = self.prefs(cx).clone();
        let storage = self.select_row(
            &theme,
            "Save new SSH hosts in",
            Some("The host editor starts with this choice, and each new host can still pick the other. OpenSSH config also works with ssh in any terminal."),
            "new-ssh-host-storage",
            220.,
            vec![
                ("muxus".into(), "Muxus app data only".into()),
                ("openssh".into(), "OpenSSH config".into()),
            ],
            match prefs.new_ssh_host_storage {
                NewSshHostStorage::Muxus => "muxus",
                NewSshHostStorage::Openssh => "openssh",
            },
            cx,
            |this, value, _, cx| {
                let storage = if value == "muxus" {
                    NewSshHostStorage::Muxus
                } else {
                    NewSshHostStorage::Openssh
                };
                this.set_prefs(cx, |p| p.new_ssh_host_storage = storage);
            },
        );
        let keepalive = self.select_row(
            &theme,
            "SSH keepalive interval",
            Some("Keeps idle SSH connections alive through firewalls and NAT. A host's ServerAliveInterval takes precedence; changes apply on reconnect."),
            "ssh-keepalive",
            290.,
            texts::keepalive_options(prefs.ssh_keepalive_interval_seconds)
                .into_iter()
                .map(|(value, text)| (number_to_string(value), text))
                .collect(),
            &number_to_string(prefs.ssh_keepalive_interval_seconds),
            cx,
            |this, value, _, cx| {
                if let Ok(seconds) = value.parse::<f64>() {
                    this.set_prefs(cx, |p| p.ssh_keepalive_interval_seconds = seconds);
                }
            },
        );
        let x11 = self.x11_group(&theme, cx);
        page(
            &theme,
            "SSH",
            Some(secondary_text(
                &theme,
                "Where new hosts are saved, what a new session reports, how connections stay up and come back, X11 forwarding, and which program opens ssh:// links.",
            )),
            vec![
                group("New hosts").row(storage).render(&theme),
                group("Connecting")
                    .row(self.switch_row(
                        &theme,
                        "settings-ssh-session-summary",
                        "Show a summary when an SSH session connects",
                        Some("Prints the route, server, login method and encryption above the remote shell, and whether compression, the file browser, X11 and agent forwarding are active."),
                        prefs.ssh_session_summary,
                        |p, value| p.ssh_session_summary = value,
                    ))
                    .row(keepalive)
                    .render(&theme),
                group("Staying connected")
                    .row(self.switch_row(
                        &theme,
                        "settings-auto-reconnect",
                        "Automatically reconnect remote sessions",
                        Some("Restoring a workspace dials its SSH, Telnet, serial and remote desktop tabs, and a dropped connection redials a few times before waiting for a key press. Off: remote tabs wait until asked."),
                        prefs.auto_reconnect_remote,
                        |p, value| p.auto_reconnect_remote = value,
                    ))
                    .render(&theme),
                x11,
                // `LinkHandlerSettings`: the desktop shell's link registration.
                crate::features::desktop::links_view::links_group(&self.backend, window, cx),
            ],
        )
        .into_any_element()
    }
}
