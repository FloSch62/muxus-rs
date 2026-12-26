//! Imported button bars as command button groups (port of
//! `client/src/command-button-import.ts`).

use std::collections::HashSet;

use muxus_core::js;
use muxus_store::prefs::command_buttons::{
    CommandButton, CommandButtonGroup, DEFAULT_COMMAND_GROUP_ID, MAX_COMMAND_BUTTON_GROUPS,
    MAX_COMMAND_BUTTONS, command_button_group_of,
};

use crate::restore::ConflictStrategy;
use crate::session::ImportedCommandBar;

/// The command button groups and buttons after a merge, and what happened to
/// each bar (`CommandBarMergeResult`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandBarMerge {
    pub command_button_groups: Vec<CommandButtonGroup>,
    pub command_buttons: Vec<CommandButton>,
    /// Bars imported, replaced or left as they were.
    pub added: usize,
    pub replaced: usize,
    pub kept: usize,
    /// Bars or buttons dropped because the group or button limit was reached.
    pub dropped_bars: usize,
    pub dropped_buttons: usize,
}

impl CommandBarMerge {
    /// `2 button groups`, counting the bars added and replaced; `None` at zero.
    pub fn summary(&self) -> Option<String> {
        let groups = self.added + self.replaced;
        (groups > 0).then(|| {
            format!(
                "{groups} button {}",
                if groups == 1 { "group" } else { "groups" }
            )
        })
    }

    /// The warning shown when buttons did not fit.
    pub fn dropped_warning(&self) -> Option<String> {
        let dropped = self.dropped_buttons;
        (dropped > 0).then(|| {
            format!(
                "{dropped} imported {} did not fit within the command button limits.",
                if dropped == 1 { "command" } else { "commands" }
            )
        })
    }
}

/// Imported buttons get ids derived from their bar, so a later import can find
/// them again, even when they were filed under the Default group.
pub fn imported_command_button_id(bar: &ImportedCommandBar, index: usize) -> String {
    format!("{}/button-{index}", bar.id)
}

fn is_from_bar(button: &CommandButton, bar: &ImportedCommandBar) -> bool {
    button
        .id
        .strip_prefix(bar.id.as_str())
        .is_some_and(|rest| rest.starts_with('/'))
}

/// The group an earlier import of this bar lives in: its own group, or the
/// Default group when it was imported there. `None` if it was never imported.
pub fn imported_command_bar_group<'a>(
    bar: &'a ImportedCommandBar,
    groups: &[CommandButtonGroup],
    buttons: &[CommandButton],
) -> Option<&'a str> {
    if groups.iter().any(|group| group.id == bar.id) {
        return Some(&bar.id);
    }
    buttons
        .iter()
        .any(|button| {
            is_from_bar(button, bar)
                && command_button_group_of(button, groups) == DEFAULT_COMMAND_GROUP_ID
        })
        .then_some(DEFAULT_COMMAND_GROUP_ID)
}

/// Add imported button bars as command button groups.
///
/// The source's default bar fills Muxus's Default group when that group holds
/// none of the user's own buttons; otherwise every bar becomes a group of its
/// own. A bar imported before is kept or replaced as a whole, and replacing
/// removes only the buttons that came from it. A new group whose name is taken
/// gets the source name appended.
pub fn merge_imported_command_bars<'a>(
    groups: &[CommandButtonGroup],
    buttons: &[CommandButton],
    bars: impl IntoIterator<Item = &'a ImportedCommandBar>,
    conflicts: ConflictStrategy,
    source_name: &str,
) -> CommandBarMerge {
    let mut result = CommandBarMerge {
        command_button_groups: groups.to_vec(),
        command_buttons: buttons.to_vec(),
        ..CommandBarMerge::default()
    };

    for bar in bars {
        let existing =
            imported_command_bar_group(bar, &result.command_button_groups, &result.command_buttons);
        if existing.is_some() && conflicts == ConflictStrategy::Keep {
            result.kept += 1;
            continue;
        }
        let target = if let Some(target) = existing {
            // A replaced group keeps its place and any name the user gave it.
            result.command_buttons.retain(|button| {
                !is_from_bar(button, bar)
                    && (target == DEFAULT_COMMAND_GROUP_ID
                        || button.group_id.as_deref() != Some(bar.id.as_str()))
            });
            result.replaced += 1;
            target
        } else {
            let default_has_own_buttons = result.command_buttons.iter().any(|button| {
                command_button_group_of(button, &result.command_button_groups)
                    == DEFAULT_COMMAND_GROUP_ID
            });
            let target = if bar.is_default() && !default_has_own_buttons {
                DEFAULT_COMMAND_GROUP_ID
            } else if result.command_button_groups.len() >= MAX_COMMAND_BUTTON_GROUPS {
                result.dropped_bars += 1;
                result.dropped_buttons += bar.buttons.len();
                continue;
            } else {
                let name = unique_group_name(&bar.name, source_name, &result.command_button_groups);
                result.command_button_groups.push(CommandButtonGroup {
                    id: bar.id.clone(),
                    name,
                });
                bar.id.as_str()
            };
            result.added += 1;
            target
        };
        // A button moved out of an earlier import of this bar keeps its id, so a
        // new copy gets a suffix; it still starts with the bar id for a later replace.
        let taken: HashSet<String> = result
            .command_buttons
            .iter()
            .map(|button| button.id.clone())
            .collect();
        for (index, button) in bar.buttons.iter().enumerate() {
            if result.command_buttons.len() >= MAX_COMMAND_BUTTONS {
                result.dropped_buttons += 1;
                continue;
            }
            let base = imported_command_button_id(bar, index);
            let mut id = base.clone();
            let mut copy = 2;
            while taken.contains(&id) {
                id = format!("{base}-{copy}");
                copy += 1;
            }
            result.command_buttons.push(CommandButton {
                id,
                label: button.label.clone(),
                command: button.command.clone(),
                send_enter: button.send_enter,
                group_id: (target != DEFAULT_COMMAND_GROUP_ID).then(|| target.to_owned()),
                color: None,
                secret_id: None,
                shortcut: None,
            });
        }
    }
    result
}

fn unique_group_name(name: &str, source_name: &str, groups: &[CommandButtonGroup]) -> String {
    let taken: HashSet<String> = groups
        .iter()
        .map(|group| js::js_trim(&group.name).to_lowercase())
        .collect();
    if !taken.contains(&name.to_lowercase()) {
        return name.to_owned();
    }
    let base = js::utf16_prefix(&format!("{name} ({source_name})"), 80).to_owned();
    if !taken.contains(&base.to_lowercase()) {
        return base;
    }
    let mut suffix = 2;
    while taken.contains(&format!("{base} {suffix}").to_lowercase()) {
        suffix += 1;
    }
    format!("{base} {suffix}")
}
