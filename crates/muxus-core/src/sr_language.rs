//! Nokia SR OS and SR Linux configuration files (`shared/src/sr-language.ts`). The backend runs
//! the srpls language server (github.com/srl-labs/srpls) for them, one program per language
//! shared by every window, and the editors talk to it over one session per window. Documents
//! are named by the window: the backend gives the server names of its own, so two windows never
//! see each other's files.
//!
//! The limits of the socket's schema (`server/src/ws/sr-language-socket.ts`) are the
//! [`Validate`] implementations here: a message past them is dropped, as the socket dropped a
//! frame that failed its schema.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

use crate::validate::{self, Validate, ValidationError, join};

/// The two languages (`SR_LANGUAGES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SrLanguageId {
    Sros,
    Srlinux,
}

impl SrLanguageId {
    /// Both, in the order the TypeScript lists them.
    pub const ALL: [SrLanguageId; 2] = [SrLanguageId::Sros, SrLanguageId::Srlinux];

    /// The name on the wire and in paths: `sros`, `srlinux`.
    pub const fn as_str(self) -> &'static str {
        match self {
            SrLanguageId::Sros => "sros",
            SrLanguageId::Srlinux => "srlinux",
        }
    }

    /// What the user reads (`SR_LANGUAGE_LABELS`).
    pub const fn label(self) -> &'static str {
        match self {
            SrLanguageId::Sros => "SR OS",
            SrLanguageId::Srlinux => "SR Linux",
        }
    }

    /// The language of a wire name (`isSrLanguage`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|language| language.as_str() == value)
    }
}

