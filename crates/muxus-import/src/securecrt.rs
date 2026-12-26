//! SecureCRT "Tools → Export Settings" XML (port of
//! `client/src/securecrt-import.ts`). SSH2, Telnet, serial and local-shell
//! sessions and the Send String buttons of the button bars are read;
//! passwords, keys, logon actions, embedded files and global settings never are.

use std::collections::{HashMap, HashSet};

use muxus_core::js;
use muxus_core::protocol::{SerialFlowControl, SerialParity, StopBits};
use roxmltree::{Document, Node, ParsingOptions};

use crate::portable::PortableConnections;
use crate::session::{
    ImportError, ImportedAuthMode, ImportedCommandBar, ImportedCommandButton,
    ImportedLocalShellSession, ImportedSerialSession, ImportedSession, ImportedSessionParseResult,
    ImportedSshSession, ImportedSshStorage, ImportedTelnetSession, SkippedImportedCommand,
    SkippedImportedSession, imported_connections,
};
use crate::text::{
    clean_import_name, js_parse_int, normalize_import_folder, parse_int_in, stable_import_id,
    strip_control_characters, unique_import_alias,
};

pub const MAX_SECURECRT_IMPORT_BYTES: usize = 20 * 1024 * 1024;

const MAX_GROUP_NAME_LENGTH: usize = 80;
const MAX_COMMAND_LENGTH: usize = 100_000;
const MAX_SECURECRT_SHELL_ARGUMENTS: usize = 64;
const MAX_SECURECRT_SHELL_ARGUMENT_LENGTH: usize = 4096;

/// Parse SSH, Telnet, serial and local-shell sessions, and the button bars,
/// from a SecureCRT XML export. The error message is meant for the user.
pub fn parse_securecrt_sessions(text: &str) -> Result<ImportedSessionParseResult, ImportError> {
    if text.len() > MAX_SECURECRT_IMPORT_BYTES {
        return Err(ImportError::new(
            "That SecureCRT file is larger than 20 MB.",
        ));
    }
    // The exported configuration can contain encrypted secrets and embedded
    // files. DTDs/entities are never part of the format and are rejected before
    // an untrusted document reaches the XML parser.
    if has_declaration(text) {
        return Err(ImportError::new(
            "SecureCRT XML with declarations or entities is not supported.",
        ));
    }

    let options = ParsingOptions {
        allow_dtd: false,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(text, options)
        .map_err(|_| ImportError::new("That SecureCRT XML file is malformed."))?;
    let root = document.root_element();
    if tag_name(root) != "VanDyke"
        || root
            .descendants()
            .any(|node| node.is_element() && tag_name(node) == "parsererror")
    {
        return Err(ImportError::new(
            "That is not a valid SecureCRT XML export.",
        ));
    }
    let sessions_root =
        direct_elements(root, "key").find(|element| element.attribute("name") == Some("Sessions"));
    let command_bars = parse_securecrt_button_bars(root);
    if sessions_root.is_none() && command_bars.is_empty() {
        return Err(ImportError::new(
            "No SecureCRT Sessions or Button Bars section was found in this XML file.",
        ));
    }

    let mut parser = Parser::default();
    if let Some(sessions_root) = sessions_root {
        for key in direct_elements(sessions_root, "key") {
            parser.visit(key, &[], &[]);
        }
    }
    if parser.sessions.is_empty() && command_bars.is_empty() {
        return Err(ImportError::new(
            "No supported SSH, Telnet, serial or local-shell sessions were found in this SecureCRT file.",
        ));
    }
    // A session can name a bar that was deleted since; only link bars this file
    // carries. Default is the bar sessions show until another one is picked, so
    // it says nothing about the host and leaves the bar choice to the user.
    let bar_ids: HashMap<&str, &str> = command_bars
        .iter()
        .filter(|bar| !bar.is_default())
        .map(|bar| (bar.name.as_str(), bar.id.as_str()))
        .collect();
    for (session, bar) in parser.sessions.iter_mut().zip(&parser.session_bars) {
        if let Some(id) = bar_ids.get(bar.as_str()) {
            session.set_command_button_group(Some((*id).to_owned()));
        }
    }
    Ok(ImportedSessionParseResult {
        ignored_count: parser.skipped_sessions.len(),
        sessions: parser.sessions,
        skipped_sessions: parser.skipped_sessions,
        command_bars,
    })
}

pub fn securecrt_connections<'a>(
    sessions: impl IntoIterator<Item = &'a ImportedSession>,
    ssh_storage: ImportedSshStorage,
) -> PortableConnections {
    imported_connections(sessions, "SecureCRT", ssh_storage)
}

