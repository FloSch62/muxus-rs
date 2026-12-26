//! Hosts: Muxus metadata for OpenSSH aliases, Muxus-owned saved hosts,
//! sidebar groups and order, saved management requests and pinned remote
//! desktop identities.

use std::collections::{HashMap, HashSet};

use muxus_core::api::{
    AntiIdle, ExternalPasswordRef, HostKeywordHighlightConfig, LoginSequence, ManagedHostRef,
    OpenSshMetadataPatch, OpenSshProfileMetadata, SavedHostKind, SavedHostProfile,
    SavedHostProfileInput, TerminalBackspaceKey, TerminalEnterKey,
};
use muxus_core::js::Patch;
use muxus_core::management::{
    ManagementProtocol, SavedManagementRequest, SavedManagementRequestInput,
};
use muxus_core::paste_pacing::PastePromptWaitSetting;
use muxus_core::protocol::SavedHostSessionProfile;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value};

use super::{
    Database, DbError, DbResult, assert_secret_free, optional_string, optional_timestamp,
    require_non_empty, utc_timestamp,
};
use crate::ids::nanoid;

/// Kinds stored as Muxus-owned saved hosts (everything but OpenSSH metadata rows).
pub(super) const SAVED_HOST_KINDS_SQL: &str =
    "('ssh', 'serial', 'telnet', 'rdp', 'vnc', 'gnmi', 'netconf', 'web')";

/// The metadata of every OpenSSH alias; [`metadata_by_alias_sql`] narrows it to one.
const OPEN_SSH_METADATA_SQL: &str = "
      SELECT
        profiles.id,
        profiles.name,
        profiles.ssh_alias,
        profiles.group_id,
        profiles.sort_order,
        profiles.color,
        profiles.icon,
        profiles.terminal_scheme,
        profiles.terminal_font_color,
        profiles.terminal_background_color,
        profiles.keyword_highlights_json,
        profiles.command_button_group,
        profiles.paste_line_delay_ms,
        profiles.paste_char_delay_ms,
        profiles.paste_prompt_wait_json,
        profiles.anti_idle_json,
        profiles.backspace_key,
        profiles.enter_key,
        profiles.implicit_cr,
        profiles.local_echo,
        profiles.disable_sftp,
        profiles.console_compatibility,
        profiles.system_openssh,
        profiles.discover_environments,
        profiles.source_control,
        profiles.login_sequence_json,
        profiles.password_ref_json,
        profiles.shared_source_id,
        profiles.proxy_jump_fallbacks_json,
        profiles.last_connected_at,
        profiles.connect_count,
        groups.name AS group_name
      FROM connection_profiles AS profiles
      LEFT JOIN connection_groups AS groups ON groups.id = profiles.group_id
      WHERE profiles.kind = 'openssh'";

fn metadata_by_alias_sql() -> String {
    format!("{OPEN_SSH_METADATA_SQL} AND profiles.ssh_alias = ?")
}

/// Asking for more aliases than this reads the table once instead of one
/// lookup per alias (`aliasMetadata`).
const BULK_ALIAS_LOOKUP: usize = 64;

fn saved_host_sql(filter: &str) -> String {
    format!(
        "
        SELECT profiles.*, groups.name AS group_name
        FROM connection_profiles AS profiles
        LEFT JOIN connection_groups AS groups ON groups.id = profiles.group_id
        WHERE {filter} AND profiles.kind IN {SAVED_HOST_KINDS_SQL}
      "
    )
}

/// The metadata columns shared by OpenSSH rows and saved hosts.
#[derive(Debug, Clone)]
struct MetadataRow {
    id: String,
    name: String,
    ssh_alias: Option<String>,
    group_id: Option<String>,
    sort_order: Option<i64>,
    color: Option<String>,
    icon: Option<String>,
    terminal_scheme: Option<String>,
    terminal_font_color: Option<String>,
    terminal_background_color: Option<String>,
    keyword_highlights_json: Option<String>,
    command_button_group: Option<String>,
    paste_line_delay_ms: Option<i64>,
    paste_char_delay_ms: Option<i64>,
    paste_prompt_wait_json: Option<String>,
    anti_idle_json: Option<String>,
    backspace_key: Option<String>,
    enter_key: Option<String>,
    implicit_cr: bool,
    local_echo: bool,
    disable_sftp: bool,
    console_compatibility: bool,
    system_openssh: bool,
    discover_environments: Option<i64>,
    source_control: Option<i64>,
    login_sequence_json: Option<String>,
    password_ref_json: Option<String>,
    shared_source_id: Option<String>,
    proxy_jump_fallbacks_json: Option<String>,
    last_connected_at: Option<String>,
    connect_count: i64,
    group_name: Option<String>,
}

fn metadata_row(row: &Row<'_>) -> rusqlite::Result<MetadataRow> {
    Ok(MetadataRow {
        id: row.get("id")?,
        name: row.get("name")?,
        ssh_alias: row.get("ssh_alias")?,
        group_id: row.get("group_id")?,
        sort_order: row.get("sort_order")?,
        color: row.get("color")?,
        icon: row.get("icon")?,
        terminal_scheme: row.get("terminal_scheme")?,
        terminal_font_color: row.get("terminal_font_color")?,
        terminal_background_color: row.get("terminal_background_color")?,
        keyword_highlights_json: row.get("keyword_highlights_json")?,
        command_button_group: row.get("command_button_group")?,
        paste_line_delay_ms: row.get("paste_line_delay_ms")?,
        paste_char_delay_ms: row.get("paste_char_delay_ms")?,
        paste_prompt_wait_json: row.get("paste_prompt_wait_json")?,
        anti_idle_json: row.get("anti_idle_json")?,
        backspace_key: row.get("backspace_key")?,
        enter_key: row.get("enter_key")?,
        implicit_cr: row.get::<_, i64>("implicit_cr")? == 1,
        local_echo: row.get::<_, i64>("local_echo")? == 1,
        disable_sftp: row.get::<_, i64>("disable_sftp")? == 1,
        console_compatibility: row.get::<_, i64>("console_compatibility")? == 1,
        system_openssh: row.get::<_, i64>("system_openssh")? == 1,
        discover_environments: row.get("discover_environments")?,
        source_control: row.get("source_control")?,
        login_sequence_json: row.get("login_sequence_json")?,
        password_ref_json: row.get("password_ref_json")?,
        shared_source_id: row.get("shared_source_id")?,
        proxy_jump_fallbacks_json: row.get("proxy_jump_fallbacks_json")?,
        last_connected_at: row.get("last_connected_at")?,
        connect_count: row.get("connect_count")?,
        group_name: row.get("group_name")?,
    })
}