impl std::fmt::Display for SrLanguageId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Zero-based, as the language server counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrPosition {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrRange {
    pub start: SrPosition,
    pub end: SrPosition,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrDiagnostic {
    pub range: SrRange,
    /// 1 error, 2 warning, 3 information, 4 hint.
    pub severity: Option<u32>,
    pub message: String,
}

/// A question for the language server about one document or one language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "camelCase")]
pub enum SrLanguageCall {
    Completion {
        doc: String,
        position: SrPosition,
    },
    Hover {
        doc: String,
        position: SrPosition,
    },
    Symbols {
        doc: String,
    },
    Folding {
        doc: String,
    },
    #[serde(rename_all = "camelCase")]
    Format {
        doc: String,
        tab_size: u32,
        insert_spaces: bool,
    },
    SemanticTokens {
        doc: String,
    },
    /// Flat to braces or braces to flat; the line the cursor's path lands on.
    #[serde(rename_all = "camelCase")]
    Convert {
        doc: String,
        cursor_line: i32,
    },
    /// The text with its `# version=` directive set.
    SetVersion {
        doc: String,
        version: String,
    },
    /// The text with its `# platform=` directive set (SR Linux).
    SetPlatform {
        doc: String,
        platform: String,
    },
    /// The line a flat path such as `/configure router "Base"` is on.
    GotoPath {
        doc: String,
        path: String,
    },
    /// Every configured path of the document, with its line.
    DocumentPaths {
        doc: String,
    },
    /// The SR Tree of an SR OS document: hardware, LAGs, routers, services.
    Inventory {
        doc: String,
    },
    /// Platforms the server knows interfaces and front panels of (SR Linux).
    Platforms {
        language: SrLanguageId,
    },
    /// Releases with YANG models to download, newest first, and those on disk.
    Versions {
        language: SrLanguageId,
    },
}

/// What a window sends.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum SrLanguageClientMessage {
    Open {
        doc: String,
        language: SrLanguageId,
        text: String,
    },
    Change {
        doc: String,
        text: String,
    },
    Close {
        doc: String,
    },
    Call {
        id: u64,
        call: SrLanguageCall,
    },
    /// Download what a language still needs: the language server, and the YANG models of
    /// `version` when one is given. Nothing is downloaded otherwise.
    Setup {
        language: SrLanguageId,
        version: Option<String>,
    },
    /// Start the language server again after it failed.
    Restart {
        language: SrLanguageId,
    },
}

/// A document name: `z.string().min(1).max(4096)`.
const DOC_MAX: usize = 4096;
/// A running config of a large router is a few megabytes; the socket took 16 MiB frames.
pub const SR_TEXT_MAX: usize = 15 * 1024 * 1024;
const LINE_MAX: u32 = 10_000_000;
const CHARACTER_MAX: u32 = 1_000_000;

fn doc_name(path: &str, doc: &str) -> Result<(), ValidationError> {
    validate::string(&join(path, "doc"), doc, 1, DOC_MAX)
}

fn text(path: &str, text: &str) -> Result<(), ValidationError> {
    // A text of fewer bytes than the limit has fewer UTF-16 units too: only a long one is
    // counted.
    if text.len() <= SR_TEXT_MAX {
        return Ok(());
    }
    validate::string(&join(path, "text"), text, 0, SR_TEXT_MAX)
}

impl Validate for SrPosition {
    fn validate_at(&mut self, path: &str) -> Result<(), ValidationError> {
        validate::range(&join(path, "line"), self.line, 0, LINE_MAX)?;
        validate::range(&join(path, "character"), self.character, 0, CHARACTER_MAX)
    }
}

impl Validate for SrLanguageCall {
    fn validate_at(&mut self, path: &str) -> Result<(), ValidationError> {
        match self {
            SrLanguageCall::Completion { doc, position }
            | SrLanguageCall::Hover { doc, position } => {
                doc_name(path, doc)?;
                position.validate_at(&join(path, "position"))
            }
            SrLanguageCall::Symbols { doc }
            | SrLanguageCall::Folding { doc }
            | SrLanguageCall::SemanticTokens { doc }
            | SrLanguageCall::DocumentPaths { doc }
            | SrLanguageCall::Inventory { doc } => doc_name(path, doc),
            SrLanguageCall::Format {
                doc,
                tab_size,
                insert_spaces: _,
            } => {
                doc_name(path, doc)?;
                validate::range(&join(path, "tabSize"), *tab_size, 1, 16)
            }
            SrLanguageCall::Convert { doc, cursor_line } => {
                doc_name(path, doc)?;
                validate::range(&join(path, "cursorLine"), *cursor_line, -1, 10_000_000)
            }
            SrLanguageCall::SetVersion { doc, version } => {
                doc_name(path, doc)?;
                validate::string(&join(path, "version"), version, 1, 64)
            }
            SrLanguageCall::SetPlatform { doc, platform } => {
                doc_name(path, doc)?;
                validate::string(&join(path, "platform"), platform, 1, 128)
            }
            SrLanguageCall::GotoPath { doc, path: target } => {
                doc_name(path, doc)?;
                validate::string(&join(path, "path"), target, 1, 4096)
            }
            SrLanguageCall::Platforms { language: _ }
            | SrLanguageCall::Versions { language: _ } => Ok(()),
        }
    }
}

impl Validate for SrLanguageClientMessage {
    fn validate_at(&mut self, path: &str) -> Result<(), ValidationError> {
        match self {
            SrLanguageClientMessage::Open {
                doc,
                language: _,
                text: body,
            } => {
                doc_name(path, doc)?;
                text(path, body)
            }
            SrLanguageClientMessage::Change { doc, text: body } => {
                doc_name(path, doc)?;
                text(path, body)
            }
            SrLanguageClientMessage::Close { doc } => doc_name(path, doc),
            SrLanguageClientMessage::Call { id: _, call } => call.validate_at(&join(path, "call")),
            SrLanguageClientMessage::Setup {
                language: _,
                version,
            } => validate::opt_string(&join(path, "version"), version, 1, 64),
            SrLanguageClientMessage::Restart { language: _ } => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SrConfigFormat {
    Brace,
    Flat,
    Classic,
}

impl SrConfigFormat {
    /// The format of a name srpls reports; anything else is none.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "brace" => Some(SrConfigFormat::Brace),
            "flat" => Some(SrConfigFormat::Flat),
            "classic" => Some(SrConfigFormat::Classic),
            _ => None,
        }
    }
}

/// What the language server found in a document.
#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SrDocumentState {
    pub format: Option<SrConfigFormat>,
    /// The release the document is written for: its header, or the default.
    pub version: Option<String>,
    /// The release whose models check it, when not `version` itself.
    pub loaded_version: Option<String>,
    pub platform: Option<String>,
    pub models_loaded: Option<bool>,
    /// No models of `version` on this computer.
    pub models_missing: Option<bool>,
    /// The release whose models setup would download for it, when Nokia published one.
    pub download_version: Option<String>,
    /// Nokia's releases are being read to choose `download_version`.
    pub finding_models: Option<bool>,
    /// Models were just downloaded for it and srpls is reading them.
    pub loading_models: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SrServerStatus {
    /// Not downloaded yet: setup downloads it.
    Missing,
    /// No build of the language server for this computer.
    Unsupported,
    Installing,
    Starting,
    Running,
    /// Not running: nothing of this language is open.
    Stopped,
    Failed,
}

/// What a download brings (`SrDownloadProgress.what`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SrDownloadWhat {
    Server,
    Models,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrDownloadProgress {
    pub what: SrDownloadWhat,
    pub version: Option<String>,
    /// Bytes received so far (compressed).
    pub received: u64,
    pub total: Option<u64>,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SrServerState {
    pub status: SrServerStatus,
    /// Why it failed, or what a download stopped on.
    pub message: Option<String>,
    pub download: Option<SrDownloadProgress>,
    /// The release of srpls Muxus runs: the one it pins, or the one before while that cannot
    /// be downloaded.
    pub server_version: String,
    /// srpls was set up in this release before; the one Muxus pins is downloading in its place.
    pub updating_from: Option<String>,
    /// Names of the semantic token types, by index, once running.
    pub token_types: Option<Vec<String>>,
}

/// What the backend sends to a window.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum SrLanguageServerMessage {
    /// The answer to the call with this id: `result` (JSON null where the server had nothing
    /// to say), or `error`. The results are srpls's own JSON, passed through as it gave them.
    Result {
        id: u64,
        result: Option<serde_json::Value>,
        error: Option<String>,
    },
    Diagnostics {
        doc: String,
        diagnostics: Vec<SrDiagnostic>,
    },
    Document {
        doc: String,
        state: SrDocumentState,
    },
    Server {
        language: SrLanguageId,
        state: SrServerState,
    },
    /// Highlighting changed without an edit (models loaded): ask for tokens again.
    Refresh {
        language: SrLanguageId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SrInventoryState {
    Up,
    Down,
}

/// One node of the SR Tree, as srpls gives it.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrInventoryNode {
    pub label: String,
    /// Zero-based; -1 for groups and for hardware only implied by a port.
    pub line: i32,
    pub detail: Option<String>,
    pub kind: Option<String>,
    pub state: Option<SrInventoryState>,
    /// In the order srpls wrote them.
    pub attrs: Option<serde_json::Map<String, serde_json::Value>>,
    pub children: Option<Vec<SrInventoryNode>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrVersions {
    /// Releases Nokia published models for, newest first; empty when offline.
    pub available: Vec<String>,
    /// Releases with models on this computer, newest first.
    pub installed: Vec<String>,
}

/// One value per language (`Record<SrLanguageId, T>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrPerLanguage<T> {
    pub sros: T,
    pub srlinux: T,
}

impl<T> SrPerLanguage<T> {
    pub fn get(&self, language: SrLanguageId) -> &T {
        match language {
            SrLanguageId::Sros => &self.sros,
            SrLanguageId::Srlinux => &self.srlinux,
        }
    }

    pub fn get_mut(&mut self, language: SrLanguageId) -> &mut T {
        match language {
            SrLanguageId::Sros => &mut self.sros,
            SrLanguageId::Srlinux => &mut self.srlinux,
        }
    }
}

/// The models of one release on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrInstalledModels {
    pub version: String,
    pub bytes: u64,
}

/// A language server that runs.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SrRunningServer {
    pub pid: u32,
    pub memory_bytes: Option<u64>,
}

/// What the settings show: the server program and the models on disk.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SrLanguageStatus {
    pub server_version: String,
    pub server_installed: bool,
    /// An older srpls on this computer: it checks until `server_version` is downloaded in its
    /// place.
    pub previous_version: Option<String>,
    pub supported: bool,
    /// Where the models are kept, shared with the VS Code extension.
    pub models_directory: String,
    pub models: SrPerLanguage<Vec<SrInstalledModels>>,
    /// JSON null for a language whose server does not run.
    pub running: SrPerLanguage<Option<SrRunningServer>>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn client(value: serde_json::Value) -> Result<SrLanguageClientMessage, ValidationError> {
        validate::parse_value(value)
    }