#[derive(Default)]
struct Parser {
    sessions: Vec<ImportedSession>,
    /// For each session, the button bar SecureCRT shows for it (`""`: none named).
    session_bars: Vec<String>,
    aliases: HashSet<String>,
    profile_ids: HashSet<String>,
    session_ids: HashSet<String>,
    skipped_sessions: Vec<SkippedImportedSession>,
}

impl Parser {
    fn add(&mut self, session: ImportedSession, button_bar: String) {
        self.sessions.push(session);
        self.session_bars.push(button_bar);
    }

    fn visit(&mut self, key: Node<'_, '_>, folders: &[String], source_path: &[String]) {
        let raw_name = key.attribute("name").unwrap_or("");
        let name = clean_import_name(raw_name);
        let mut next_source_path = source_path.to_vec();
        next_source_path.push(raw_name.to_owned());
        let is_session = direct_value(key, "dword", &["Is Session"]) == "1";
        if !is_session {
            let mut next_folders = folders.to_vec();
            if !name.is_empty() {
                next_folders.push(name);
            }
            for child in direct_elements(key, "key") {
                self.visit(child, &next_folders, &next_source_path);
            }
            return;
        }

        let protocol = direct_value(key, "string", &["Protocol Name"]);
        if folders.is_empty() && is_session_template(raw_name, &protocol) {
            return;
        }

        let button_bar =
            securecrt_bar_name(&direct_value(key, "string", &["User Button Bar Name"]));
        let normalized_protocol = protocol.to_lowercase();
        let folder = normalize_import_folder(&folders.join("/"));
        let source_key = next_source_path.join("\0");
        let skip = |skipped: &mut Vec<SkippedImportedSession>,
                    reason: String,
                    fallback: Option<String>| {
            let display = if !name.is_empty() {
                name.clone()
            } else {
                fallback
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "Unnamed session".to_owned())
            };
            skipped.push(SkippedImportedSession {
                id: format!("securecrt-skipped-{}", skipped.len()),
                name: display,
                folder: folder.clone(),
                reason,
            });
        };
        if name.is_empty() {
            let fallback = clean_option_value(&direct_value(
                key,
                "string",
                &["Hostname", "Mac Com Port", "Com Port", "Port"],
            ));
            skip(
                &mut self.skipped_sessions,
                "Session has no name".to_owned(),
                Some(fallback),
            );
            return;
        }

        if normalized_protocol == "ssh2" {
            let host = clean_option_value(&direct_value(key, "string", &["Hostname"]));
            if host.is_empty() {
                skip(
                    &mut self.skipped_sessions,
                    "SSH session has no hostname".to_owned(),
                    None,
                );
                return;
            }
            let username = Some(clean_option_value(&direct_value(
                key,
                "string",
                &["Username"],
            )))
            .filter(|value| !value.is_empty());
            let port = parse_int_in(&direct_value(key, "dword", &["[SSH2] Port"]), 1, 65_535)
                .map_or(22, |port| port as u16);
            let authentications: HashSet<String> =
                direct_value(key, "string", &["SSH2 Authentications V2"])
                    .to_lowercase()
                    .split(',')
                    .map(|value| js::js_trim(value).to_owned())
                    .filter(|value| !value.is_empty())
                    .collect();
            let has_password = authentications.contains("password")
                || authentications.contains("keyboard-interactive");
            let auth_mode = if !authentications.contains("publickey") && has_password {
                ImportedAuthMode::Password
            } else {
                ImportedAuthMode::Key
            };
            let alias = unique_import_alias(&name, &host, &self.aliases, "securecrt-host");
            self.aliases.insert(alias.clone());
            let id = unique_stable_id(
                stable_import_id("securecrt-session", &source_key),
                &self.session_ids,
            );
            self.session_ids.insert(id.clone());
            self.add(
                ImportedSession::Ssh(ImportedSshSession {
                    id,
                    name,
                    alias,
                    host,
                    port,
                    username,
                    folder,
                    auth_mode,
                    identity_file: None,
                    remote_command: None,
                    jump_host: None,
                    command_button_group: None,
                }),
                button_bar,
            );
            return;
        }

