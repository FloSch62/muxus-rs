//! Nokia SR OS and SR Linux configuration files in the editor
//! (`client/src/editor/sr-language`, `client/src/components/sr-language`): highlighting of
//! their own, and completions, descriptions, problems, the SR Tree and conversions from the
//! srpls language server the backend runs.

pub mod connection;
pub mod downloads;
pub mod goto_path;
pub mod grammar;
pub mod providers;
pub mod status;
pub mod tree;
