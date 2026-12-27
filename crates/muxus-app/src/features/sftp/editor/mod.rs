//! The remote editor: a multi-file workspace on gpui-component's code editor
//! (`RemoteEditorWorkspace.tsx`, `MonacoTextEditor.tsx`, `editor/*`).

pub mod beautify;
pub mod css_format;
pub mod features;
pub mod files;
pub mod foreign;
pub mod formatting;
pub mod fuzzy;
pub mod general_text;
pub mod goto_line;
pub mod hover;
pub mod indentation;
pub mod json;
pub mod language;
pub mod links;
pub mod markers;
pub mod minimap;
pub mod occurrences;
pub mod outline;
pub mod overlays;
pub mod palette;
pub mod problem_widget;
pub mod registry;
pub mod snippet;
pub mod sticky;
pub mod suggest;
pub mod symbol_picks;
pub mod syntax_problems;
pub mod tabs;
pub mod workspace;
