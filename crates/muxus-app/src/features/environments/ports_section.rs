//! The TCP ports a host listens on and the program behind each
//! (`components/environments/PortsSection.tsx`). A port of an SSH host is
//! forwarded to this computer with one click, and then opens in the browser
//! from its own line. The list is read when the section opens, not with the
//! rest of the host.

use muxus_core::environments::{ListeningPort, listening_port_target};
use muxus_ui::gpui_kit::{AnyElement, Context, IntoElement, SharedString, Window};
use muxus_ui::theme::Status;
use muxus_ui::widgets::progress::CircularProgress;

use super::listening_ports::{
    PortPublisher, forward_for_port, port_count_label, port_matches, port_publishers, port_reach,
    with_published_ports,
};
use super::panel::{EnvironmentsPanel, MenuEntry, PanelAction, PortsState};
use super::sections::{Section, unavailable_with_system_open_ssh};
use super::sessions::{forwarded_port_url, local_port_url, port_scheme};
use super::tree::{Health, LineSpec, LineStatus, note_line, port_chip, status_dot, tree_line};
use super::workload_groups::WorkloadTool;

impl EnvironmentsPanel {
    pub(super) fn ports_section(
        &mut self,
        section: &Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let entry = section.entry;
        let host = &entry.host;
        let theme = section.theme;
        let depth = section.depth;
        let key = format!("{}/ports", host.key);
        let open = self.lazy_open(&key, false);
        if open {
            self.ensure_ports(entry, cx);
            // Forwards start and stop elsewhere too; an open list of an SSH host follows them.
            if host.profile.is_some() {
                self.watch_forwards();
            }
        }
        // A port a container publishes is named after the container, not after the
        // engine's proxy that holds it on the host.
        let publishers = port_publishers(&entry.environments);
        let filter = self.filter.clone();
        let (ports, conn_id, loading, error) =
            match self.ports.get(&host.key).map(|ports| &ports.state) {
                Some(PortsState::Ready { ports, conn_id }) => (
                    Some(with_published_ports(ports, &publishers)),
                    conn_id.clone(),
                    false,
                    None,
                ),
                Some(PortsState::Error(message)) => (None, None, false, Some(message.clone())),
                Some(PortsState::Loading) | None => (None, None, true, None),
            };
        let shown: Vec<&ListeningPort> = ports
            .iter()
            .flatten()
            .filter(|port| {
                port_matches(
                    port,
                    &filter,
                    publishers
                        .get(port.port)
                        .map(|publisher| publisher.container.as_str()),
                )
            })
            .collect();
        // In the Ports tab keep unread hosts available so they can be opened to search.
        if !filter.is_empty() && !open && loading && !(section.by_tool && depth == 0) {
            return Vec::new();
        }
        if !filter.is_empty() && ports.is_some() && shown.is_empty() {
            return Vec::new();
        }
        let total = ports.as_ref().map(Vec::len).unwrap_or(0);
        let status = if !open {
            section
                .by_tool
                .then(|| LineStatus::Text("Expand to read".into()))
        } else if loading {
            Some(LineStatus::Element(
                CircularProgress::new(
                    SharedString::from(format!("env-ports-loading-{}", host.key)),
                    12.,
                    theme.palette.primary.main,
                )
                .into_any_element(),
            ))
        } else if ports.is_some() {
            Some(LineStatus::Text(
                port_count_label(shown.len(), total).into(),
            ))
        } else {
            Some(LineStatus::Text("failed".into()))
        };
        let actions = if open {
            vec![self.line_action(
                format!("env-ports-reload-{}", host.key),
                "Read the ports again",
                "RefreshOutlined",
                PanelAction::ReloadPorts(host.key.clone()),
                false,
                cx,
            )]
        } else {
            Vec::new()
        };
        let click = self.lazy_click(key.clone(), false, None, cx);
        let mut lines = vec![self.tool_heading(
            section,
            WorkloadTool::Ports,
            key,
            open,
            None,
            status,
            actions,
            click,
            window,
            cx,
        )];
        if !open {
            return lines;
        }
        if let Some(message) = error {
            lines.push(note_line(
                depth + 1,
                message,
                theme.status_text_color(Status::Error),
            ));
        }
        if ports.is_some() && total == 0 {
            lines.push(note_line(
                depth + 1,
                "Nothing listens on a TCP port.",
                theme.palette.text.secondary,
            ));
        }
        for port in shown {
            lines.push(self.port_line(
                section,
                port,
                publishers.get(port.port),
                conn_id.as_deref(),
                cx,
            ));
        }
        lines
    }