    #[test]
    fn languages_have_their_wire_names_and_labels() {
        assert_eq!(
            SrLanguageId::ALL.map(SrLanguageId::as_str),
            ["sros", "srlinux"]
        );
        assert_eq!(
            SrLanguageId::ALL.map(SrLanguageId::label),
            ["SR OS", "SR Linux"]
        );
        assert_eq!(SrLanguageId::parse("srlinux"), Some(SrLanguageId::Srlinux));
        assert_eq!(SrLanguageId::parse("junos"), None);
        assert_eq!(
            serde_json::to_value(SrLanguageId::Sros).unwrap(),
            json!("sros")
        );
    }

    #[test]
    fn client_messages_read_and_write_the_socket_json() {
        let cases = [
            json!({ "op": "open", "doc": "file:///r1.cfg", "language": "sros", "text": "configure {\n}\n" }),
            json!({ "op": "change", "doc": "a", "text": "" }),
            json!({ "op": "close", "doc": "a" }),
            json!({ "op": "call", "id": 7, "call": { "method": "completion", "doc": "a", "position": { "line": 1, "character": 4 } } }),
            json!({ "op": "call", "id": 8, "call": { "method": "format", "doc": "a", "tabSize": 4, "insertSpaces": true } }),
            json!({ "op": "call", "id": 9, "call": { "method": "semanticTokens", "doc": "a" } }),
            json!({ "op": "call", "id": 10, "call": { "method": "convert", "doc": "a", "cursorLine": -1 } }),
            json!({ "op": "call", "id": 11, "call": { "method": "setVersion", "doc": "a", "version": "25.10.R1" } }),
            json!({ "op": "call", "id": 12, "call": { "method": "setPlatform", "doc": "a", "platform": "7220-IXR-D3L" } }),
            json!({ "op": "call", "id": 13, "call": { "method": "gotoPath", "doc": "a", "path": "/configure router \"Base\"" } }),
            json!({ "op": "call", "id": 14, "call": { "method": "documentPaths", "doc": "a" } }),
            json!({ "op": "call", "id": 15, "call": { "method": "inventory", "doc": "a" } }),
            json!({ "op": "call", "id": 16, "call": { "method": "platforms", "language": "srlinux" } }),
            json!({ "op": "call", "id": 17, "call": { "method": "versions", "language": "sros" } }),
            json!({ "op": "call", "id": 18, "call": { "method": "hover", "doc": "a", "position": { "line": 0, "character": 0 } } }),
            json!({ "op": "call", "id": 19, "call": { "method": "symbols", "doc": "a" } }),
            json!({ "op": "call", "id": 20, "call": { "method": "folding", "doc": "a" } }),
            json!({ "op": "setup", "language": "srlinux" }),
            json!({ "op": "setup", "language": "srlinux", "version": "26.3.1" }),
            json!({ "op": "restart", "language": "sros" }),
        ];
        for case in cases {
            let message = client(case.clone()).unwrap_or_else(|error| panic!("{case}: {error}"));
            assert_eq!(serde_json::to_value(&message).unwrap(), case);
        }
    }

