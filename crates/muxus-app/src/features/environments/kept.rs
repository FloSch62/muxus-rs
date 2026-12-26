//! Where the panel lists the sessions a host's Rex server or tmux keeps
//! (`components/environments/RexSection.tsx`). The heading and the sessions
//! by name are drawn here, so a host that keeps some shows it; what a session
//! holds and what can be done with one comes with the Rex feature, which
//! draws this section.

use muxus_core::environments::HostEnvironment;
use muxus_ui::gpui_kit::{AnyElement, Context, Window};

use super::model::EnvironmentKind;
use super::panel::EnvironmentsPanel;
use super::sections::{Section, matches};
use super::tree::{LineSpec, LineStatus, tree_line};

fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

impl EnvironmentsPanel {
    pub(super) fn kept_sessions_section(
        &mut self,
        section: &Section,
        environment: &HostEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Each session by its name, with how many terminals it holds.
        let (kind, version, sessions): (EnvironmentKind, Option<String>, Vec<(String, usize)>) =
            match environment {
                HostEnvironment::Rex(rex) => (
                    EnvironmentKind::Rex,
                    rex.version.clone(),
                    rex.sessions
                        .iter()
                        .map(|session| {
                            (
                                session.label.clone(),
                                session
                                    .windows
                                    .iter()
                                    .map(|window| window.terminals.len())
                                    .sum(),
                            )
                        })
                        .collect(),
                ),
                HostEnvironment::Tmux(tmux) => (
                    EnvironmentKind::Tmux,
                    tmux.version.clone(),
                    tmux.sessions
                        .iter()
                        .map(|session| (session.label.clone(), session.terminals().count()))
                        .collect(),
                ),
                _ => return Vec::new(),
            };
        let host = &section.entry.host;
        let filter = self.filter.clone();
        let shown: Vec<&(String, usize)> = sessions
            .iter()
            .filter(|(name, _)| matches(&filter, &[Some(name)]))
            .collect();
        if !filter.is_empty() && shown.is_empty() {
            return Vec::new();
        }
        let key = format!("{}/{}", host.key, kind.label().to_lowercase());
        let open = self.is_open(&key, true);
        let click = self.line_click(Some((key.clone(), true)), None, cx);
        let mut lines = vec![self.tool_heading(
            section,
            kind.into(),
            key.clone(),
            open,
            version,
            Some(LineStatus::Text(plural(sessions.len(), "session").into())),
            Vec::new(),
            click,
            window,
            cx,
        )];
        if open {
            for (index, (name, terminals)) in shown.into_iter().enumerate() {
                let spec = LineSpec::new(format!("{key}/{index}"), section.depth + 1, name.clone())
                    .status_text(plural(*terminals, "terminal"));
                lines.push(tree_line(spec, section.width, section.theme, None));
            }
        }
        lines
    }
}