        if normalized_protocol == "telnet" {
            let host = clean_option_value(&direct_value(key, "string", &["Hostname"]));
            if host.is_empty() {
                skip(
                    &mut self.skipped_sessions,
                    "Telnet session has no hostname".to_owned(),
                    None,
                );
                return;
            }
            let port = parse_int_in(&direct_value(key, "dword", &["Port"]), 1, 65_535)
                .map_or(23, |port| port as u16);
            let id = unique_stable_id(
                stable_import_id("securecrt-telnet", &source_key),
                &self.session_ids,
            );
            self.session_ids.insert(id.clone());
            self.add(
                ImportedSession::Telnet(ImportedTelnetSession {
                    id,
                    name,
                    host,
                    port,
                    folder,
                    command_button_group: None,
                }),
                button_bar,
            );
            return;
        }

        if normalized_protocol == "serial" {
            let path = clean_serial_path(&direct_value(
                key,
                "string",
                &["Mac Com Port", "Com Port", "Port"],
            ));
            if path.is_empty() {
                skip(
                    &mut self.skipped_sessions,
                    "Serial session has no port".to_owned(),
                    None,
                );
                return;
            }
            let baud_rate = parse_int_in(
                &direct_value(key, "dword", &["Mac Baud Rate", "Baud Rate"]),
                1,
                12_000_000,
            )
            .unwrap_or(115_200);
            let data_bits =
                serial_data_bits(&direct_value(key, "dword", &["Mac Data Bits", "Data Bits"]));
            let stop_bits =
                serial_stop_bits(&direct_value(key, "dword", &["Mac Stop Bits", "Stop Bits"]));
            let parity = serial_parity(&direct_value(key, "dword", &["Mac Parity", "Parity"]));
            let hardware_flow = enabled(key, &["Mac CTS Flow", "CTS Flow"])
                || enabled(key, &["Mac DSR Flow", "DSR Flow"])
                || direct_value(key, "dword", &["Mac DTR Flow Control", "DTR Flow Control"]) == "2"
                || direct_value(key, "dword", &["Mac RTS Flow Control", "RTS Flow Control"]) == "2";
            let software_flow = enabled(key, &["Mac XON Flow", "XON Flow"]);
            let profile_id = unique_stable_id(
                stable_import_id("securecrt-serial", &source_key),
                &self.profile_ids,
            );
            self.profile_ids.insert(profile_id.clone());
            self.add(
                ImportedSession::Serial(ImportedSerialSession {
                    id: profile_id.clone(),
                    name,
                    profile_id,
                    path,
                    baud_rate,
                    data_bits,
                    stop_bits,
                    parity,
                    flow_control: if hardware_flow {
                        SerialFlowControl::Hardware
                    } else if software_flow {
                        SerialFlowControl::Software
                    } else {
                        SerialFlowControl::None
                    },
                    folder,
                    command_button_group: None,
                }),
                button_bar,
            );
            return;
        }

        if comparable_name(&protocol) == "localshell" {
            let profile_id = unique_stable_id(
                stable_import_id("securecrt-local", &source_key),
                &self.profile_ids,
            );
            self.profile_ids.insert(profile_id.clone());
            self.add(
                ImportedSession::Local(ImportedLocalShellSession {
                    id: profile_id.clone(),
                    name,
                    profile_id,
                    shell: clean_option_value(&direct_value(key, "string", &["Shell Path"])),
                    args: securecrt_shell_arguments(&direct_value(
                        key,
                        "string",
                        &["Shell Arguments"],
                    )),
                    cwd: clean_option_value(&direct_value(
                        key,
                        "string",
                        &["Local Shell Initial Folder"],
                    )),
                    folder,
                    command_button_group: None,
                }),
                button_bar,
            );
            return;
        }

        let reason = if protocol.is_empty() {
            "Session does not specify a supported protocol".to_owned()
        } else {
            format!("Protocol “{protocol}” is not supported")
        };
        skip(&mut self.skipped_sessions, reason, None);
    }
}