impl MetadataRow {
    /// `metadataFromRow` (an OpenSSH alias: with a display name and fallback
    /// jump routes) / the metadata of `savedHostFromRow`.
    fn metadata(&self, open_ssh: bool) -> OpenSshProfileMetadata {
        let with_display_name = open_ssh;
        OpenSshProfileMetadata {
            profile_id: self.id.clone(),
            sort_order: self.sort_order,
            display_name: if with_display_name && Some(&self.name) != self.ssh_alias.as_ref() {
                Some(self.name.clone())
            } else {
                None
            },
            group: optional_string(self.group_name.clone()),
            color: optional_string(self.color.clone()),
            icon: optional_string(self.icon.clone()),
            terminal_scheme: optional_string(self.terminal_scheme.clone()),
            terminal_font_color: optional_string(self.terminal_font_color.clone()),
            terminal_background_color: optional_string(self.terminal_background_color.clone()),
            keyword_highlights: keyword_highlights_from_json(
                self.keyword_highlights_json.as_deref(),
            ),
            command_button_group: optional_string(self.command_button_group.clone()),
            paste_line_delay_ms: self
                .paste_line_delay_ms
                .map(|value| value.clamp(0, i64::from(u32::MAX)) as u32),
            paste_char_delay_ms: self
                .paste_char_delay_ms
                .map(|value| value.clamp(0, i64::from(u32::MAX)) as u32),
            paste_prompt_wait: paste_prompt_wait_from_json(self.paste_prompt_wait_json.as_deref()),
            anti_idle: anti_idle_from_json(self.anti_idle_json.as_deref()),
            backspace_key: self.backspace_key(),
            enter_key: self.enter_key(),
            implicit_cr: self.implicit_cr.then_some(true),
            local_echo: self.local_echo.then_some(true),
            disable_sftp: self.disable_sftp.then_some(true),
            console_compatibility: self.console_compatibility.then_some(true),
            system_open_ssh: self.system_openssh.then_some(true),
            // NULL follows the global setting and is left out.
            discover_environments: self.discover_environments.map(|value| value == 1),
            source_control: self.source_control.map(|value| value == 1),
            login_sequence: login_sequence_from_json(self.login_sequence_json.as_deref()),
            password_ref: password_ref_from_json(self.password_ref_json.as_deref()),
            // Only Muxus-owned hosts are kept by a shared session list.
            shared_source_id: if open_ssh {
                None
            } else {
                optional_string(self.shared_source_id.clone())
            },
            proxy_jump_fallbacks: if open_ssh {
                jump_fallbacks_from_json(self.proxy_jump_fallbacks_json.as_deref())
            } else {
                None
            },
            last_connected_at: optional_timestamp(self.last_connected_at.clone()),
            connect_count: self.connect_count.max(0) as u64,
        }
    }
}

impl MetadataRow {
    /// Stored keys were validated when written; anything else keeps what xterm.js does.
    fn backspace_key(&self) -> Option<TerminalBackspaceKey> {
        self.backspace_key
            .as_deref()
            .and_then(TerminalBackspaceKey::parse)
    }

    fn enter_key(&self) -> Option<TerminalEnterKey> {
        self.enter_key.as_deref().and_then(TerminalEnterKey::parse)
    }
}

/// Stored settings were validated when written; a field of another type uses
/// the default. A timeout that is not a whole number of milliseconds is left
/// out as well (the TypeScript keeps any number; only whole ones are written).
fn paste_prompt_wait_from_json(value: Option<&str>) -> Option<PastePromptWaitSetting> {
    let parsed: Value = serde_json::from_str(value?).ok()?;
    let object = parsed.as_object()?;
    let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(PastePromptWaitSetting {
        prompt_pattern: text("promptPattern"),
        timeout_ms: object
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .and_then(|ms| u32::try_from(ms).ok()),
        error_pattern: text("errorPattern"),
    })
}

/// Stored settings were validated when written; anything unreadable counts as off.
fn anti_idle_from_json(value: Option<&str>) -> Option<AntiIdle> {
    let parsed: Value = serde_json::from_str(value?).ok()?;
    let object = parsed.as_object()?;
    Some(AntiIdle {
        interval_seconds: object
            .get("intervalSeconds")
            .and_then(Value::as_u64)
            .and_then(|seconds| u32::try_from(seconds).ok())?,
        text: object.get("text").and_then(Value::as_str)?.to_owned(),
        enter: object.get("enter").and_then(Value::as_bool)?,
    })
}

/// Fallback jump routes: the routes that are non-empty lists of non-empty
/// names; none at all reads as unset.
fn jump_fallbacks_from_json(value: Option<&str>) -> Option<Vec<Vec<String>>> {
    let parsed: Value = serde_json::from_str(value?).ok()?;
    let routes: Vec<Vec<String>> = parsed
        .as_array()?
        .iter()
        .filter_map(|route| {
            let hops = route.as_array()?;
            if hops.is_empty() {
                return None;
            }
            hops.iter()
                .map(|hop| {
                    hop.as_str()
                        .filter(|hop| !hop.is_empty())
                        .map(str::to_owned)
                })
                .collect::<Option<Vec<String>>>()
        })
        .collect();
    (!routes.is_empty()).then_some(routes)
}

/// A JSON column a patch sets, clears or keeps.
fn json_column<T: serde::Serialize>(
    patch: &Patch<T>,
    current: Option<String>,
) -> DbResult<Option<String>> {
    Ok(match patch {
        Patch::Keep => current,
        Patch::Clear => None,
        Patch::Set(value) => Some(serde_json::to_string(value)?),
    })
}

/// A 0/1 flag a patch sets or keeps; `null` is off.
fn flag_column(patch: &Patch<bool>, current: bool) -> bool {
    match patch {
        Patch::Keep => current,
        Patch::Clear => false,
        Patch::Set(value) => *value,
    }
}

/// Stored highlighting with the TypeScript's shape checks; anything
/// unreadable counts as none set.
fn keyword_highlights_from_json(value: Option<&str>) -> Option<HostKeywordHighlightConfig> {
    let parsed: Value = serde_json::from_str(value?).ok()?;
    let object = parsed.as_object()?;
    if !object.get("inheritGlobal").is_some_and(Value::is_boolean)
        || !object.get("rules").is_some_and(Value::is_array)
    {
        return None;
    }
    if let Some(profile_id) = object.get("profileId") {
        let valid = profile_id
            .as_str()
            .is_some_and(|id| !id.is_empty() && muxus_core::js::utf16_len(id) <= 200);
        if !valid {
            return None;
        }
    }
    serde_json::from_value(parsed).ok()
}

