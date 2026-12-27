//! Finding the terminal a tab asks for (`server/src/rex/terminal-attach.ts`).

use std::sync::Arc;

use serde_json::{Value, json};

use crate::control::RexControl;
use crate::protocol::{
    REX_SHELL_FLAVOR, RexClientInfo, RexDial, RexError, RexView, RexViewBlock, RexViewWindow,
    view_terminals,
};

#[derive(Clone)]
pub struct RexTerminalOptions {
    pub dial: RexDial,
    pub client: RexClientInfo,
    /// Absent: the session named `session_name`, or without a name the server's first
    /// session. Either is started when the server has none.
    pub session_id: Option<String>,
    pub session_name: Option<String>,
    /// Without a `session_id`: start a session for this tab instead of looking for one. The
    /// key is the tab's own, so that asking twice, as an attach that is tried again does,
    /// still makes one session.
    pub start_key: Option<String>,
    /// Absent: the terminal the session had in focus, or a new one in a session that has none.
    pub block_id: Option<String>,
    /// False for a tab that comes back by itself, restored with its workspace or redialed
    /// after a drop: it attaches to what is there and starts nothing. What is gone ends the
    /// attach as a [`RexGone`], and the person who then asks for the tab again gets it
    /// started.
    pub create: bool,
    pub cols: u32,
    pub rows: u32,
    /// Held while the terminal is looked for, one caller at a time per server, so that tabs
    /// opening together agree on which of them starts what is missing.
    pub exclusive: Option<Arc<tokio::sync::Mutex<()>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RexGoneWhat {
    Session,
    Terminal,
}

/// What a tab was attached to is no longer on the server, and the tab came back without
/// anybody asking, so nothing is started in its place. This is how the tab's session ends,
/// not a failure of the connection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RexGone {
    pub what: RexGoneWhat,
    pub message: String,
}

impl RexGone {
    pub fn new(what: RexGoneWhat, session_name: Option<&str>) -> Self {
        let message = match what {
            RexGoneWhat::Session => format!(
                "The Rex session{} has ended. Reconnecting starts it again.",
                session_name
                    .filter(|name| !name.is_empty())
                    .map(|name| format!(" {name}"))
                    .unwrap_or_default()
            ),
            RexGoneWhat::Terminal => {
                "This terminal was closed on the Rex server. Reconnecting opens a new one.".into()
            }
        };
        Self { what, message }
    }
}

/// Why an attach did not give a terminal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RexAttachError {
    /// What the tab was attached to has ended; nothing was started in its place.
    #[error(transparent)]
    Gone(#[from] RexGone),
    #[error(transparent)]
    Failed(#[from] RexError),
}

/// The terminal a session shows first: the focused one of its active window.
pub fn focused_terminal(view: &RexView) -> Option<String> {
    select_focused(view, &view_terminals(view))
}

fn select_focused(view: &RexView, terminals: &[(&RexViewWindow, &RexViewBlock)]) -> Option<String> {
    let windows = view.windows();
    let active = windows
        .iter()
        .find(|window| Some(&window.window_id) == view.active_window_id.as_ref())
        .or(windows.first());
    if let Some(focused) = active.and_then(|window| window.focused_block_id.as_deref())
        && !focused.is_empty()
        && terminals.iter().any(|(_, block)| block.block_id == focused)
    {
        return Some(focused.to_string());
    }
    let in_active = terminals
        .iter()
        .find(|(window, _)| Some(&window.window_id) == active.map(|window| &window.window_id));
    in_active
        .or(terminals.first())
        .map(|(_, block)| block.block_id.clone())
}

/// The terminal an attach settled on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundTerminal {
    pub session_id: String,
    pub session_name: Option<String>,
    pub block_id: String,
}

async fn attach(control: &RexControl, id: &str) -> Result<RexView, RexError> {
    let answer = control
        .request("session.attach", Some(json!({ "session_id": id })))
        .await?;
    Ok(answer
        .get("view")
        .cloned()
        .and_then(|view| serde_json::from_value(view).ok())
        .unwrap_or_default())
}