/// SecureCRT's templates for new sessions: `Default` and `Default_<protocol>`,
/// such as Default_Serial. A session of the user's named Default_gw is not one.
fn is_session_template(name: &str, protocol: &str) -> bool {
    if name == "Default" {
        return true;
    }
    // `/^Default_(.+)$/`: the rest of the name, on one line.
    name.strip_prefix("Default_").is_some_and(|suffix| {
        !suffix.is_empty()
            && !suffix.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
            && comparable_name(suffix) == comparable_name(protocol)
    })
}

/// Lower case, with everything but `a-z0-9` removed.
fn comparable_name(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

/// A bar name as both the bar and the sessions naming it are read.
fn securecrt_bar_name(value: &str) -> String {
    let name = clean_import_name(value);
    js::js_trim(js::utf16_prefix(&name, MAX_GROUP_NAME_LENGTH)).to_owned()
}

/// Button bars from the export's `ButtonBarV<n>` key (the highest `n`): one
/// `<array name="Bar">` per bar and one `<string>ACTION,argument,label,…</string>`
/// per button.
fn parse_securecrt_button_bars(root: Node<'_, '_>) -> Vec<ImportedCommandBar> {
    let mut section: Option<(f64, Node<'_, '_>)> = None;
    for element in direct_elements(root, "key") {
        let version = element
            .attribute("name")
            .and_then(|name| name.strip_prefix("ButtonBarV"))
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse::<f64>().ok());
        let Some(version) = version else {
            continue;
        };
        // Of two keys with the same number, the first one is read.
        if section.is_none_or(|(highest, _)| version > highest) {
            section = Some((version, element));
        }
    }
    let Some((_, section)) = section else {
        return Vec::new();
    };

    let mut bars = Vec::new();
    let mut ids = HashSet::new();
    for array in direct_elements(section, "array") {
        let name = securecrt_bar_name(array.attribute("name").unwrap_or(""));
        if name.is_empty() {
            continue;
        }
        let id = unique_stable_id(stable_import_id("securecrt-bar", &name), &ids);
        ids.insert(id.clone());
        let mut bar = ImportedCommandBar {
            id,
            is_default: (name == "Default").then_some(true),
            name,
            buttons: Vec::new(),
            skipped: Vec::new(),
        };
        for element in direct_elements(array, "string") {
            match parse_securecrt_button(&text_content(element)) {
                Ok(button) => bar.buttons.push(button),
                Err(skipped) => bar.skipped.push(skipped),
            }
        }
        bars.push(bar);
    }
    bars
}

/// One button: `ACTION,argument,label,,,<n>,<n>,` with an optional description
/// (SecureCRT 9.4+) before the trailing comma. Commas inside the argument are
/// not escaped, so the label is located from the right. `Err` says why a
/// button cannot be imported.
pub fn parse_securecrt_button(line: &str) -> Result<ImportedCommandButton, SkippedImportedCommand> {
    let mut fields: Vec<&str> = line.split(',').collect();
    if fields.last() == Some(&"") {
        fields.pop();
    }
    let action = fields.first().map_or("", |field| js::js_trim(field));
    let digits = |index: usize| {
        fields
            .get(index)
            .is_some_and(|field| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
    };
    let numbers_at = [fields.len().checked_sub(2), fields.len().checked_sub(3)]
        .into_iter()
        .flatten()
        .find(|&index| index >= 5 && digits(index) && digits(index + 1));
    let Some(numbers_at) = numbers_at else {
        return Err(SkippedImportedCommand {
            label: if action.is_empty() {
                "Unnamed button".to_owned()
            } else {
                action.to_owned()
            },
            reason: "Unrecognized button format".to_owned(),
        });
    };
    let label_at = numbers_at - 3;
    let label = clean_import_name(fields.get(label_at).copied().unwrap_or(""));
    if action != "SEND" {
        return Err(SkippedImportedCommand {
            label: if label.is_empty() {
                action.to_owned()
            } else {
                label
            },
            reason: if action.starts_with("MENU_") {
                format!("Menu function {action} has no Muxus equivalent")
            } else {
                format!("“{action}” buttons are not supported")
            },
        });
    }
    let mut converted = securecrt_send_string(&fields[1..label_at].join(","));
    if label_at > 2 {
        converted.warnings.push(
            "The command contains commas; check that the label was read correctly".to_owned(),
        );
    }
    let skipped = |label: String, reason: &str| SkippedImportedCommand {
        label: if label.is_empty() {
            "Unnamed button".to_owned()
        } else {
            label
        },
        reason: reason.to_owned(),
    };
    if converted.command.is_empty() && !converted.send_enter {
        return Err(skipped(label, "Button sends nothing"));
    }
    if js::utf16_len(&converted.command) > MAX_COMMAND_LENGTH {
        return Err(skipped(label, "Command is longer than 100,000 characters"));
    }
    Ok(ImportedCommandButton {
        label,
        command: converted.command,
        send_enter: converted.send_enter,
        warnings: converted.warnings,
    })
}

/// What a SecureCRT Send String types in Muxus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecureCrtSendString {
    pub command: String,
    pub send_enter: bool,
    pub warnings: Vec<String>,
}