    #[test]
    fn client_messages_past_the_socket_limits_are_refused() {
        let refused = [
            json!({ "op": "open", "doc": "", "language": "sros", "text": "" }),
            json!({ "op": "open", "doc": "a".repeat(4097), "language": "sros", "text": "" }),
            json!({ "op": "open", "doc": "a", "language": "junos", "text": "" }),
            json!({ "op": "open", "doc": "a", "language": "sros", "text": "x".repeat(SR_TEXT_MAX + 1) }),
            json!({ "op": "change", "doc": "a", "text": "x".repeat(SR_TEXT_MAX + 1) }),
            json!({ "op": "close", "doc": "" }),
            json!({ "op": "call", "id": -1, "call": { "method": "symbols", "doc": "a" } }),
            json!({ "op": "call", "id": 1.5, "call": { "method": "symbols", "doc": "a" } }),
            json!({ "op": "call", "id": 1, "call": { "method": "symbols", "doc": "" } }),
            json!({ "op": "call", "id": 1, "call": { "method": "unknown", "doc": "a" } }),
            json!({ "op": "call", "id": 1, "call": { "method": "completion", "doc": "a", "position": { "line": 10_000_001, "character": 0 } } }),
            json!({ "op": "call", "id": 1, "call": { "method": "completion", "doc": "a", "position": { "line": 0, "character": 1_000_001 } } }),
            json!({ "op": "call", "id": 1, "call": { "method": "hover", "doc": "a", "position": { "line": -1, "character": 0 } } }),
            json!({ "op": "call", "id": 1, "call": { "method": "format", "doc": "a", "tabSize": 0, "insertSpaces": true } }),
            json!({ "op": "call", "id": 1, "call": { "method": "format", "doc": "a", "tabSize": 17, "insertSpaces": true } }),
            json!({ "op": "call", "id": 1, "call": { "method": "convert", "doc": "a", "cursorLine": -2 } }),
            json!({ "op": "call", "id": 1, "call": { "method": "convert", "doc": "a", "cursorLine": 10_000_001 } }),
            json!({ "op": "call", "id": 1, "call": { "method": "setVersion", "doc": "a", "version": "" } }),
            json!({ "op": "call", "id": 1, "call": { "method": "setVersion", "doc": "a", "version": "1".repeat(65) } }),
            json!({ "op": "call", "id": 1, "call": { "method": "setPlatform", "doc": "a", "platform": "p".repeat(129) } }),
            json!({ "op": "call", "id": 1, "call": { "method": "gotoPath", "doc": "a", "path": "" } }),
            json!({ "op": "call", "id": 1, "call": { "method": "gotoPath", "doc": "a", "path": "p".repeat(4097) } }),
            json!({ "op": "call", "id": 1, "call": { "method": "platforms", "language": "junos" } }),
            json!({ "op": "setup", "language": "sros", "version": "" }),
            json!({ "op": "setup", "language": "sros", "version": "1".repeat(65) }),
            json!({ "op": "restart" }),
            json!({ "op": "shutdown", "language": "sros" }),
        ];
        for case in refused {
            assert!(
                client(case.clone()).is_err(),
                "{}",
                &case.to_string()[..case.to_string().len().min(120)]
            );
        }
        // The limits themselves pass, and a text is measured as JavaScript measures it.
        let at_limit = [
            json!({ "op": "open", "doc": "a".repeat(4096), "language": "sros", "text": "x".repeat(SR_TEXT_MAX) }),
            json!({ "op": "change", "doc": "a", "text": "é".repeat(SR_TEXT_MAX / 2 + 1) }),
            json!({ "op": "call", "id": 0, "call": { "method": "completion", "doc": "a", "position": { "line": 10_000_000, "character": 1_000_000 } } }),
            json!({ "op": "call", "id": 0, "call": { "method": "format", "doc": "a", "tabSize": 16, "insertSpaces": false } }),
        ];
        for case in at_limit {
            assert!(client(case).is_ok());
        }
    }

