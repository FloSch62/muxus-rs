//! The sessions a host's Rex server or its tmux keeps running, in the panel
//! (`components/environments/RexSection.tsx`). What the section says is the Rex
//! feature's ([`kept_section`]); it is drawn here with the panel's own lines, and what a
//! line asks for goes to the window as [`EnvironmentsPanelEvent::Kept`], which hands it to
//! its `RexHub`.

use std::collections::HashSet;
use std::time::Duration;

use muxus_core::environments::HostEnvironment;
use muxus_core::rex::SessionServer;
use muxus_ui::gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Styled, Task, Window, div,
};

use super::model::{EnvironmentHost, EnvironmentKind};
use super::panel::{EnvironmentsPanel, EnvironmentsPanelEvent, MenuEntry, PanelAction};
use super::sections::Section;
use super::tree::{LineSpec, LineStatus, note_line, tree_line};
use crate::features::rex::section::{
    KeptEnvironment, KeptLine, LineButton, REFRESH_MS, RexRequest, SectionView, kept_section,
};
use crate::features::rex::state_icon::rex_state_icon;

/// What the panel keeps for the sections of kept sessions.
pub(super) struct KeptSessions {
    /// The hosts whose sessions the sidebar does not list, by key.
    hidden: HashSet<String>,
    /// The hosts whose sessions were drawn since they were last read again.
    shown: Vec<EnvironmentHost>,
    _clock: Task<()>,
}

impl KeptSessions {
    /// While sessions are on screen their servers are read every few seconds: what their
    /// programs report changes by the second.
    pub(super) fn new(cx: &mut Context<EnvironmentsPanel>) -> Self {
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(REFRESH_MS))
                    .await;
                if this
                    .update(cx, |this, cx| this.read_kept_again(cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        Self {
            hidden: HashSet::new(),
            shown: Vec::new(),
            _clock: clock,
        }
    }
}

impl EnvironmentsPanel {
    /// Which hosts' sessions the sidebar does not list (`hidden` of the remembered Rex
    /// hosts), by key: their section offers to list them again.
    pub fn set_kept_hidden(
        &mut self,
        hidden: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        let hidden: HashSet<String> = hidden.into_iter().collect();
        if hidden != self.kept.hidden {
            self.kept.hidden = hidden;
            cx.notify();
        }
    }

    fn read_kept_again(&mut self, cx: &mut Context<Self>) {
        let shown = std::mem::take(&mut self.kept.shown);
        if shown.is_empty() {
            return;
        }
        for host in shown {
            cx.emit(EnvironmentsPanelEvent::Kept(Box::new(
                RexRequest::Refresh { host },
            )));
        }
        // Drawn again, the sections say which of them are still on screen.
        cx.notify();
    }

    /// A button of a line or of the heading. A test finds it by `kept:` and its id.
    fn kept_button(&self, id: String, button: &LineButton, cx: &mut Context<Self>) -> AnyElement {
        let named = format!("kept:{id}");
        div()
            .flex_none()
            .debug_selector(move || named)
            .child(self.line_action(
                id,
                button.label,
                button.icon,
                PanelAction::Kept(Box::new(button.request.clone())),
                false,
                cx,
            ))
            .into_any_element()
    }

    fn kept_line(&self, section: &Section, line: KeptLine, cx: &mut Context<Self>) -> AnyElement {
        let mut spec = LineSpec::new(
            line.key.clone(),
            section.depth + line.depth,
            line.title.clone(),
        )
        .icon(rex_state_icon(line.mark, section.theme))
        .maybe_detail(line.detail.clone())
        .maybe_status(
            line.status
                .clone()
                .map(|status| LineStatus::Text(status.into())),
        );
        if let Some(open) = line.open {
            spec = spec.open(open);
        }
        for (label, value) in line.hint {
            spec = spec.hint(label, value);
        }
        spec = spec.action(self.kept_button(format!("{}/open", line.key), &line.button, cx));
        let entries = line
            .menu
            .into_iter()
            .map(|entry| {
                let mut item =
                    MenuEntry::new(entry.label, PanelAction::Kept(Box::new(entry.request)));
                if entry.divider {
                    item = item.divider();
                }
                if entry.destructive {
                    item = item.destructive();
                }
                item
            })
            .collect();
        let spec = self.with_menu(
            spec,
            format!("{}/menu", line.key),
            line.menu_label,
            entries,
            cx,
        );
        // A click opens or closes what is beneath it; a double click or Enter is its button.
        let click = self.line_click(
            line.open.map(|_| (line.key.clone(), true)),
            Some(PanelAction::Kept(Box::new(line.button.request))),
            cx,
        );
        tree_line(spec, section.width, section.theme, click)
    }

    pub(super) fn kept_sessions_section(
        &mut self,
        section: &Section,
        environment: &HostEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(kept) = KeptEnvironment::of(environment) else {
            return Vec::new();
        };
        let host = &section.entry.host;
        let listed = {
            let is_open = |key: &str, fallback: bool| self.is_open(key, fallback);
            kept_section(
                kept,
                &SectionView {
                    host,
                    filter: &self.filter,
                    hidden: self.kept.hidden.contains(&host.key),
                    is_open: &is_open,
                },
            )
        };
        let Some(listed) = listed else {
            return Vec::new();
        };
        if listed.watch && !self.kept.shown.iter().any(|shown| shown.key == host.key) {
            self.kept.shown.push(host.clone());
        }
        let kind = match listed.server {
            SessionServer::Rex => EnvironmentKind::Rex,
            SessionServer::Tmux => EnvironmentKind::Tmux,
        };
        let actions = listed
            .actions
            .iter()
            .enumerate()
            .map(|(index, button)| {
                self.kept_button(format!("{}/action-{index}", listed.key), button, cx)
            })
            .collect();
        let click = self.line_click(Some((listed.key.clone(), true)), None, cx);
        let mut lines = vec![self.tool_heading(
            section,
            kind.into(),
            listed.key.clone(),
            listed.open,
            listed.version.clone(),
            Some(LineStatus::Text(listed.status.clone().into())),
            actions,
            click,
            window,
            cx,
        )];
        for note in listed.notes {
            lines.push(note_line(
                section.depth + 1,
                note,
                section.theme.palette.text.secondary,
            ));
        }
        for line in listed.lines {
            lines.push(self.kept_line(section, line, cx));
        }
        lines
    }
}
