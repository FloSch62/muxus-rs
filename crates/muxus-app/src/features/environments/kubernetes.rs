//! Kubeconfig contexts on a host, and for an opened one the pods of a
//! namespace grouped by workload (`components/environments/KubernetesSection.tsx`).
//! Pods are read when a context opens, not with the rest of the host: a
//! cluster can be slow or far away.

use std::sync::LazyLock;

use muxus_core::environments::{
    EnvironmentTarget, KubernetesEnvironment, KubernetesPod, environment_command_line,
};
use muxus_ui::gpui_kit::{
    AnyElement, ClickEvent, Context, ElementId, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::Status;
use muxus_ui::widgets::progress::CircularProgress;
use regex::Regex;

use super::model::{EnvironmentKind, HostEnvironmentsEntry};
use super::panel::{EnvironmentsPanel, MenuEntry, PanelAction, PodsState};
use super::sections::Section;
use super::sessions::kubus_pod_route;
use super::tree::{Health, LEVEL, LineSpec, LineStatus, note_line, status_dot, tree_line};
use super::workload_groups::{PodGroup, pod_groups};

const ALL_NAMESPACES: &str = "";

static TROUBLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Error|BackOff|Crash|Evicted|OOM").expect("pod trouble"));

fn pod_health(pod: &KubernetesPod) -> Health {
    if pod.phase == "Succeeded" {
        return Health::Off;
    }
    if pod.phase == "Failed" || TROUBLE.is_match(pod.reason.as_deref().unwrap_or("")) {
        return Health::Down;
    }
    let mut parts = pod.ready.split('/');
    let ready = parts.next();
    let total = parts.next();
    if pod.phase == "Running" && ready == total {
        return Health::Up;
    }
    Health::Warn
}

impl EnvironmentsPanel {
    pub(super) fn kubernetes_section(
        &mut self,
        section: &Section,
        environment: &KubernetesEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let entry = section.entry;
        let host = &entry.host;
        // Kubus reads this computer's kubeconfig: the contexts of a remote host or of a WSL
        // distribution are not there.
        let kubus = host.profile.is_none() && host.wsl.is_none() && self.hub.read(cx).kubus();
        let key = format!("{}/kubernetes", host.key);
        let open = self.is_open(&key, section.by_tool);
        let filter = self.filter.clone();
        // The loaded lists decide here whether a search hides the entire heading.
        let contexts: Vec<(String, bool, Vec<KubernetesPod>, bool)> = environment
            .contexts
            .iter()
            .map(|context| {
                let current = environment.current_context.as_deref() == Some(context.as_str());
                let context_key = format!("{key}/{context}");
                let matches = filter.is_empty() || context.to_lowercase().contains(&filter);
                let loaded: &[KubernetesPod] = match self.pods.get(&context_key) {
                    Some(pods) => match &pods.state {
                        PodsState::Ready(list) => list,
                        _ => &[],
                    },
                    None => &[],
                };
                let visible: Vec<KubernetesPod> = loaded
                    .iter()
                    .filter(|pod| {
                        matches
                            || pod.name.contains(&filter)
                            || pod.namespace.contains(&filter)
                            || pod
                                .owner
                                .as_ref()
                                .is_some_and(|owner| owner.name.contains(&filter))
                    })
                    .cloned()
                    .collect();
                let show = matches || (!visible.is_empty() && self.stored(&context_key, current));
                (context.clone(), current, visible, show)
            })
            .collect();
        let mut lines = Vec::new();
        if filter.is_empty() || contexts.iter().any(|(_, _, _, show)| *show) {
            let count = environment.contexts.len();
            let mut actions = Vec::new();
            if kubus {
                actions.push(self.line_action(
                    format!("env-kubus-{key}"),
                    "Open Kubus",
                    "OpenInNewOutlined",
                    PanelAction::Kubus("/".into()),
                    false,
                    cx,
                ));
            }
            let click = self.line_click(Some((key.clone(), section.by_tool)), None, cx);
            lines.push(self.tool_heading(
                section,
                EnvironmentKind::Kubernetes.into(),
                key,
                open,
                environment.version.as_ref().map(|v| format!("kubectl {v}")),
                Some(LineStatus::Text(
                    format!("{count} context{}", if count == 1 { "" } else { "s" }).into(),
                )),
                actions,
                click,
                window,
                cx,
            ));
        }
        if open {
            let none = contexts.is_empty();
            for (context, current, visible, show) in contexts {
                lines.extend(
                    self.context_lines(section, &context, current, kubus, visible, show, cx),
                );
            }
            if filter.is_empty() && none {
                lines.push(note_line(
                    section.depth + 1,
                    "No contexts.",
                    section.theme.palette.text.secondary,
                ));
            }
        }
        lines
    }

    /// Start reading what an opened context's list should show, unless it is already read
    /// for this list, read-again request and host reading. Reading the same list again (a
    /// refresh) keeps it on screen until the new one arrives; another namespace starts over.
    fn ensure_pods(
        &mut self,
        entry: &HostEnvironmentsEntry,
        context: &str,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{}/kubernetes/{context}", entry.host.key);
        let pods = self.pods.entry(key.clone()).or_default();
        let list = format!("{}\n{context}\n{}", entry.host.key, pods.namespace);
        let wanted = (list.clone(), pods.generation, entry.sampled_at);
        if pods.requested.as_ref() == Some(&wanted) {
            return;
        }
        let again = pods
            .requested
            .as_ref()
            .is_some_and(|(shown, _, _)| *shown == list)
            && matches!(pods.state, PodsState::Ready(_));
        if !again {
            pods.state = PodsState::Loading;
        }
        pods.requested = Some(wanted);
        let ask_namespaces = !pods.namespaces_asked;
        pods.namespaces_asked = true;
        let namespace = (!pods.namespace.is_empty()).then(|| pods.namespace.clone());
        let host = entry.host.clone();
        let source = self.hub.update(cx, |hub, cx| hub.source(&host, true, cx));
        let backend = self.hub.read(cx).backend().clone();
        let context = context.to_string();
        let task_key = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let source = match source.await {
                Ok(Some(source)) => source,
                Ok(None) => {
                    let message = format!("{} is not connected", host.label);
                    let _ = this.update(cx, |this, cx| {
                        if let Some(pods) = this.pods.get_mut(&key) {
                            pods.state = PodsState::Error(message);
                        }
                        cx.notify();
                    });
                    return;
                }
                Err(message) => {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(pods) = this.pods.get_mut(&key) {
                            pods.state = PodsState::Error(message);
                        }
                        cx.notify();
                    });
                    return;
                }
            };
            if ask_namespaces {
                // Listing namespaces may be forbidden; a namespace can still be read.
                if let Ok(response) = backend
                    .environment_namespaces(source.clone(), Some(context.clone()))
                    .await
                {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(pods) = this.pods.get_mut(&key) {
                            pods.namespaces = response.namespaces;
                        }
                        cx.notify();
                    });
                }
            }
            let result = backend
                .environment_pods(source, Some(context), namespace)
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(pods) = this.pods.get_mut(&key) {
                    pods.state = match result {
                        Ok(response) => PodsState::Ready(response.pods),
                        Err(error) => PodsState::Error(error.message),
                    };
                }
                cx.notify();
            });
        });
        if let Some(pods) = self.pods.get_mut(&task_key) {
            pods._task = Some(task);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn context_lines(
        &mut self,
        section: &Section,
        context: &str,
        current: bool,
        kubus: bool,
        visible: Vec<KubernetesPod>,
        show: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = section.theme;
        let p = theme.palette;
        let entry = section.entry;
        let host = &entry.host;
        let depth = section.depth + 1;
        let key = format!("{}/kubernetes/{context}", host.key);
        // Only the current context opens by itself; the others may be far-away clusters.
        let open = self.lazy_open(&key, current);
        if open {
            self.ensure_pods(entry, context, cx);
        }
        if !show {
            return Vec::new();
        }
        let (namespace, choices) = {
            let pods = self.pods.entry(key.clone()).or_default();
            let mut choices: Vec<String> = vec![ALL_NAMESPACES.into(), "default".into()];
            for name in pods
                .namespaces
                .iter()
                .chain(std::iter::once(&pods.namespace))
            {
                if !choices.contains(name) {
                    choices.push(name.clone());
                }
            }
            (pods.namespace.clone(), choices)
        };
        let namespace_label = |value: &str| {
            if value == ALL_NAMESPACES {
                "All namespaces".to_string()
            } else {
                value.to_string()
            }
        };
        let mut spec = LineSpec::new(key.clone(), depth, context.to_string())
            .icon(status_dot(
                if current { Health::Up } else { Health::Off },
                theme,
            ))
            .maybe_detail(current.then_some("current"));
        spec.emphasis = current;
        spec = spec.open(open);
        if open {
            let entries: Vec<MenuEntry> = choices
                .iter()
                .map(|choice| {
                    MenuEntry::new(
                        namespace_label(choice),
                        PanelAction::Namespace(key.clone(), choice.clone()),
                    )
                })
                .collect();
            let entity = cx.entity().downgrade();
            let picker = div()
                .id(ElementId::Name(format!("env-namespace-{key}").into()))
                .flex()
                .items_center()
                .cursor_pointer()
                .child(
                    label(namespace_label(&namespace))
                        .size(11.)
                        .color(p.text.secondary),
                )
                .child(icon("ArrowDropDown", 16., p.text.secondary))
                .on_click(move |event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    let position = event
                        .mouse_position()
                        .unwrap_or_else(|| window.mouse_position());
                    let entries = entries.clone();
                    let _ = entity.update(cx, |this, cx| this.open_menu(position, entries, cx));
                });
            spec = spec.status(picker).action(self.line_action(
                format!("env-pods-reload-{key}"),
                "Read the pods again",
                "RefreshOutlined",
                PanelAction::ReloadPods(key.clone()),
                false,
                cx,
            ));
        }
        if kubus {
            spec = spec.action(self.line_action(
                format!("env-kubus-{key}"),
                "Open in Kubus",
                "OpenInNewOutlined",
                PanelAction::Kubus("/".into()),
                false,
                cx,
            ));
        }
        let click = self.lazy_click(key.clone(), current, None, cx);
        let mut lines = vec![tree_line(spec, section.width, theme, click)];
        if !open {
            return lines;
        }
        let searching = self.searching();
        match self.pods.get(&key).map(|pods| &pods.state) {
            Some(PodsState::Loading) | None => {
                lines.push(
                    div()
                        .pl(px(8. + (depth + 1) as f32 * LEVEL + 22.))
                        .py(px(6.))
                        .child(CircularProgress::new(
                            SharedString::from(format!("env-pods-loading-{key}")),
                            14.,
                            p.primary.main,
                        ))
                        .into_any_element(),
                );
            }
            Some(PodsState::Error(message)) => {
                lines.push(note_line(
                    depth + 1,
                    message.clone(),
                    theme.status_text_color(Status::Error),
                ));
            }
            Some(PodsState::Ready(_)) => {
                if visible.is_empty() {
                    lines.push(note_line(
                        depth + 1,
                        format!(
                            "{}{}.",
                            if searching {
                                "No matching pods"
                            } else {
                                "No pods"
                            },
                            if namespace.is_empty() {
                                String::new()
                            } else {
                                format!(" in {namespace}")
                            }
                        ),
                        p.text.secondary,
                    ));
                }
                for group in pod_groups(&visible) {
                    lines.extend(self.workload_lines(
                        section,
                        &format!("{key}/{}", group.id),
                        &group,
                        context,
                        kubus,
                        namespace.is_empty(),
                        cx,
                    ));
                }
            }
        }
        lines
    }

    #[allow(clippy::too_many_arguments)]
    fn workload_lines(
        &mut self,
        section: &Section,
        id: &str,
        group: &PodGroup,
        context: &str,
        kubus: bool,
        show_namespace: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let depth = section.depth + 2;
        let open = self.is_open(id, !group.completed);
        let ready = group
            .pods
            .iter()
            .filter(|pod| pod_health(pod) == Health::Up)
            .count();
        let detail = [
            group.kind.clone(),
            show_namespace.then(|| group.namespace.clone()),
        ]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let mut spec = LineSpec::new(id.to_string(), depth, group.label.clone())
            .maybe_detail((!detail.is_empty()).then_some(detail))
            .open(open);
        spec = if group.completed {
            spec.count(group.pods.len())
        } else {
            spec.status_text(format!("{ready} / {} ready", group.pods.len()))
        };
        let click = self.line_click(Some((id.to_string(), !group.completed)), None, cx);
        let mut lines = vec![tree_line(spec, section.width, section.theme, click)];
        if open {
            for pod in &group.pods {
                lines.extend(self.pod_line(section, pod, context, kubus, depth + 1, cx));
            }
        }
        lines
    }

    fn pod_line(
        &mut self,
        section: &Section,
        pod: &KubernetesPod,
        context: &str,
        kubus: bool,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let host = &section.entry.host;
        let theme = section.theme;
        let health = pod_health(pod);
        let running = pod.phase == "Running";
        let shell = |container: Option<&String>| {
            PanelAction::Target(
                host.clone(),
                EnvironmentTarget::Pod {
                    context: Some(context.to_string()),
                    namespace: pod.namespace.clone(),
                    pod: pod.name.clone(),
                    container: container.cloned(),
                },
            )
        };
        let logs = |previous: bool, container: Option<&String>| {
            PanelAction::Target(
                host.clone(),
                EnvironmentTarget::PodLogs {
                    context: Some(context.to_string()),
                    namespace: pod.namespace.clone(),
                    pod: pod.name.clone(),
                    container: container.cloned(),
                    previous: previous.then_some(true),
                },
            )
        };
        let several = pod.containers.len() > 1;
        let mut menu = Vec::new();
        if several && running {
            for container in &pod.containers {
                menu.push(MenuEntry::new(
                    format!("Shell in {container}"),
                    shell(Some(container)),
                ));
            }
        }
        if several {
            for container in &pod.containers {
                menu.push(MenuEntry::new(
                    format!("Logs of {container}"),
                    logs(false, Some(container)),
                ));
            }
        }
        let previous = MenuEntry::new("Logs of the previous run", logs(true, None));
        menu.push(if kubus { previous } else { previous.divider() });
        if kubus {
            menu.push(
                MenuEntry::new(
                    "Open in Kubus",
                    PanelAction::Kubus(kubus_pod_route(context, &pod.namespace, &pod.name)),
                )
                .divider(),
            );
        }
        menu.push(MenuEntry::new(
            "Copy exec command",
            PanelAction::Copy(
                environment_command_line(&EnvironmentTarget::Pod {
                    context: Some(context.to_string()),
                    namespace: pod.namespace.clone(),
                    pod: pod.name.clone(),
                    container: None,
                })
                .unwrap_or_default(),
            ),
        ));
        let id = format!(
            "{}/kubernetes/{context}/{}/{}",
            host.key, pod.namespace, pod.name
        );
        let mut spec = LineSpec::new(id.clone(), depth, pod.name.clone())
            .icon(status_dot(health, theme))
            .maybe_detail((pod.restarts > 0).then(|| {
                format!(
                    "{} restart{}",
                    pod.restarts,
                    if pod.restarts == 1 { "" } else { "s" }
                )
            }))
            .status_text(if pod.phase == "Succeeded" {
                "Completed".to_string()
            } else if running {
                pod.ready.clone()
            } else {
                pod.phase.clone()
            })
            .hint("Namespace", pod.namespace.clone())
            .hint(
                "Phase",
                match &pod.reason {
                    Some(reason) => format!("{} ({reason})", pod.phase),
                    None => pod.phase.clone(),
                },
            )
            .hint("Ready", pod.ready.clone())
            .hint("Restarts", pod.restarts.to_string())
            .hint("Node", pod.node.clone())
            .hint(
                "Owner",
                pod.owner
                    .as_ref()
                    .map(|owner| format!("{}/{}", owner.kind, owner.name)),
            )
            .hint("Containers", pod.containers.join(", "))
            .hint("Created", pod.created_at.clone());
        spec.title_mono = true;
        spec.dim = health == Health::Off;
        if running {
            spec = spec.action(self.line_action(
                format!("env-pod-shell-{id}"),
                "Open shell",
                "TerminalOutlined",
                shell(None),
                false,
                cx,
            ));
        }
        spec = spec.action(self.line_action(
            format!("env-pod-logs-{id}"),
            "Follow logs",
            "SubjectOutlined",
            logs(false, None),
            false,
            cx,
        ));
        spec = self.with_menu(
            spec,
            format!("env-pod-menu-{id}"),
            format!("More actions for {}", pod.name),
            menu,
            cx,
        );
        let open = if running {
            shell(None)
        } else {
            logs(false, None)
        };
        let click = self.line_click(None, Some(open), cx);
        let mut lines = vec![tree_line(spec, section.width, theme, click)];
        if let Some(reason) = &pod.reason {
            let color = theme.status_text_color(if health == Health::Down {
                Status::Error
            } else {
                Status::Warning
            });
            lines.push(note_line(depth, reason.clone(), color));
        }
        lines
    }
}