    #[test]
    fn server_messages_write_what_the_client_reads() {
        let state = SrServerState {
            status: SrServerStatus::Installing,
            message: None,
            download: Some(SrDownloadProgress {
                what: SrDownloadWhat::Server,
                version: None,
                received: 1024,
                total: Some(4096),
            }),
            server_version: "0.1.8".into(),
            updating_from: Some("0.1.7".into()),
            token_types: None,
        };
        assert_eq!(
            serde_json::to_value(SrLanguageServerMessage::Server {
                language: SrLanguageId::Srlinux,
                state,
            })
            .unwrap(),
            json!({
                "op": "server",
                "language": "srlinux",
                "state": {
                    "status": "installing",
                    "download": { "what": "server", "received": 1024, "total": 4096 },
                    "serverVersion": "0.1.8",
                    "updatingFrom": "0.1.7",
                },
            })
        );
        assert_eq!(
            serde_json::to_value(SrLanguageServerMessage::Document {
                doc: "a".into(),
                state: SrDocumentState {
                    format: Some(SrConfigFormat::Brace),
                    version: Some("25.10.R1".into()),
                    models_loaded: Some(true),
                    models_missing: Some(false),
                    ..Default::default()
                },
            })
            .unwrap(),
            json!({
                "op": "document",
                "doc": "a",
                "state": { "format": "brace", "version": "25.10.R1", "modelsLoaded": true, "modelsMissing": false },
            })
        );
        assert_eq!(
            serde_json::to_value(SrLanguageServerMessage::Diagnostics {
                doc: "a".into(),
                diagnostics: vec![SrDiagnostic {
                    range: SrRange {
                        start: SrPosition {
                            line: 1,
                            character: 4
                        },
                        end: SrPosition {
                            line: 1,
                            character: 9
                        },
                    },
                    severity: Some(1),
                    message: "Unknown path element 'bogus'".into(),
                }],
            })
            .unwrap(),
            json!({
                "op": "diagnostics",
                "doc": "a",
                "diagnostics": [{
                    "range": { "start": { "line": 1, "character": 4 }, "end": { "line": 1, "character": 9 } },
                    "severity": 1,
                    "message": "Unknown path element 'bogus'",
                }],
            })
        );
        // An answer of nothing is null, as the socket wrote `result ?? null`; a failure has no result.
        assert_eq!(
            serde_json::to_value(SrLanguageServerMessage::Result {
                id: 3,
                result: Some(serde_json::Value::Null),
                error: None,
            })
            .unwrap(),
            json!({ "op": "result", "id": 3, "result": null })
        );
        assert_eq!(
            serde_json::to_value(SrLanguageServerMessage::Result {
                id: 4,
                result: None,
                error: Some("That file is not open.".into()),
            })
            .unwrap(),
            json!({ "op": "result", "id": 4, "error": "That file is not open." })
        );
        assert_eq!(
            serde_json::to_value(SrLanguageServerMessage::Refresh {
                language: SrLanguageId::Sros,
            })
            .unwrap(),
            json!({ "op": "refresh", "language": "sros" })
        );
    }