/// Stored sequences were validated when written; anything unreadable counts as none set.
/// The linked password-manager entry of a row (`passwordRefFromJson`): a reference needs
/// its source and entry; a title that is not text reads as none.
pub(super) fn password_ref_from_json(value: Option<&str>) -> Option<ExternalPasswordRef> {
    let stored: Value = serde_json::from_str(value.filter(|value| !value.is_empty())?).ok()?;
    let text = |key: &str| stored.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(ExternalPasswordRef {
        source_id: text("sourceId")?,
        entry_id: text("entryId")?,
        title: text("title").unwrap_or_default(),
        username: text("username").filter(|name| !name.is_empty()),
    })
}

pub(super) fn login_sequence_from_json(value: Option<&str>) -> Option<LoginSequence> {
    let parsed: Value = serde_json::from_str(value?).ok()?;
    if !parsed.get("steps").is_some_and(Value::is_array) {
        return None;
    }
    serde_json::from_value(parsed).ok()
}

/// A metadata patch's sequence as the column value: `Keep` keeps the current one.
pub(super) fn login_sequence_column(
    patch: &Patch<LoginSequence>,
    current: Option<String>,
) -> DbResult<Option<String>> {
    match patch {
        Patch::Keep => Ok(current),
        Patch::Clear => Ok(None),
        Patch::Set(sequence) => {
            let value = serde_json::to_value(sequence)?;
            assert_secret_free(&value, "loginSequence")?;
            Ok(Some(serde_json::to_string(sequence)?))
        }
    }
}

fn patched<T: Clone>(patch: &Patch<T>, current: Option<T>) -> Option<T> {
    match patch {
        Patch::Keep => current,
        Patch::Clear => None,
        Patch::Set(value) => Some(value.clone()),
    }
}

/// A saved host or an OpenSSH alias, for lookups that accept either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRef<'a> {
    Alias(&'a str),
    ProfileId(&'a str),
}

/// A host's own login sequence and the folder it lives in.
#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostLoginSequence {
    pub login_sequence: Option<LoginSequence>,
    pub group: Option<String>,
}

/// The kinds `createNativeConnection` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeConnectionKind {
    Ssh,
    Local,
    Serial,
    Telnet,
    Rdp,
    Vnc,
}

impl NativeConnectionKind {
    fn as_str(self) -> &'static str {
        match self {
            NativeConnectionKind::Ssh => "ssh",
            NativeConnectionKind::Local => "local",
            NativeConnectionKind::Serial => "serial",
            NativeConnectionKind::Telnet => "telnet",
            NativeConnectionKind::Rdp => "rdp",
            NativeConnectionKind::Vnc => "vnc",
        }
    }
}

/// A raw native connection row (`createNativeConnection`).
#[derive(Debug, Clone, PartialEq)]
pub struct NativeConnectionInput {
    pub kind: NativeConnectionKind,
    pub name: String,
    pub config: Value,
    pub credential_ref_id: Option<String>,
}

/// The pinned RDP certificate or VNC server key for a host.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DesktopIdentity {
    pub fingerprint: String,
    /// Describes what was pinned.
    pub subject: String,
}

fn metadata_by_alias(conn: &Connection, alias: &str) -> DbResult<Option<MetadataRow>> {
    Ok(conn
        .prepare_cached(&metadata_by_alias_sql())?
        .query_row([alias], metadata_row)
        .optional()?)
}

/// Every OpenSSH alias's row, read in one query.
fn open_ssh_rows(conn: &Connection) -> DbResult<HashMap<String, MetadataRow>> {
    let mut statement = conn.prepare_cached(OPEN_SSH_METADATA_SQL)?;
    let rows = statement.query_map([], metadata_row)?;
    let mut by_alias = HashMap::new();
    for row in rows {
        let row = row?;
        if let Some(alias) = row.ssh_alias.clone() {
            by_alias.insert(alias, row);
        }
    }
    Ok(by_alias)
}

