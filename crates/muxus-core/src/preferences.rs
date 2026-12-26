//! Stored shapes of the desktop preferences that crates below the store build: saved
//! command buttons with their groups (`client/src/command-buttons.ts`) and local shell
//! profiles (`client/src/state/prefs.ts`). Reading, checking and writing them is
//! `muxus_store::prefs`, which names these types as its own.

use serde::{Deserialize, Serialize};

/// The built-in group. It cannot be deleted and holds every unfiled button.
pub const DEFAULT_COMMAND_GROUP_ID: &str = "default";
pub const DEFAULT_COMMAND_GROUP_NAME: &str = "Default";
pub const MAX_COMMAND_BUTTONS: usize = 500;
pub const MAX_COMMAND_BUTTON_GROUPS: usize = 50;
pub const MAX_COMMAND_BUTTON_GROUP_NAME: usize = 80;

/// The default group, `{ id: 'default', name: 'Default' }`.
pub fn default_command_group() -> CommandButtonGroup {
    CommandButtonGroup {
        id: DEFAULT_COMMAND_GROUP_ID.to_owned(),
        name: DEFAULT_COMMAND_GROUP_NAME.to_owned(),
    }
}

/// Accents a button can wear. Each has a darker ink for light mode and a
/// lighter one for dark mode, so labels stay readable on either bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandButtonColor {
    Red,
    Orange,
    Amber,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
    Gray,
}

/// `COMMAND_BUTTON_COLORS`: id, name, light ink, dark ink.
pub const COMMAND_BUTTON_COLORS: [(CommandButtonColor, &str, &str, &str); 9] = [
    (CommandButtonColor::Red, "Red", "#b91c1c", "#f87171"),
    (CommandButtonColor::Orange, "Orange", "#c2410c", "#fb923c"),
    (CommandButtonColor::Amber, "Amber", "#a16207", "#fbbf24"),
    (CommandButtonColor::Green, "Green", "#15803d", "#4ade80"),
    (CommandButtonColor::Teal, "Teal", "#0f766e", "#2dd4bf"),
    (CommandButtonColor::Blue, "Blue", "#1d4ed8", "#60a5fa"),
    (CommandButtonColor::Purple, "Purple", "#7e22ce", "#c084fc"),
    (CommandButtonColor::Pink, "Pink", "#be185d", "#f472b6"),
    (CommandButtonColor::Gray, "Gray", "#52525b", "#a1a1aa"),
];

impl CommandButtonColor {
    pub fn id(self) -> &'static str {
        match self {
            CommandButtonColor::Red => "red",
            CommandButtonColor::Orange => "orange",
            CommandButtonColor::Amber => "amber",
            CommandButtonColor::Green => "green",
            CommandButtonColor::Teal => "teal",
            CommandButtonColor::Blue => "blue",
            CommandButtonColor::Purple => "purple",
            CommandButtonColor::Pink => "pink",
            CommandButtonColor::Gray => "gray",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        COMMAND_BUTTON_COLORS
            .iter()
            .map(|entry| entry.0)
            .find(|color| color.id() == value)
    }

    pub fn name(self) -> &'static str {
        COMMAND_BUTTON_COLORS
            .iter()
            .find(|entry| entry.0 == self)
            .map(|entry| entry.1)
            .unwrap_or_default()
    }

    /// The text color of an accented button in the given theme.
    pub fn ink(self, dark: bool) -> &'static str {
        let entry = COMMAND_BUTTON_COLORS
            .iter()
            .find(|entry| entry.0 == self)
            .expect("every color is listed");
        if dark { entry.3 } else { entry.2 }
    }
}

/// One saved command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandButton {
    pub id: String,
    pub label: String,
    pub command: String,
    /// Append an Enter keystroke after sending the saved command.
    pub send_enter: bool,
    /// Group the button is filed under; absent means the default group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// Accent from the command button palette; absent keeps the plain look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<CommandButtonColor>,
    /// Named vault secret the button types instead of `command`. Only the id
    /// is stored; the backend types the value, and `send_enter` adds Enter after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_id: Option<String>,
    /// Chord that runs the button in the focused session; absent leaves it unbound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
}

/// A named set of command buttons the bar shows one at a time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CommandButtonGroup {
    pub id: String,
    pub name: String,
}

/// The group a button is filed under; unfiled buttons are in the default group.
pub fn command_button_group_of<'a>(
    button: &'a CommandButton,
    groups: &[CommandButtonGroup],
) -> &'a str {
    match button.group_id.as_deref() {
        Some(id) if !id.is_empty() && groups.iter().any(|group| group.id == id) => id,
        _ => DEFAULT_COMMAND_GROUP_ID,
    }
}

/// A reusable local terminal launch configuration. Arguments stay structured
/// so paths and values containing spaces are never reparsed as a command line.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalShellProfileConfig {
    pub id: String,
    pub name: String,
    pub shell: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub startup_command: String,
}