/// The terminal a tab asks for, on a server where it may be gone by now. A tab keeps asking
/// for the terminal it showed last. When that terminal's program has exited, a new shell in
/// the same session takes its place, whether the server took the old terminal away or left
/// it there; when the whole session has ended, the session of the same name does, started
/// anew if need be. So a tab that reconnects or is restored always comes back with a shell.
pub async fn find_terminal(
    control: &RexControl,
    options: &RexTerminalOptions,
) -> Result<FoundTerminal, RexAttachError> {
    let create = options.create;
    let asked_name = options
        .session_name
        .as_deref()
        .filter(|name| !name.is_empty());
    let mut session_id = options.session_id.clone().filter(|id| !id.is_empty());
    let mut view: Option<RexView> = None;
    if let Some(id) = &session_id {
        match attach(control, id).await {
            Ok(found) => view = Some(found),
            Err(error) if error.is(&["session_not_found"]) => {}
            Err(error) => return Err(error.into()),
        }
    }
    // The first terminal of a session started just now.
    let mut started: Option<String> = None;
    let view = match view {
        Some(view) => view,
        None => {
            // Known by an id alone that is gone: the server's first session is not this tab's.
            if !create && session_id.is_some() && asked_name.is_none() {
                return Err(RexGone::new(RexGoneWhat::Session, None).into());
            }
            // A tab that asked for a session of its own has none to come back to until it made one.
            let own = if session_id.is_none() {
                options.start_key.as_deref().filter(|key| !key.is_empty())
            } else {
                None
            };
            let named = match own {
                Some(own) => {
                    if create {
                        Some(start_session(control, asked_name, &format!("muxus-new-{own}")).await?)
                    } else {
                        None
                    }
                }
                None => session_named(control, asked_name, create).await?,
            };
            let Some((id, block)) = named else {
                return Err(RexGone::new(RexGoneWhat::Session, asked_name).into());
            };
            started = block;
            let found = attach(control, &id).await?;
            session_id = Some(id);
            found
        }
    };
    let session = session_id.unwrap_or_default();
    let terminals = view_terminals(&view);
    let exists = |id: &str| terminals.iter().any(|(_, block)| block.block_id == id);
    let session_name = view
        .label
        .as_deref()
        .filter(|label| !label.is_empty())
        .or(asked_name)
        .map(str::to_string);
    let found = |block_id: String| FoundTerminal {
        session_id: session.clone(),
        session_name: session_name.clone(),
        block_id,
    };
    // Take a terminal nothing runs in any more out of the session; whether it is one says the answer.
    let ended = async |id: &str| -> bool {
        if !program_ended(control, &session, id).await {
            return false;
        }
        let _ = control
            .request(
                "block.close",
                Some(json!({ "session_id": session, "block_id": id })),
            )
            .await;
        true
    };
    let asked_block = options.block_id.as_deref().filter(|id| !id.is_empty());
    if let Some(asked) = asked_block
        && exists(asked)
        && !ended(asked).await
    {
        return Ok(found(asked.to_string()));
    }
    // Without a terminal asked for, the one in focus. In place of one that is gone, never a
    // terminal another tab may show: a new one.
    let mut block_id = match asked_block {
        Some(_) => started.filter(|started| exists(started)),
        None => select_focused(&view, &terminals),
    };
    if asked_block.is_none()
        && let Some(candidate) = &block_id
        && ended(candidate).await
    {
        block_id = None;
    }
    if block_id.is_none() && !create {
        return Err(RexGone::new(RexGoneWhat::Terminal, session_name.as_deref()).into());
    }
    if block_id.is_none() {
        let created = control
            .request(
                "session.new_window",
                Some(json!({
                    "session_id": session,
                    "layout": { "block": { "flavor": REX_SHELL_FLAVOR } },
                })),
            )
            .await?;
        block_id = first_text(created.get("block_ids"));
    }
    match block_id {
        Some(block_id) => Ok(found(block_id)),
        None => {
            Err(RexError::new("The Rex session has no terminal to attach to.", "not_found").into())
        }
    }
}

fn first_text(list: Option<&Value>) -> Option<String> {
    list?
        .as_array()?
        .first()?
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Whether a value is one JavaScript takes for true.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(_) => true,
    }
}

/// Whether a terminal is one the server kept after its program ended. It is listed like the
/// others, and attaching to it shows a screen nothing will ever be typed into again. A
/// server that does not say counts as running.
async fn program_ended(control: &RexControl, session_id: &str, block_id: &str) -> bool {
    let Ok(process) = control
        .terminal(session_id, block_id, "process", json!({}))
        .await
    else {
        return false;
    };
    truthy(process.get("last_exit")) && !truthy(process.get("child"))
}

/// The session with this name, or without a name the first the server lists, started with
/// one shell when there is none and `create` allows it. Callers that ask at once still get
/// one session: the server answers a repeated request with what the first one made.
async fn session_named(
    control: &RexControl,
    name: Option<&str>,
    create: bool,
) -> Result<Option<(String, Option<String>)>, RexError> {
    let listed = control.request("session.list", None).await?;
    let sessions = listed
        .get("sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let existing = match name {
        Some(name) => sessions
            .iter()
            .find(|session| session.get("label").and_then(Value::as_str) == Some(name)),
        None => sessions.first(),
    };
    if let Some(id) = existing
        .and_then(|session| session.get("session_id"))
        .and_then(Value::as_str)
    {
        return Ok(Some((id.to_string(), None)));
    }
    if !create {
        return Ok(None);
    }
    start_session(
        control,
        name,
        &format!("muxus-session-{}", name.unwrap_or("")),
    )
    .await
    .map(Some)
}

/// Start a session with one shell. The server answers a request it has seen, by its key,
/// with what the first one made.
async fn start_session(
    control: &RexControl,
    name: Option<&str>,
    key: &str,
) -> Result<(String, Option<String>), RexError> {
    let mut payload = serde_json::Map::new();
    // Without a name the server picks one.
    if let Some(name) = name {
        payload.insert("label".into(), json!(name));
    }
    payload.insert(
        "initial_windows".into(),
        json!([{ "layout": { "block": { "flavor": REX_SHELL_FLAVOR } } }]),
    );
    payload.insert(
        "idempotency_key".into(),
        json!(muxus_core::js::utf16_prefix(key, 128)),
    );
    let created = control
        .request("session.create", Some(Value::Object(payload)))
        .await?;
    let session_id = created
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let block_id = first_text(
        created
            .get("initial_windows")
            .and_then(Value::as_array)
            .and_then(|windows| windows.first())
            .and_then(|window| window.get("block_ids")),
    );
    Ok((session_id, block_id))
}
