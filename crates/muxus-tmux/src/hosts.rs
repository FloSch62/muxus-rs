//! The tmux of the hosts Muxus is connected to (port of `server/src/tmux/hosts.ts`): what
//! each keeps running, and one client per session that tabs are attached to.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use muxus_core::environments::shell_quote;
use muxus_core::tmux::{TmuxAction, TmuxActionResponse, TmuxReadingResponse};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::control::{TmuxError, TmuxErrorCode, TmuxOpen};
use crate::link::{Alive, TmuxGone, TmuxGoneWhat, TmuxLink, TmuxLinkOptions, TmuxTerminal};
use crate::listing::{
    ListedSession, OWN_SERVER, StartSession, TMUX_LIST_FORMAT, TmuxListing, new_tmux_window,
    parse_tmux_list, read_tmux, run_tmux_action, split_tmux_id, start_tmux_session, tmux_reading,
    tmux_unsupported,
};
use crate::probe::ProbeRun;

/// How Muxus reaches one host's tmux: `run` runs its commands, `open` starts a client that
/// stays, for the tabs. A host Muxus can run commands on but hold no stream open to has no
/// `open`.
#[derive(Clone)]
pub struct TmuxHost {
    /// Names the host's connection: `local`, or the id of an SSH connection.
    pub key: String,
    pub run: ProbeRun,
    pub open: Option<TmuxOpen>,
}

const NO_OPEN: &str = "tmux is attached through Muxus's own SSH connection, which this host is set up not to use (system OpenSSH).";

/// Where a host's tools are looked for beside its own PATH (`HOST_TOOL_PATH` of
/// `server/src/environments/probe-runner.ts`).
const HOST_TOOL_PATH: &str = r#"PATH="$PATH:/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin:/snap/bin:/opt/homebrew/bin:$HOME/.local/bin:$HOME/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS""#;

/// What a client is started under: the host's tools on the PATH, and no tmux pane's own
/// surroundings.
///
/// What the client prints passes through `cat`, and goes nowhere once nobody reads it any
/// more. tmux lets a client go only after it has written everything it had for it. A client
/// whose reader is gone, because the connection closed while a pane was printing, would
/// otherwise stay attached for good, and a server told to exit would wait for it forever.
pub fn client_script() -> String {
    format!("{HOST_TOOL_PATH}; export PATH; {OWN_SERVER}; \"$@\" | {{ cat; cat >/dev/null; }}")
}