    #[test]
    fn the_status_writes_null_for_a_server_that_does_not_run() {
        let status = SrLanguageStatus {
            server_version: "0.1.8".into(),
            server_installed: false,
            previous_version: None,
            supported: true,
            models_directory: "/home/u/.srpls".into(),
            models: SrPerLanguage {
                sros: vec![],
                srlinux: vec![SrInstalledModels {
                    version: "26.3.1".into(),
                    bytes: 11,
                }],
            },
            running: SrPerLanguage {
                sros: None,
                srlinux: Some(SrRunningServer {
                    pid: 4242,
                    memory_bytes: None,
                }),
            },
        };
        let written = serde_json::to_value(&status).unwrap();
        assert_eq!(
            written,
            json!({
                "serverVersion": "0.1.8",
                "serverInstalled": false,
                "supported": true,
                "modelsDirectory": "/home/u/.srpls",
                "models": { "sros": [], "srlinux": [{ "version": "26.3.1", "bytes": 11 }] },
                "running": { "sros": null, "srlinux": { "pid": 4242 } },
            })
        );
        assert_eq!(
            serde_json::from_value::<SrLanguageStatus>(written).unwrap(),
            status
        );
    }

    #[test]
    fn an_inventory_node_reads_what_srpls_writes() {
        let node: SrInventoryNode = serde_json::from_value(json!({
            "label": "Ports",
            "line": -1,
            "children": [{
                "label": "1/1/c1",
                "line": 2,
                "detail": "enable",
                "kind": "port",
                "state": "up",
                "attrs": { "speed": "100G", "admin": "enable" },
            }],
        }))
        .unwrap();
        let port = &node.children.as_ref().unwrap()[0];
        assert_eq!((node.line, port.line), (-1, 2));
        assert_eq!(port.state, Some(SrInventoryState::Up));
        assert_eq!(
            port.attrs.as_ref().unwrap().keys().collect::<Vec<_>>(),
            ["speed", "admin"]
        );

        // What srpls 0.1.8 answered for an SR OS config with one port: nothing of it is lost.
        let answered = json!([{
            "label": "Hardware",
            "line": -1,
            "children": [{
                "label": "Card 1",
                "kind": "card",
                "attrs": { "id": "1", "title": "Card 1" },
                "line": -1,
                "children": [{
                    "label": "MDA 1",
                    "kind": "mda",
                    "attrs": { "id": "1", "title": "MDA 1" },
                    "line": -1,
                    "children": [{
                        "label": "1/1/c1",
                        "kind": "port",
                        "state": "up",
                        "attrs": { "id": "1/1/c1", "title": "Port 1/1/c1" },
                        "line": 2,
                    }],
                }],
            }],
        }]);
        let nodes: Vec<SrInventoryNode> = serde_json::from_value(answered.clone()).unwrap();
        assert_eq!(json!(nodes), answered);
    }
}