/// Turn a SecureCRT Send String into the literal text a Muxus button types.
/// CR, LF and CRLF all become one line break (sent as Enter); a final one
/// becomes "press Enter". Pauses, clipboard and client values cannot be
/// reproduced and are dropped with a warning.
pub fn securecrt_send_string(text: &str) -> SecureCrtSendString {
    let mut warnings: Vec<String> = Vec::new();
    let mut warn = |warning: String| {
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    };
    let characters: Vec<char> = text.chars().collect();
    let mut output = String::new();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        index += 1;
        if character != '\\' {
            output.push(character);
            continue;
        }
        let Some(&escape) = characters.get(index) else {
            break;
        };
        match escape {
            'r' => output.push('\r'),
            'n' => output.push('\n'),
            't' => output.push('\t'),
            'b' => output.push('\u{8}'),
            'e' => output.push('\u{1b}'),
            '\\' => output.push('\\'),
            'p' => warn("One-second pauses (\\p) were removed".to_owned()),
            'v' => warn("Clipboard paste (\\v) was removed".to_owned()),
            _ => {
                if let Some(value) = client_value_escape(escape) {
                    warn(format!("The {value} placeholder (\\{escape}) was removed"));
                } else if let Some(code) = octal_code(&characters[index..]) {
                    output.push(code);
                    index += 2;
                } else {
                    // SecureCRT drops a backslash followed by anything it does not know.
                    warn(format!("Unknown escape \\{escape} was removed"));
                }
            }
        }
        index += 1;
    }
    let command = output.replace("\r\n", "\n").replace('\r', "\n");
    let send_enter = command.ends_with('\n');
    SecureCrtSendString {
        command: match command.strip_suffix('\n') {
            Some(rest) => rest.to_owned(),
            None => command,
        },
        send_enter,
        warnings,
    }
}

/// Send String escapes that expand to values of the SecureCRT client machine.
fn client_value_escape(escape: char) -> Option<&'static str> {
    Some(match escape {
        'a' => "IPv6 address",
        'c' => "computer name",
        'i' => "IPv4 address",
        'l' => "login name",
        'm' => "MAC address",
        'u' => "session username",
        _ => return None,
    })
}

/// The character of three octal digits at the start of `characters`.
fn octal_code(characters: &[char]) -> Option<char> {
    let digits = characters.get(..3)?;
    let mut code = 0;
    for digit in digits {
        code = code * 8 + digit.to_digit(8)?;
    }
    char::from_u32(code)
}

/// `/<!\s*(?:DOCTYPE|ENTITY)\b/i`.
fn has_declaration(text: &str) -> bool {
    text.match_indices("<!").any(|(index, _)| {
        let rest = text[index + 2..].trim_start_matches(js::is_js_whitespace);
        ["DOCTYPE", "ENTITY"].iter().any(|keyword| {
            rest.get(..keyword.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(keyword))
                && !rest[keyword.len()..]
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    })
}

/// The element's qualified name as written (`Element.tagName` in an XML document).
fn tag_name<'a>(node: Node<'a, '_>) -> &'a str {
    let source = &node.document().input_text()[node.range()];
    let name = source.strip_prefix('<').unwrap_or(source);
    let end = name
        .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .unwrap_or(name.len());
    &name[..end]
}

fn direct_elements<'a, 'input: 'a>(
    parent: Node<'a, 'input>,
    tag: &'a str,
) -> impl Iterator<Item = Node<'a, 'input>> + 'a {
    parent
        .children()
        .filter(move |child| child.is_element() && tag_name(*child) == tag)
}