/// The command line that starts a control client on a host, for a channel of its SSH
/// connection (`sshTmuxOpen`). `argv` is the client's own command.
pub fn ssh_client_command(argv: &[String]) -> String {
    format!(
        "sh -c {} muxus {}",
        shell_quote(&client_script()),
        argv.iter()
            .map(|word| shell_quote(word))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// The arguments that start a control client behind a program of this computer that runs
/// an `sh`: its own, or one inside something the program reaches into, as `wsl.exe` does
/// (`processTmuxOpen`). `args` end with that `sh`, or are empty when the program is it.
pub fn process_client_args(args: &[String], argv: &[String]) -> Vec<String> {
    let mut all = args.to_vec();
    all.extend(["-c".to_owned(), client_script(), "muxus".to_owned()]);
    all.extend(argv.iter().cloned());
    all
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TmuxAttachOptions {
    /// The session the tab showed last.
    pub session_id: Option<String>,
    /// Its name, which finds it again when the id is another server's.
    pub session_name: Option<String>,
    /// The pane the tab showed last.
    pub block_id: Option<String>,
    /// Names a tab that asked for a session of its own, so that asking twice starts one.
    pub start_key: Option<String>,
    /// Whether what is missing may be started. A tab nobody asked for just now starts
    /// nothing.
    pub create: bool,
    pub cols: u32,
    pub rows: u32,
}

/// Why a tab could not be attached to its pane.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TmuxAttachError {
    #[error(transparent)]
    Tmux(#[from] TmuxError),
    /// What the tab showed is gone, and nothing was to be started in its place.
    #[error(transparent)]
    Gone(#[from] TmuxGone),
    /// The host said so in its own words.
    #[error("{0}")]
    Other(String),
}

/// How old a reading may be to be given again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxAge {
    /// The host is asked.
    Fresh,
    Within(Duration),
    /// Whatever was read last will do.
    Any,
}

struct Known {
    /// When it was read; nothing once it is known to be out of date.
    at: Option<Instant>,
    listing: TmuxListing,
}

/// A client that is being attached, or is.
struct Opening {
    id: u64,
    opened: watch::Receiver<Option<Result<TmuxLink, TmuxError>>>,
}

#[derive(Default)]
struct HostsState {
    links: HashMap<String, Opening>,
    /// The clients that are attached, by the same names, in the order they attached.
    attached: Vec<(String, TmuxLink)>,
    /// What each host's tmux last listed, and when.
    known: HashMap<String, Known>,
    /// What each host's tabs wait their turn at, to do their work one at a time.
    queues: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    openings: u64,
}

/// The tmux of the hosts Muxus is connected to: what each keeps running, and one client per
/// session that tabs are attached to.
#[derive(Clone, Default)]
pub struct TmuxHosts {
    state: Arc<Mutex<HostsState>>,
}

struct Found {
    session: String,
    block: String,
    listing: TmuxListing,
}

/// Keeps a link open for as long as a tab is on its way to it.
struct Hold(TmuxLink);

impl Hold {
    fn new(link: &TmuxLink) -> Self {
        link.hold();
        Self(link.clone())
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl TmuxHosts {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HostsState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Read a host's sessions. A reading no older than `max_age` is given again: every
    /// other one costs the host a command, which a list that is kept current asks for every
    /// few seconds. While a tab is attached its client is asked instead, which costs
    /// nothing and is always fresh.
    pub async fn read(&self, host: &TmuxHost, max_age: MaxAge) -> TmuxReadingResponse {
        match self.listing(host, max_age).await {
            Ok(listing) => tmux_reading(&listing),
            Err(problem) => TmuxReadingResponse {
                environment: None,
                problem: Some(problem),
            },
        }
    }

    pub async fn act(&self, host: &TmuxHost, action: &TmuxAction) -> TmuxActionResponse {
        // After the tabs that are attaching, so that none of them finds half of what is
        // being made.
        let response = {
            let _turn = self.turn(host).await;
            // Which tmux it is does not change while it runs, so any reading tells. A host
            // that cannot be read says why when the action itself is run.
            let version = self
                .listing(host, MaxAge::Any)
                .await
                .ok()
                .and_then(|listing| listing.version);
            run_tmux_action(&host.run, action, version).await
        };
        self.stale(host);
        response
    }

    async fn listing(&self, host: &TmuxHost, max_age: MaxAge) -> Result<TmuxListing, String> {
        let prefix = format!("{}\n", host.key);
        let (link, known) = {
            let state = self.lock();
            let link = state
                .attached
                .iter()
                .find(|(name, attached)| name.starts_with(&prefix) && !attached.is_closed())
                .map(|(_, attached)| attached.clone());
            let known = state
                .known
                .get(&host.key)
                .map(|known| (known.at, known.listing.clone()));
            (link, known)
        };
        if let (Some(link), Some((_, known))) = (&link, &known)
            && known.installed
        {
            // The client is on its way out when it does not answer: ask the host itself.
            if let Ok(lines) = link.list(&TMUX_LIST_FORMAT).await {
                let (stamp, sessions) = parse_tmux_list(&lines.join("\n"));
                let listing = TmuxListing {
                    installed: known.installed,
                    version_text: known.version_text.clone(),
                    version: known.version,
                    stamp,
                    sessions,
                    problem: None,
                };
                self.know(host, listing.clone());
                return Ok(listing);
            }
        }
        if let Some((at, listing)) = known {
            let young = match max_age {
                MaxAge::Fresh => false,
                MaxAge::Within(age) => at.is_some_and(|at| at.elapsed() <= age),
                MaxAge::Any => true,
            };
            if young {
                return Ok(listing);
            }
        }
        let listing = read_tmux(&host.run).await?;
        self.know(host, listing.clone());
        Ok(listing)
    }

    fn know(&self, host: &TmuxHost, listing: TmuxListing) {
        self.lock().known.insert(
            host.key.clone(),
            Known {
                at: Some(Instant::now()),
                listing,
            },
        );
    }

    /// Attach to the pane a tab asks for, on a server where it may be gone by now. A tab
    /// keeps asking for the pane it showed last. When that pane is gone, a new window in
    /// the same session takes its place; when the whole session has ended, the session of
    /// the same name does, started anew if need be. So a tab that reconnects or is restored
    /// comes back with a shell.
    pub async fn attach(
        &self,
        host: &TmuxHost,
        options: &TmuxAttachOptions,
    ) -> Result<TmuxTerminal, TmuxAttachError> {
        if host.open.is_none() {
            return Err(TmuxError::new(NO_OPEN, TmuxErrorCode::NotSupported).into());
        }
        let found = {
            let _turn = self.turn(host).await;
            self.find(host, options).await?
        };
        let not_ours = || TmuxAttachError::Other("Not a tmux pane.".to_owned());
        let session = split_tmux_id(&found.session).ok_or_else(not_ours)?;
        let pane = split_tmux_id(&found.block).ok_or_else(not_ours)?;
        let mut attempt = 0;
        loop {
            let link = self
                .link(host, &found.session, &session.own, &found.listing)
                .await?;
            if link.is_closed() {
                // Whoever closed it is about to say so, and the next one asked for is new.
                tokio::task::yield_now().await;
                attempt += 1;
                continue;
            }
            let hold = Hold::new(&link);
            let attached = link
                .attach_pane(
                    &pane.own,
                    &found.session,
                    &found.block,
                    options.cols,
                    options.rows,
                )
                .await;
            let closed = link.is_closed();
            drop(hold);
            match attached {
                Ok(terminal) => return Ok(terminal),
                // The client went away while this tab was on its way to it: start another.
                Err(_) if attempt == 0 && closed => attempt += 1,
                Err(error) => return Err(error.into()),
            }
        }
    }

    async fn find(
        &self,
        host: &TmuxHost,
        options: &TmuxAttachOptions,
    ) -> Result<Found, TmuxAttachError> {
        let listing = self
            .listing(host, MaxAge::Fresh)
            .await
            .map_err(TmuxAttachError::Other)?;
        if !listing.installed {
            return Err(TmuxError::new(
                "tmux is not installed on this host.",
                TmuxErrorCode::NotFound,
            )
            .into());
        }
        if let Some(unsupported) = tmux_unsupported(&listing) {
            return Err(TmuxError::new(unsupported, TmuxErrorCode::NotSupported).into());
        }
        if let Some(problem) = &listing.problem {
            return Err(TmuxError::new(
                format!("tmux on this host: {problem}."),
                TmuxErrorCode::Connection,
            )
            .into());
        }
        let create = options.create;
        let wanted = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
        let (session_id, session_name) =
            (wanted(&options.session_id), wanted(&options.session_name));
        let (block_id, start_key) = (wanted(&options.block_id), wanted(&options.start_key));

        let mut session: Option<&ListedSession> = session_id.as_ref().and_then(|id| {
            listing
                .sessions
                .iter()
                .find(|listed| listed.session.id == *id)
        });
        if session.is_none() {
            // Known by an id alone that is gone: the server's first session is not this
            // tab's.
            if !create && session_id.is_some() && session_name.is_none() {
                return Err(TmuxGone::new(TmuxGoneWhat::Session, None).into());
            }
            // A tab that asked for a session of its own has none to come back to until it
            // made one.
            let own = if session_id.is_none() {
                start_key
            } else {
                None
            };
            session = match (&own, &session_name) {
                (Some(own), _) => listing
                    .sessions
                    .iter()
                    .find(|listed| listed.start_key.as_ref() == Some(own)),
                (None, Some(name)) => listing
                    .sessions
                    .iter()
                    .find(|listed| listed.session.label == *name),
                (None, None) => listing.sessions.first(),
            };
            if session.is_none() {
                if !create {
                    return Err(
                        TmuxGone::new(TmuxGoneWhat::Session, session_name.as_deref()).into(),
                    );
                }
                // tmux has one session of a name. A tab that wants its own beside one of
                // that name lets tmux number it.
                let taken = session_name.as_ref().is_some_and(|name| {
                    listing
                        .sessions
                        .iter()
                        .any(|listed| listed.session.label == *name)
                });
                let made = start_tmux_session(
                    &host.run,
                    StartSession {
                        name: session_name.filter(|_| !taken),
                        start_key: own,
                        cols: Some(options.cols),
                        rows: Some(options.rows),
                        version: listing.version,
                    },
                )
                .await
                .map_err(TmuxAttachError::Other)?;
                self.stale(host);
                return Ok(Found {
                    session: made.session,
                    block: made.block,
                    listing,
                });
            }
        }
        let Some(listed) = session else {
            return Err(TmuxGone::new(TmuxGoneWhat::Session, None).into());
        };
        let session = &listed.session;
        let found = |block: String| Found {
            session: session.id.clone(),
            block,
            listing: listing.clone(),
        };

        let has = |pane: &str| session.terminals().any(|terminal| terminal.id == pane);
        if let Some(block) = &block_id
            && has(block)
        {
            return Ok(found(block.clone()));
        }
        // Without a pane asked for, the one in focus. In place of one that is gone, never a
        // pane another tab may show: a new one.
        let mut block: Option<String> = None;
        if block_id.is_none() {
            let active = session
                .windows
                .iter()
                .find(|window| Some(&window.id) == session.active_window.as_ref())
                .or(session.windows.first());
            block = active
                .and_then(|window| window.focused.clone())
                .filter(|focused| has(focused))
                .or_else(|| session.terminals().next().map(|pane| pane.id.clone()));
        }
        if let Some(block) = block {
            return Ok(found(block));
        }
        if !create {
            return Err(TmuxGone::new(TmuxGoneWhat::Terminal, Some(&session.label)).into());
        }
        let made = new_tmux_window(&host.run, &session.id, listing.version)
            .await
            .map_err(TmuxAttachError::Other)?;
        self.stale(host);
        Ok(found(made.block))
    }

    /// The client attached to a session, started when no tab holds one.
    async fn link(
        &self,
        host: &TmuxHost,
        session: &str,
        own: &str,
        listing: &TmuxListing,
    ) -> Result<TmuxLink, TmuxError> {
        let key = format!("{}\n{session}", host.key);
        let mut opened = {
            let mut state = self.lock();
            if let Some(existing) = state.links.get(&key) {
                existing.opened.clone()
            } else {
                let Some(open) = host.open.clone() else {
                    return Err(TmuxError::new(NO_OPEN, TmuxErrorCode::NotSupported));
                };
                state.openings += 1;
                let id = state.openings;
                let (settle, opened) = watch::channel(None);
                state.links.insert(
                    key.clone(),
                    Opening {
                        id,
                        opened: opened.clone(),
                    },
                );
                let (run, listed) = (host.run.clone(), session.to_owned());
                let alive: Alive = Arc::new(move || {
                    let (run, listed) = (run.clone(), listed.clone());
                    Box::pin(async move {
                        Ok(read_tmux(&run)
                            .await?
                            .sessions
                            .iter()
                            .any(|session| session.session.id == listed))
                    })
                });
                let options = TmuxLinkOptions {
                    open,
                    session: own.to_owned(),
                    version: listing.version,
                    alive: Some(alive),
                };
                let hosts = self.clone();
                // On a task of its own: the client is for every tab of the session, also
                // when the one that asked first gives up.
                tokio::spawn(async move {
                    let result = TmuxLink::open(options).await;
                    let forget = {
                        let (hosts, key) = (hosts.clone(), key.clone());
                        move || {
                            let mut state = hosts.lock();
                            if state
                                .links
                                .get(&key)
                                .is_some_and(|opening| opening.id == id)
                            {
                                state.links.remove(&key);
                                state.attached.retain(|(name, _)| *name != key);
                            }
                        }
                    };
                    match &result {
                        Ok(link) if !link.is_closed() => {
                            {
                                let mut state = hosts.lock();
                                if state
                                    .links
                                    .get(&key)
                                    .is_some_and(|opening| opening.id == id)
                                {
                                    state.attached.push((key.clone(), link.clone()));
                                }
                            }
                            link.on_close(forget);
                        }
                        _ => forget(),
                    }
                    let _ = settle.send(Some(result));
                });
                opened
            }
        };
        let settled = opened.wait_for(|settled| settled.is_some()).await;
        match settled {
            Ok(settled) => (*settled).clone().unwrap_or_else(|| Err(gave_up())),
            Err(_) => Err(gave_up()),
        }
    }

    /// What was listed is out of date: something was just made.
    fn stale(&self, host: &TmuxHost) {
        if let Some(known) = self.lock().known.get_mut(&host.key) {
            known.at = None;
        }
    }

    /// Wait for a host's turn: its tabs do their work one after another. Tabs that open
    /// together look for their panes one at a time, so two of them never both start the
    /// session, or the window, that is missing.
    async fn turn(&self, host: &TmuxHost) -> tokio::sync::OwnedMutexGuard<()> {
        let queue = Arc::clone(self.lock().queues.entry(host.key.clone()).or_default());
        queue.lock_owned().await
    }

    /// Run `work` for a host after whatever was queued for it before.
    pub async fn exclusive<T>(&self, host: &TmuxHost, work: impl Future<Output = T>) -> T {
        let _turn = self.turn(host).await;
        work.await
    }

    /// Forget a host whose connection is gone, and tell the tabs still attached through it.
    /// Without a reason: the connection to the host closed.
    pub fn forget(&self, key: &str, reason: Option<&str>) {
        let reason = reason
            .unwrap_or("The connection to the host closed.")
            .to_owned();
        let prefix = format!("{key}\n");
        let openings: Vec<Opening> = {
            let mut state = self.lock();
            state.known.remove(key);
            state.queues.remove(key);
            state
                .attached
                .retain(|(name, _)| !name.starts_with(&prefix));
            let names: Vec<String> = state
                .links
                .keys()
                .filter(|name| name.starts_with(&prefix))
                .cloned()
                .collect();
            names
                .iter()
                .filter_map(|name| state.links.remove(name))
                .collect()
        };
        lose(openings, reason);
    }

    pub fn close(&self) {
        let openings: Vec<Opening> = {
            let mut state = self.lock();
            state.attached.clear();
            state.known.clear();
            state.queues.clear();
            state.links.drain().map(|(_, opening)| opening).collect()
        };
        lose(openings, "Muxus is closing.".to_owned());
    }
}

fn gave_up() -> TmuxError {
    TmuxError::new(
        "The tmux client is not connected.",
        TmuxErrorCode::Connection,
    )
}

/// Tell the clients, the attached ones now and the others once they are, that what carried
/// them is gone.
fn lose(openings: Vec<Opening>, reason: String) {
    let mut opening: Vec<Opening> = Vec::new();
    for mut one in openings {
        let settled = one.opened.borrow_and_update().clone();
        match settled {
            Some(Ok(link)) => link.lost(&reason),
            Some(Err(_)) => {}
            None => opening.push(one),
        }
    }
    if opening.is_empty() {
        return;
    }
    // Outside a runtime nothing is still being attached that could be waited for.
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    for mut one in opening {
        let reason = reason.clone();
        runtime.spawn(async move {
            if let Ok(settled) = one.opened.wait_for(|settled| settled.is_some()).await
                && let Some(Ok(link)) = &*settled
            {
                link.lost(&reason);
            }
        });
    }
}