    fn port_line(
        &mut self,
        section: &Section,
        port: &ListeningPort,
        publisher: Option<&PortPublisher>,
        conn_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &section.entry.host;
        let theme = section.theme;
        let remote = host.profile.is_some();
        let target = listening_port_target(port);
        let scheme = port_scheme(port.port);
        let other = if scheme == "http" { "https" } else { "http" };
        let forward = remote
            .then(|| forward_for_port(&self.forwards, conn_id, port))
            .flatten()
            .cloned();
        let busy = self.forwarding.contains(&(host.key.clone(), port.port));
        let blocked = remote && host.uses_system_open_ssh();
        let service = publisher
            .map(|publisher| publisher.container.clone())
            .or_else(|| port.process.clone());
        let local = forward
            .as_ref()
            .map(|forward| format!("127.0.0.1:{}", forward.bind_port));
        let open_as = |scheme: &'static str| PanelAction::OpenListeningPort {
            host: host.clone(),
            port: port.clone(),
            scheme,
        };
        let mut menu = vec![
            MenuEntry::new(format!("Open as {scheme}://"), open_as(scheme)).disabled(blocked),
            MenuEntry::new(format!("Open as {other}://"), open_as(other))
                .disabled(blocked)
                .divider(),
        ];
        if let Some(local) = &local {
            menu.push(MenuEntry::new(
                "Copy forwarded address",
                PanelAction::Copy(local.clone()),
            ));
        }
        menu.push(MenuEntry::new(
            "Copy port",
            PanelAction::Copy(port.port.to_string()),
        ));

        let id = format!(
            "{}/ports/{}/{}",
            host.key,
            port.port,
            port.process.as_deref().unwrap_or("")
        );
        let mut spec = LineSpec::new(id.clone(), section.depth + 1, port.port.to_string())
            .icon(status_dot(
                if forward.is_some() {
                    Health::Up
                } else {
                    Health::Off
                },
                theme,
            ))
            .maybe_detail(service)
            .hint(
                "Container",
                publisher.map(|publisher| {
                    if publisher.container_port == port.port {
                        publisher.container.clone()
                    } else {
                        format!(
                            "{}, its port {}",
                            publisher.container, publisher.container_port
                        )
                    }
                }),
            )
            .hint("Lab", publisher.and_then(|publisher| publisher.lab.clone()))
            .hint("Program", port.process.clone())
            .hint("PID", port.pid.map(|pid| pid.to_string()))
            .hint("Listens on", port.addresses.join(", "))
            .hint("Forwarded to", local);
        spec.title_mono = true;
        spec = match &forward {
            Some(forward) => spec.status(port_chip(
                format!("env-forwarded-{id}"),
                format!("localhost:{}", forward.bind_port),
                format!("Open {}", forwarded_port_url(scheme, forward.bind_port)),
                false,
                self.on(open_as(scheme), cx),
                theme,
            )),
            None => spec.status_text(port_reach(port)),
        };
        spec = spec.action(if !remote {
            self.line_action(
                format!("env-port-open-{id}"),
                format!("Open {}", local_port_url(scheme, Some(&target), port.port)),
                "OpenInNewOutlined",
                open_as(scheme),
                false,
                cx,
            )
        } else if let Some(forward) = &forward {
            self.line_action(
                format!("env-port-stop-{id}"),
                "Stop forwarding",
                "LinkOffOutlined",
                PanelAction::StopForward(forward.id.clone()),
                false,
                cx,
            )
        } else {
            self.line_action(
                format!("env-port-forward-{id}"),
                if blocked {
                    unavailable_with_system_open_ssh("Forward to this computer")
                } else {
                    "Forward to this computer".into()
                },
                "SwapHorizOutlined",
                PanelAction::ForwardPort {
                    host: host.clone(),
                    port: port.clone(),
                },
                blocked || busy,
                cx,
            )
        });
        spec = self.with_menu(
            spec,
            format!("env-port-menu-{id}"),
            format!("More actions for port {}", port.port),
            menu,
            cx,
        );
        let click = self.line_click(None, (!blocked).then(|| open_as(scheme)), cx);
        tree_line(spec, section.width, theme, click)
    }
}