/// The shared hosts link a Muxus-owned host came from, on a connection the caller holds.
pub(super) fn shared_source_for_saved_host_on(
    conn: &Connection,
    id: &str,
) -> DbResult<Option<String>> {
    let source: Option<Option<String>> = conn
        .query_row(
            "SELECT shared_source_id FROM connection_profiles WHERE id = ?",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(optional_string(source.flatten()))
}

fn ensure_open_ssh_profile(conn: &Connection, alias: &str) -> DbResult<MetadataRow> {
    if let Some(existing) = metadata_by_alias(conn, alias)? {
        return Ok(existing);
    }
    conn.execute(
        "
        INSERT INTO connection_profiles(id, kind, name, ssh_alias)
        VALUES (?, 'openssh', ?, ?)
      ",
        params![nanoid(), alias, alias],
    )?;
    metadata_by_alias(conn, alias)?
        .ok_or_else(|| DbError::NotFound("OpenSSH profile not found".into()))
}

/// Reuse group names case-insensitively so typing "work" and "Work" cannot
/// silently create two visually indistinguishable sidebar groups. A spelling
/// that differs only by case updates the row instead of being discarded, so
/// renaming a folder to fix its capitalization actually takes effect.
pub(super) fn group_id_for_name(conn: &Connection, name: Option<&str>) -> DbResult<Option<String>> {
    let Some(normalized) = name
        .map(muxus_core::js::js_trim)
        .filter(|name| !name.is_empty())
    else {
        return Ok(None);
    };
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT id, name FROM connection_groups WHERE name = ? COLLATE NOCASE ORDER BY created_at LIMIT 1",
            [normalized],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((id, existing_name)) = existing {
        if existing_name != normalized {
            conn.execute(
                "UPDATE connection_groups SET name = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
                params![normalized, id],
            )?;
        }
        return Ok(Some(id));
    }
    let id = nanoid();
    conn.execute(
        "INSERT INTO connection_groups(id, name) VALUES (?, ?)",
        params![id, normalized],
    )?;
    Ok(Some(id))
}

/// Write every metadata column of one row from a patch over its current
/// values. Fallback jump routes are only written for OpenSSH aliases; a saved
/// host keeps them in its profile.
fn apply_metadata_patch(
    conn: &Connection,
    current: &MetadataRow,
    name: &str,
    patch: &OpenSshMetadataPatch,
    open_ssh: bool,
) -> DbResult<()> {
    let group_id = match &patch.group {
        Patch::Keep => current.group_id.clone(),
        Patch::Clear => group_id_for_name(conn, None)?,
        Patch::Set(group) => group_id_for_name(conn, Some(group))?,
    };
    let keyword_highlights = match &patch.keyword_highlights {
        Patch::Keep => current.keyword_highlights_json.clone(),
        Patch::Clear => None,
        Patch::Set(config) => Some(serde_json::to_string(config)?),
    };
    conn.execute(
        "
        UPDATE connection_profiles
        SET name = ?,
            group_id = ?,
            color = ?,
            icon = ?,
            terminal_scheme = ?,
            terminal_font_color = ?,
            terminal_background_color = ?,
            keyword_highlights_json = ?,
            command_button_group = ?,
            paste_line_delay_ms = ?,
            paste_char_delay_ms = ?,
            paste_prompt_wait_json = ?,
            anti_idle_json = ?,
            backspace_key = ?,
            enter_key = ?,
            implicit_cr = ?,
            local_echo = ?,
            disable_sftp = ?,
            console_compatibility = ?,
            system_openssh = ?,
            discover_environments = ?,
            source_control = ?,
            login_sequence_json = ?,
            password_ref_json = ?,
            proxy_jump_fallbacks_json = ?,
            updated_at = CURRENT_TIMESTAMP
        WHERE id = ?
      ",
        params![
            name,
            group_id,
            patched(&patch.color, current.color.clone()),
            patched(&patch.icon, current.icon.clone()),
            patched(&patch.terminal_scheme, current.terminal_scheme.clone()),
            patched(
                &patch.terminal_font_color,
                current.terminal_font_color.clone()
            ),
            patched(
                &patch.terminal_background_color,
                current.terminal_background_color.clone()
            ),
            keyword_highlights,
            patched(
                &patch.command_button_group,
                current.command_button_group.clone()
            ),
            match patch.paste_line_delay_ms {
                Patch::Keep => current.paste_line_delay_ms,
                Patch::Clear => None,
                Patch::Set(value) => Some(i64::from(value)),
            },
            match patch.paste_char_delay_ms {
                Patch::Keep => current.paste_char_delay_ms,
                Patch::Clear => None,
                Patch::Set(value) => Some(i64::from(value)),
            },
            json_column(
                &patch.paste_prompt_wait,
                current.paste_prompt_wait_json.clone()
            )?,
            json_column(&patch.anti_idle, current.anti_idle_json.clone())?,
            match patch.backspace_key {
                Patch::Keep => current.backspace_key.clone(),
                Patch::Clear => None,
                Patch::Set(key) => Some(key.as_str().to_owned()),
            },
            match patch.enter_key {
                Patch::Keep => current.enter_key.clone(),
                Patch::Clear => None,
                Patch::Set(key) => Some(key.as_str().to_owned()),
            },
            flag_column(&patch.implicit_cr, current.implicit_cr),
            flag_column(&patch.local_echo, current.local_echo),
            patch.disable_sftp.unwrap_or(current.disable_sftp),
            patch
                .console_compatibility
                .unwrap_or(current.console_compatibility),
            patch.system_open_ssh.unwrap_or(current.system_openssh),
            match patch.discover_environments {
                Patch::Keep => current.discover_environments,
                Patch::Clear => None,
                Patch::Set(value) => Some(i64::from(value)),
            },
            match patch.source_control {
                Patch::Keep => current.source_control,
                Patch::Clear => None,
                Patch::Set(value) => Some(i64::from(value)),
            },
            login_sequence_column(&patch.login_sequence, current.login_sequence_json.clone())?,
            // Absent keeps the linked entry, null unlinks it (`setPasswordRef`).
            match &patch.password_ref {
                Patch::Keep => current.password_ref_json.clone(),
                Patch::Clear => None,
                Patch::Set(entry) => Some(serde_json::to_string(&entry.cleaned())?),
            },
            match &patch.proxy_jump_fallbacks {
                // Null or an empty list removes them.
                Patch::Set(routes) if open_ssh && !routes.is_empty() => {
                    Some(serde_json::to_string(routes)?)
                }
                Patch::Set(_) | Patch::Clear if open_ssh => None,
                _ => current.proxy_jump_fallbacks_json.clone(),
            },
            current.id,
        ],
    )?;
    Ok(())
}

/// The stored configuration of a saved host: the profile without its kind
/// and id, in the profile's own field order.
fn saved_host_config(profile: &SavedHostSessionProfile) -> DbResult<Map<String, Value>> {
    let Value::Object(mut map) = serde_json::to_value(profile)? else {
        return Err(DbError::Invalid("profile must be an object".into()));
    };
    map.shift_remove("kind");
    map.shift_remove("profileId");
    Ok(map)
}

/// `savedHostFromRow`: `{ kind, ...config, profileId: id }`.
fn saved_host_from_row(row: &Row<'_>) -> rusqlite::Result<DbResult<SavedHostProfile>> {
    let metadata = metadata_row(row)?;
    let kind: String = row.get("kind")?;
    let config: String = row.get("native_config_json")?;
    let created_at: String = row.get("created_at")?;
    let updated_at: String = row.get("updated_at")?;
    Ok((|| {
        let kind = SavedHostKind::parse(&kind)
            .ok_or_else(|| DbError::Invalid(format!("unknown saved host kind {kind}")))?;
        let mut profile = Map::new();
        profile.insert("kind".into(), Value::from(kind.as_str()));
        if let Value::Object(config) = serde_json::from_str::<Value>(&config)? {
            profile.extend(config);
        }
        profile.insert("profileId".into(), Value::from(metadata.id.clone()));
        let profile: SavedHostSessionProfile = serde_json::from_value(Value::Object(profile))?;
        Ok(SavedHostProfile {
            id: metadata.id.clone(),
            kind,
            name: metadata.name.clone(),
            profile,
            metadata: metadata.metadata(false),
            created_at: utc_timestamp(created_at),
            updated_at: utc_timestamp(updated_at),
        })
    })())
}

fn management_request_from_row(
    row: &Row<'_>,
) -> rusqlite::Result<DbResult<SavedManagementRequest>> {
    let id: String = row.get("id")?;
    let protocol: String = row.get("protocol")?;
    let profile_id: Option<String> = row.get("profile_id")?;
    let name: String = row.get("name")?;
    let request: String = row.get("request_json")?;
    let created_at: String = row.get("created_at")?;
    let updated_at: String = row.get("updated_at")?;
    Ok((|| {
        let protocol = ManagementProtocol::parse(&protocol)
            .ok_or_else(|| DbError::Invalid(format!("unknown management protocol {protocol}")))?;
        let request = match serde_json::from_str::<Value>(&request)? {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        Ok(SavedManagementRequest {
            id,
            protocol,
            profile_id: optional_string(profile_id),
            name,
            request,
            created_at: utc_timestamp(created_at),
            updated_at: utc_timestamp(updated_at),
        })
    })())
}

/// One Muxus-owned host, on a connection the caller holds.
pub(super) fn saved_host_on(conn: &Connection, id: &str) -> DbResult<Option<SavedHostProfile>> {
    let row = conn
        .query_row(
            &saved_host_sql("profiles.id = ?"),
            [id],
            saved_host_from_row,
        )
        .optional()?;
    row.transpose()
}

/// Create a Muxus-owned host, or replace the one with the input's id; the id it has.
pub(super) fn save_saved_host_on(
    conn: &Connection,
    input: &SavedHostProfileInput,
) -> DbResult<String> {
    require_non_empty(&input.name, "name")?;
    if let SavedHostSessionProfile::Ssh(ssh) = &input.profile
        && ssh.use_config != Some(false)
    {
        return Err(DbError::Invalid(
            "Muxus-owned SSH profiles must set useConfig to false".into(),
        ));
    }
    let kind = input.profile.kind();
    let config = Value::Object(saved_host_config(&input.profile)?);
    assert_secret_free(&config, "profile.config")?;
    let id = input.id.clone().unwrap_or_else(nanoid);
    let name = muxus_core::js::js_trim(&input.name);
    let current: Option<String> = conn
        .query_row(
            "SELECT kind FROM connection_profiles WHERE id = ?",
            [&id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(current) = current {
        if SavedHostKind::parse(&current).is_none() {
            return Err(DbError::Invalid(
                "profile ID belongs to a different connection type".into(),
            ));
        }
        conn.execute(
            "
          UPDATE connection_profiles
          SET kind = ?, name = ?, native_config_json = ?, updated_at = CURRENT_TIMESTAMP
          WHERE id = ?
        ",
            params![kind.as_str(), name, serde_json::to_string(&config)?, id],
        )?;
    } else {
        conn.execute(
            "
          INSERT INTO connection_profiles(id, kind, name, native_config_json)
          VALUES (?, ?, ?, ?)
        ",
            params![id, kind.as_str(), name, serde_json::to_string(&config)?],
        )?;
    }
    Ok(id)
}

/// Write a saved host's Muxus metadata from a patch.
pub(super) fn update_saved_host_metadata_on(
    conn: &Connection,
    id: &str,
    patch: &OpenSshMetadataPatch,
) -> DbResult<()> {
    let current = conn
        .query_row(&saved_host_sql("profiles.id = ?"), [id], metadata_row)
        .optional()?
        .ok_or_else(|| DbError::NotFound("saved host not found".into()))?;
    let name = match &patch.display_name {
        Patch::Keep | Patch::Clear => current.name.clone(),
        Patch::Set(name) => {
            let trimmed = muxus_core::js::js_trim(name);
            if trimmed.is_empty() {
                current.name.clone()
            } else {
                trimmed.to_owned()
            }
        }
    };
    apply_metadata_patch(conn, &current, &name, patch, false)
}

/// Delete a Muxus-owned host and what was kept for it alone; whether there was one.
pub(super) fn delete_saved_host_on(conn: &Connection, id: &str) -> DbResult<bool> {
    let deleted = conn.execute(
        &format!("DELETE FROM connection_profiles WHERE id = ? AND kind IN {SAVED_HOST_KINDS_SQL}"),
        [id],
    )? > 0;
    if deleted {
        conn.execute(
            "DELETE FROM session_logging_policies WHERE profile_key = ?",
            [format!("profile:{id}")],
        )?;
        conn.execute("DELETE FROM management_requests WHERE profile_id = ?", [id])?;
    }
    Ok(deleted)
}

impl Database {
    /// Muxus metadata for the given OpenSSH aliases, in the order asked;
    /// aliases the database knows nothing about are left out, and one asked
    /// for twice is given once. A few aliases are looked up one by one
    /// through the unique alias index; many read the table once
    /// (`aliasMetadata`).
    pub fn open_ssh_metadata<S: AsRef<str>>(
        &self,
        aliases: &[S],
    ) -> DbResult<Vec<(String, OpenSshProfileMetadata)>> {
        let conn = self.lock();
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        if aliases.len() > BULK_ALIAS_LOOKUP {
            let mut rows = open_ssh_rows(&conn)?;
            for alias in aliases {
                let alias = alias.as_ref();
                if !seen.insert(alias) {
                    continue;
                }
                if let Some(row) = rows.remove(alias) {
                    result.push((alias.to_owned(), row.metadata(true)));
                }
            }
            return Ok(result);
        }
        for alias in aliases {
            let alias = alias.as_ref();
            if !seen.insert(alias) {
                continue;
            }
            if let Some(row) = metadata_by_alias(&conn, alias)? {
                result.push((alias.to_owned(), row.metadata(true)));
            }
        }
        Ok(result)
    }

    /// Muxus metadata of every OpenSSH alias the database knows, read in one
    /// query: the host list wants every alias, and one pass beats a lookup
    /// per host (`aliasMetadata()` without aliases).
    pub fn all_open_ssh_metadata(&self) -> DbResult<HashMap<String, OpenSshProfileMetadata>> {
        Ok(open_ssh_rows(&self.lock())?
            .into_iter()
            .map(|(alias, row)| (alias, row.metadata(true)))
            .collect())
    }

    /// The name an OpenSSH alias is shown by, when it was given one (`openSshHostName`).
    pub fn open_ssh_host_name(&self, alias: &str) -> DbResult<Option<String>> {
        Ok(metadata_by_alias(&self.lock(), alias)?.and_then(|row| row.metadata(true).display_name))
    }

    /// The name of a Muxus-owned host (`savedHostName`).
    pub fn saved_host_name(&self, id: &str) -> DbResult<Option<String>> {
        Ok(saved_host_on(&self.lock(), id)?
            .map(|saved| saved.metadata.display_name.unwrap_or(saved.name)))
    }

    /// The shared hosts link a Muxus-owned host came from, if any
    /// (`sharedSourceForProfile`).
    pub fn shared_source_for_saved_host(&self, id: &str) -> DbResult<Option<String>> {
        shared_source_for_saved_host_on(&self.lock(), id)
    }

    /// The sidebar folder an OpenSSH alias lives in, for dial-time folder defaults.
    pub fn group_for_alias(&self, alias: &str) -> DbResult<Option<String>> {
        Ok(metadata_by_alias(&self.lock(), alias)?.and_then(|row| optional_string(row.group_name)))
    }

    /// The sidebar folder a Muxus-owned SSH host lives in.
    pub fn group_for_saved_host(&self, id: &str) -> DbResult<Option<String>> {
        let group: Option<Option<String>> = self
            .lock()
            .query_row(
                "
        SELECT groups.name AS group_name
        FROM connection_profiles AS profiles
        LEFT JOIN connection_groups AS groups ON groups.id = profiles.group_id
        WHERE profiles.id = ? AND profiles.kind = 'ssh'
      ",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(optional_string(group.flatten()))
    }

    /// Whether this OpenSSH alias must avoid SFTP and Unix shell probing.
    pub fn sftp_disabled_for_alias(&self, alias: &str) -> DbResult<bool> {
        Ok(metadata_by_alias(&self.lock(), alias)?.is_some_and(|row| row.disable_sftp))
    }

    /// Whether this OpenSSH alias needs the stricter console session shape.
    pub fn console_compatibility_for_alias(&self, alias: &str) -> DbResult<bool> {
        Ok(metadata_by_alias(&self.lock(), alias)?.is_some_and(|row| row.console_compatibility))
    }

    /// Whether one Muxus-owned SSH host must avoid SFTP and shell probing.
    pub fn sftp_disabled_for_saved_host(&self, id: &str) -> DbResult<bool> {
        self.saved_ssh_flag(id, "disable_sftp")
    }

    /// Whether one Muxus-owned SSH host needs the stricter console session shape.
    pub fn console_compatibility_for_saved_host(&self, id: &str) -> DbResult<bool> {
        self.saved_ssh_flag(id, "console_compatibility")
    }

    /// Whether this OpenSSH alias connects through the computer's `ssh` program.
    pub fn system_open_ssh_for_alias(&self, alias: &str) -> DbResult<bool> {
        Ok(metadata_by_alias(&self.lock(), alias)?.is_some_and(|row| row.system_openssh))
    }

    /// Whether one Muxus-owned host connects through the computer's `ssh` program.
    pub fn system_open_ssh_for_saved_host(&self, id: &str) -> DbResult<bool> {
        self.saved_ssh_flag(id, "system_openssh")
    }

    /// The password-manager entry an OpenSSH alias logs in with, when one is linked.
    pub fn password_ref_for_alias(&self, alias: &str) -> DbResult<Option<ExternalPasswordRef>> {
        Ok(metadata_by_alias(&self.lock(), alias)?
            .and_then(|row| password_ref_from_json(row.password_ref_json.as_deref())))
    }

    /// The password-manager entry a Muxus-owned host logs in with, when one is linked.
    pub fn password_ref_for_saved_host(&self, id: &str) -> DbResult<Option<ExternalPasswordRef>> {
        let stored: Option<Option<String>> = self
            .lock()
            .query_row(
                &format!(
                    "SELECT password_ref_json FROM connection_profiles
                     WHERE id = ? AND kind IN {SAVED_HOST_KINDS_SQL}"
                ),
                [id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(password_ref_from_json(stored.flatten().as_deref()))
    }

    /// Jump routes to try, in order, when this OpenSSH alias's ProxyJump fails.
    pub fn jump_fallbacks_for_alias(&self, alias: &str) -> DbResult<Vec<Vec<String>>> {
        Ok(metadata_by_alias(&self.lock(), alias)?
            .and_then(|row| jump_fallbacks_from_json(row.proxy_jump_fallbacks_json.as_deref()))
            .unwrap_or_default())
    }

    /// The row of an OpenSSH alias or a Muxus-owned host, for per-host settings.
    fn host_row(&self, host: HostRef<'_>) -> DbResult<Option<MetadataRow>> {
        let conn = self.lock();
        match host {
            HostRef::Alias(alias) => metadata_by_alias(&conn, alias),
            HostRef::ProfileId(id) => Ok(conn
                .query_row(&saved_host_sql("profiles.id = ?"), [id], metadata_row)
                .optional()?),
        }
    }

    /// What an OpenSSH alias or a Muxus-owned host types into its idle sessions, if anything.
    pub fn host_anti_idle(&self, host: HostRef<'_>) -> DbResult<Option<AntiIdle>> {
        Ok(self
            .host_row(host)?
            .and_then(|row| anti_idle_from_json(row.anti_idle_json.as_deref())))
    }

    /// What Backspace and Enter send on an OpenSSH alias or a Muxus-owned
    /// host, where it sets them (`hostInputKeys`).
    pub fn host_input_keys(
        &self,
        host: HostRef<'_>,
    ) -> DbResult<(Option<TerminalBackspaceKey>, Option<TerminalEnterKey>)> {
        Ok(self
            .host_row(host)?
            .map(|row| (row.backspace_key(), row.enter_key()))
            .unwrap_or_default())
    }

    fn saved_ssh_flag(&self, id: &str, column: &str) -> DbResult<bool> {
        let value: Option<i64> = self
            .lock()
            .query_row(
                &format!("SELECT {column} FROM connection_profiles WHERE id = ? AND kind = 'ssh'"),
                [id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value == Some(1))
    }

    /// Update an OpenSSH alias's Muxus metadata, creating its row on first use.
    pub fn update_open_ssh_metadata(
        &self,
        alias: &str,
        patch: &OpenSshMetadataPatch,
    ) -> DbResult<OpenSshProfileMetadata> {
        require_non_empty(alias, "alias")?;
        let conn = self.lock();
        let current = ensure_open_ssh_profile(&conn, alias)?;
        let display_name = match &patch.display_name {
            Patch::Keep => current.name.clone(),
            Patch::Clear => alias.to_owned(),
            Patch::Set(name) => {
                let trimmed = muxus_core::js::js_trim(name);
                if trimmed.is_empty() {
                    alias.to_owned()
                } else {
                    trimmed.to_owned()
                }
            }
        };
        apply_metadata_patch(&conn, &current, &display_name, patch, true)?;
        let row = metadata_by_alias(&conn, alias)?
            .ok_or_else(|| DbError::NotFound("OpenSSH profile not found".into()))?;
        Ok(row.metadata(true))
    }

    /// Persist one complete visual group order across both host sources.
    /// Rows for OpenSSH hosts are created lazily so even otherwise-unmodified
    /// hosts can participate in sorting; Muxus-owned hosts must already exist.
    pub fn reorder_managed_hosts(&self, refs: &[ManagedHostRef]) -> DbResult<()> {
        let keys: HashSet<String> = refs
            .iter()
            .map(|host| match host {
                ManagedHostRef::Ssh { alias } => format!("ssh:{alias}"),
                ManagedHostRef::Profile { id } => format!("profile:{id}"),
            })
            .collect();
        if keys.len() != refs.len() {
            return Err(DbError::Invalid("host order contains duplicates".into()));
        }
        for host in refs {
            match host {
                ManagedHostRef::Ssh { alias } => require_non_empty(alias, "alias")?,
                ManagedHostRef::Profile { id } => require_non_empty(id, "id")?,
            }
        }
        self.immediate(|conn| {
            for (index, host) in refs.iter().enumerate() {
                let id = match host {
                    ManagedHostRef::Profile { id } => {
                        let exists = conn
                            .query_row(
                                &format!("SELECT id FROM connection_profiles WHERE id = ? AND kind IN {SAVED_HOST_KINDS_SQL}"),
                                [id],
                                |_| Ok(()),
                            )
                            .optional()?;
                        if exists.is_none() {
                            return Err(DbError::NotFound("saved host not found".into()));
                        }
                        id.clone()
                    }
                    ManagedHostRef::Ssh { alias } => ensure_open_ssh_profile(conn, alias)?.id,
                };
                conn.execute(
                    "
        UPDATE connection_profiles
        SET sort_order = ?, updated_at = CURRENT_TIMESTAMP
        WHERE id = ?
      ",
                    params![index as i64, id],
                )?;
            }
            Ok(())
        })
    }

    /// Count one more connection to an OpenSSH alias.
    pub fn record_open_ssh_connection(&self, alias: &str) -> DbResult<OpenSshProfileMetadata> {
        require_non_empty(alias, "alias")?;
        let conn = self.lock();
        let current = ensure_open_ssh_profile(&conn, alias)?;
        conn.execute(
            "
        UPDATE connection_profiles
        SET last_connected_at = CURRENT_TIMESTAMP,
            connect_count = connect_count + 1,
            updated_at = CURRENT_TIMESTAMP
        WHERE id = ?
      ",
            [&current.id],
        )?;
        let row = metadata_by_alias(&conn, alias)?
            .ok_or_else(|| DbError::NotFound("OpenSSH profile not found".into()))?;
        Ok(row.metadata(true))
    }

    /// Preserve the stable profile ID when a Host alias is renamed externally.
    pub fn rename_open_ssh_alias(&self, previous_alias: &str, next_alias: &str) -> DbResult<()> {
        if previous_alias == next_alias {
            return Ok(());
        }
        require_non_empty(previous_alias, "previousAlias")?;
        require_non_empty(next_alias, "nextAlias")?;
        let (previous, next) = {
            let conn = self.lock();
            (
                metadata_by_alias(&conn, previous_alias)?,
                metadata_by_alias(&conn, next_alias)?,
            )
        };
        self.immediate(|conn| {
            Database::move_session_logging_policy(
                conn,
                &format!("ssh:{previous_alias}"),
                &format!("ssh:{next_alias}"),
            )?;
            let Some(previous) = previous else {
                return Ok(());
            };
            if let Some(next) = next {
                conn.execute(
                    "
            UPDATE connection_profiles
            SET connect_count = connect_count + ?,
                last_connected_at = CASE
                  WHEN last_connected_at IS NULL OR ? > last_connected_at THEN ?
                  ELSE last_connected_at
                END,
                updated_at = CURRENT_TIMESTAMP
            WHERE id = ?
          ",
                    params![
                        next.connect_count,
                        optional_string(next.last_connected_at.clone()).unwrap_or_default(),
                        next.last_connected_at,
                        previous.id,
                    ],
                )?;
                conn.execute("DELETE FROM connection_profiles WHERE id = ?", [&next.id])?;
            }
            let old_name_was_alias = previous.name == previous_alias;
            conn.execute(
                "
          UPDATE connection_profiles
          SET ssh_alias = ?, name = ?, updated_at = CURRENT_TIMESTAMP
          WHERE id = ?
        ",
                params![
                    next_alias,
                    if old_name_was_alias {
                        next_alias
                    } else {
                        previous.name.as_str()
                    },
                    previous.id
                ],
            )?;
            Ok(())
        })
    }

    /// Store a raw native connection row; returns its new id.
    pub fn create_native_connection(&self, input: &NativeConnectionInput) -> DbResult<String> {
        require_non_empty(&input.name, "name")?;
        assert_secret_free(&input.config, "config")?;
        let id = nanoid();
        self.lock().execute(
            "
        INSERT INTO connection_profiles(
          id, kind, name, native_config_json, credential_ref_id
        ) VALUES (?, ?, ?, ?, ?)
      ",
            params![
                id,
                input.kind.as_str(),
                muxus_core::js::js_trim(&input.name),
                serde_json::to_string(&input.config)?,
                input.credential_ref_id,
            ],
        )?;
        Ok(id)
    }

    /// Every Muxus-owned host, in sidebar order then by name. A row whose
    /// stored profile this build cannot read is left out.
    pub fn list_saved_host_profiles(&self) -> DbResult<Vec<SavedHostProfile>> {
        let conn = self.lock();
        let mut statement = conn.prepare(&format!(
            "{} ORDER BY profiles.sort_order, profiles.name COLLATE NOCASE",
            saved_host_sql("1 = 1")
        ))?;
        let rows = statement.query_map([], saved_host_from_row)?;
        let mut profiles = Vec::new();
        for row in rows {
            if let Ok(profile) = row? {
                profiles.push(profile);
            }
        }
        Ok(profiles)
    }

    /// Create or replace a Muxus-owned host. A supplied id makes the save an
    /// idempotent upsert (import, restore).
    pub fn save_saved_host_profile(
        &self,
        input: &SavedHostProfileInput,
    ) -> DbResult<SavedHostProfile> {
        let conn = self.lock();
        let id = save_saved_host_on(&conn, input)?;
        saved_host_on(&conn, &id)?.ok_or_else(|| DbError::NotFound("saved host not found".into()))
    }

    /// One Muxus-owned host.
    pub fn saved_host_profile(&self, id: &str) -> DbResult<Option<SavedHostProfile>> {
        saved_host_on(&self.lock(), id)
    }

    /// Update a saved host's Muxus metadata.
    pub fn update_saved_host_metadata(
        &self,
        id: &str,
        patch: &OpenSshMetadataPatch,
    ) -> DbResult<SavedHostProfile> {
        let conn = self.lock();
        update_saved_host_metadata_on(&conn, id, patch)?;
        saved_host_on(&conn, id)?.ok_or_else(|| DbError::NotFound("saved host not found".into()))
    }

    /// Count one more connection to a saved host.
    pub fn record_saved_host_connection(&self, id: &str) -> DbResult<()> {
        self.lock().execute(
            &format!(
                "
        UPDATE connection_profiles
        SET last_connected_at = CURRENT_TIMESTAMP,
            connect_count = connect_count + 1,
            updated_at = CURRENT_TIMESTAMP
        WHERE id = ? AND kind IN {SAVED_HOST_KINDS_SQL}
      "
            ),
            [id],
        )?;
        Ok(())
    }

    /// Delete a saved host with its logging policy and its own saved requests.
    pub fn delete_saved_host_profile(&self, id: &str) -> DbResult<bool> {
        delete_saved_host_on(&self.lock(), id)
    }

    /// A host's own login sequence and the folder it lives in. `None` when the
    /// database knows nothing about the host, which then has neither.
    pub fn host_login_sequence(&self, host: HostRef<'_>) -> DbResult<Option<HostLoginSequence>> {
        let conn = self.lock();
        let row = match host {
            HostRef::Alias(alias) => metadata_by_alias(&conn, alias)?,
            HostRef::ProfileId(id) => conn
                .query_row(&saved_host_sql("profiles.id = ?"), [id], metadata_row)
                .optional()?,
        };
        Ok(row.map(|row| HostLoginSequence {
            login_sequence: login_sequence_from_json(row.login_sequence_json.as_deref()),
            group: optional_string(row.group_name),
        }))
    }

    /// Saved requests offered on a host: its own and the protocol-wide ones
    /// (only the protocol-wide ones without a profile id).
    pub fn list_management_requests(
        &self,
        protocol: ManagementProtocol,
        profile_id: Option<&str>,
    ) -> DbResult<Vec<SavedManagementRequest>> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "
        SELECT id, protocol, profile_id, name, request_json, created_at, updated_at
        FROM management_requests
        WHERE protocol = ? AND (profile_id IS NULL OR profile_id = ?)
        ORDER BY name COLLATE NOCASE, created_at
      ",
        )?;
        let rows = statement.query_map(
            params![protocol.as_str(), profile_id],
            management_request_from_row,
        )?;
        let mut requests = Vec::new();
        for row in rows {
            requests.push(row??);
        }
        Ok(requests)
    }

    /// Every saved request of every host and protocol, as a backup needs them.
    pub fn list_all_management_requests(&self) -> DbResult<Vec<SavedManagementRequest>> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "
        SELECT id, protocol, profile_id, name, request_json, created_at, updated_at
        FROM management_requests
        ORDER BY protocol, name COLLATE NOCASE, created_at
      ",
        )?;
        let rows = statement.query_map([], management_request_from_row)?;
        let mut requests = Vec::new();
        for row in rows {
            requests.push(row??);
        }
        Ok(requests)
    }

    /// Create or replace a saved request.
    pub fn save_management_request(
        &self,
        input: &SavedManagementRequestInput,
    ) -> DbResult<SavedManagementRequest> {
        require_non_empty(&input.name, "name")?;
        let request = Value::Object(input.request.clone());
        assert_secret_free(&request, "request")?;
        let id = input.id.clone().unwrap_or_else(nanoid);
        let conn = self.lock();
        conn.execute(
            "
        INSERT INTO management_requests(id, protocol, profile_id, name, request_json)
        VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
          protocol = excluded.protocol,
          profile_id = excluded.profile_id,
          name = excluded.name,
          request_json = excluded.request_json,
          updated_at = CURRENT_TIMESTAMP
      ",
            params![
                id,
                input.protocol.as_str(),
                input.profile_id,
                muxus_core::js::js_trim(&input.name),
                serde_json::to_string(&request)?
            ],
        )?;
        conn.query_row(
            "
        SELECT id, protocol, profile_id, name, request_json, created_at, updated_at
        FROM management_requests WHERE id = ?
      ",
            [&id],
            management_request_from_row,
        )?
    }

    pub fn delete_management_request(&self, id: &str) -> DbResult<bool> {
        Ok(self
            .lock()
            .execute("DELETE FROM management_requests WHERE id = ?", [id])?
            > 0)
    }

    /// The RDP certificate or VNC server key trusted for a host, keyed by the
    /// SSH gateway it is reached through (`""` for a direct connection).
    pub fn trusted_desktop_identity(
        &self,
        host: &str,
        port: u16,
        gateway: &str,
    ) -> DbResult<Option<DesktopIdentity>> {
        Ok(self
            .lock()
            .query_row(
                "
        SELECT fingerprint, subject FROM remote_desktop_certificates
        WHERE host = ? AND port = ? AND gateway = ?
      ",
                params![host.to_lowercase(), port, gateway],
                |row| {
                    Ok(DesktopIdentity {
                        fingerprint: row.get(0)?,
                        subject: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// Pin (or replace) the identity trusted for a host.
    pub fn trust_desktop_identity(
        &self,
        host: &str,
        port: u16,
        gateway: &str,
        fingerprint: &str,
        subject: &str,
    ) -> DbResult<()> {
        require_non_empty(host, "host")?;
        require_non_empty(fingerprint, "fingerprint")?;
        self.lock().execute(
            "
        INSERT INTO remote_desktop_certificates(host, port, gateway, fingerprint, subject)
        VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(host, port, gateway) DO UPDATE SET
          fingerprint = excluded.fingerprint,
          subject = excluded.subject,
          updated_at = CURRENT_TIMESTAMP
      ",
            params![host.to_lowercase(), port, gateway, fingerprint, subject],
        )?;
        Ok(())
    }
}

impl Database {
    /// The sequence a session to this host runs (`resolveLoginSequence`): the
    /// host's own, or else the nearest folder's that sets one. An empty
    /// sequence on the host or on a folder means "none" and ends the search,
    /// so a folder's sequence can be switched off for one host or subfolder.
    ///
    /// A folder's sequence may type vault secrets; a shared list changes without
    /// the user looking, so its hosts do not inherit one.
    pub fn resolve_login_sequence(&self, host: HostRef<'_>) -> DbResult<Option<LoginSequence>> {
        let listed = match host {
            HostRef::ProfileId(id) => self.shared_source_for_saved_host(id)?.is_some(),
            HostRef::Alias(_) => false,
        };
        let Some(entry) = self.host_login_sequence(host)? else {
            return Ok(None);
        };
        let mut sequence = entry.login_sequence;
        if sequence.is_none() && !listed {
            for path in
                muxus_core::folder_paths::folder_chain(entry.group.as_deref().unwrap_or_default())
            {
                sequence = self
                    .folder_settings_for_path(&path)?
                    .and_then(|row| row.login_sequence);
                if sequence.is_some() {
                    break;
                }
            }
        }
        Ok(sequence.filter(|sequence| !sequence.steps.is_empty()))
    }
}
