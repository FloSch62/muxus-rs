//! What a tab is called: the part of `client/src/tab-titles.ts` the window model reads.
//!
//! A tab's `title` is the name it has for good: the one Muxus gave it, or the one the person
//! gave it, in which case `auto_title` holds the name Muxus would give it meanwhile.
//! `program_title` is the name the far end gave a session that was opened by its address; it
//! is shown in place of the address and written down nowhere.

use super::tab_state::{TabPatch, TerminalTab};
use super::workspace_layout::PaneTool;

/// `toolNames`: what a pane that shows a tool is called.
pub fn tool_name(tool: PaneTool) -> &'static str {
    match tool {
        PaneTool::Files => "File browser",
        PaneTool::Ports => "Port forwarding",
        PaneTool::Git => "Source control",
        PaneTool::Workloads => "Workloads",
        PaneTool::Stats => "Host monitor",
        PaneTool::New => "New pane",
    }
}

/// What a tab is called on screen.
pub fn tab_title(tab: &TerminalTab) -> &str {
    if tab.auto_title.is_some() {
        return &tab.title;
    }
    if let Some(tool) = tab.tool {
        return tool_name(tool);
    }
    tab.program_title.as_deref().unwrap_or(&tab.title)
}

/// What a tab is called, and the address it was opened by where the far end named it.
pub fn tab_title_hint(tab: &TerminalTab) -> String {
    let shown = tab_title(tab);
    if shown == tab.title {
        shown.to_owned()
    } else {
        format!("{shown} · {}", tab.title)
    }
}

/// The name Muxus gives a tab, whether or not the person gave it another.
pub fn automatic_title(tab: &TerminalTab) -> &str {
    tab.auto_title.as_deref().unwrap_or(&tab.title)
}

/// Give a tab a new name of Muxus's own; a name the person gave it stays.
pub fn automatic_title_patch(tab: &TerminalTab, title: impl Into<String>) -> TabPatch {
    if tab.auto_title.is_none() {
        TabPatch {
            title: Some(title.into()),
            ..TabPatch::default()
        }
    } else {
        TabPatch {
            auto_title: Some(Some(title.into())),
            ..TabPatch::default()
        }
    }
}

/// The person names a tab. An empty name takes theirs away again, and leaving the name on
/// screen as it was changes nothing.
pub fn rename_patch(tab: &TerminalTab, name: &str) -> Option<TabPatch> {
    let wanted = muxus_core::js::js_trim(name);
    if wanted.is_empty() {
        let automatic = tab.auto_title.clone()?;
        return Some(TabPatch {
            title: Some(automatic),
            auto_title: Some(None),
            ..TabPatch::default()
        });
    }
    if wanted == tab_title(tab) {
        return None;
    }
    Some(TabPatch {
        title: Some(wanted.to_owned()),
        auto_title: Some(Some(automatic_title(tab).to_owned())),
        ..TabPatch::default()
    })
}