/// The trimmed text of the first direct `<tag>` child named any of `names`,
/// in document order (not in the order of `names`).
fn direct_value(parent: Node<'_, '_>, tag: &str, names: &[&str]) -> String {
    for child in direct_elements(parent, tag) {
        if names.contains(&child.attribute("name").unwrap_or("")) {
            return js::js_trim(&text_content(child)).to_owned();
        }
    }
    String::new()
}

/// `Node.textContent`: every descendant text node, CDATA included.
fn text_content(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(Node::is_text)
        .filter_map(|text| text.text())
        .collect()
}

fn enabled(parent: Node<'_, '_>, names: &[&str]) -> bool {
    direct_value(parent, "dword", names) == "1"
}

/// A value that can go into ssh_config: no quotes, at most 4096 UTF-16 units.
fn clean_option_value(value: &str) -> String {
    let stripped = strip_control_characters(value);
    let cleaned = js::js_trim(&stripped);
    if !cleaned.is_empty() && !cleaned.contains('"') && js::utf16_len(cleaned) <= 4096 {
        cleaned.to_owned()
    } else {
        String::new()
    }
}

fn clean_serial_path(value: &str) -> String {
    let stripped = strip_control_characters(value);
    let cleaned = js::js_trim(&stripped);
    if js::utf16_len(cleaned) <= 4096 {
        cleaned.to_owned()
    } else {
        String::new()
    }
}

/// SecureCRT stores local-shell arguments as one command line: split at
/// white space, with double quotes around an argument that contains some.
fn securecrt_shell_arguments(value: &str) -> Vec<String> {
    let stripped = strip_control_characters(value);
    let cleaned: Vec<char> = js::js_trim(&stripped).chars().collect();
    let argument = |characters: &[char]| {
        let text: String = characters.iter().collect();
        js::utf16_prefix(&text, MAX_SECURECRT_SHELL_ARGUMENT_LENGTH).to_owned()
    };
    let mut arguments = Vec::new();
    let mut index = 0;
    while index < cleaned.len() && arguments.len() < MAX_SECURECRT_SHELL_ARGUMENTS {
        while index < cleaned.len() && js::is_js_whitespace(cleaned[index]) {
            index += 1;
        }
        if index >= cleaned.len() {
            break;
        }
        if cleaned[index] == '"' {
            index += 1;
            let start = index;
            while index < cleaned.len() && cleaned[index] != '"' {
                index += 1;
            }
            arguments.push(argument(&cleaned[start..index]));
            if index < cleaned.len() {
                index += 1;
            }
            continue;
        }
        let start = index;
        while index < cleaned.len() && !js::is_js_whitespace(cleaned[index]) {
            index += 1;
        }
        arguments.push(argument(&cleaned[start..index]));
    }
    arguments
}

fn serial_data_bits(value: &str) -> u8 {
    match js_parse_int(value) {
        Some(bits) if bits == 5.0 || bits == 6.0 || bits == 7.0 || bits == 8.0 => bits as u8,
        _ => 8,
    }
}

fn serial_stop_bits(value: &str) -> StopBits {
    match value {
        "1" => StopBits::OnePointFive,
        "2" => StopBits::Two,
        _ => StopBits::One,
    }
}

fn serial_parity(value: &str) -> SerialParity {
    match js_parse_int(value) {
        Some(1.0) => SerialParity::Odd,
        Some(2.0) => SerialParity::Even,
        Some(3.0) => SerialParity::Mark,
        Some(4.0) => SerialParity::Space,
        _ => SerialParity::None,
    }
}

fn unique_stable_id(base: String, used: &HashSet<String>) -> String {
    if !used.contains(&base) {
        return base;
    }
    let mut suffix = 2;
    while used.contains(&format!("{base}-{suffix}")) {
        suffix += 1;
    }
    format!("{base}-{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_are_found_like_the_typescript_pattern() {
        assert!(has_declaration("<!DOCTYPE x>"));
        assert!(has_declaration("<! \u{3000}doctype x>"));
        assert!(has_declaration("<!ENTITY"));
        assert!(has_declaration("<!ENTITY-x"));
        assert!(!has_declaration("<!ENTITYx"));
        assert!(!has_declaration("<!-- DOCTYPE -->"));
        assert!(!has_declaration("<VanDyke/>"));
    }
}
