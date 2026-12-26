//! The app's line to the srpls language servers, open while a Nokia SR config file is
//! (`client/src/editor/sr-language/connection.ts`): what the servers say about each language
//! and each file is kept here for the editor's status bar, and the editors ask their questions
//! through it. Files are named by their tab and path; the backend gives the servers names of
//! its own.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use muxus_core::sr_language::{
    SrDiagnostic, SrDocumentState, SrLanguageCall, SrLanguageClientMessage, SrLanguageId,
    SrLanguageServerMessage, SrServerState, SrServerStatus,
};
use muxus_ui::gpui_kit::base::input::Rope;
use muxus_ui::gpui_kit::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};
use serde_json::Value;

/// Changes reach the server in bursts: typing a word sends the text once.
pub const CHANGE_DELAY: Duration = Duration::from_millis(120);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// What the servers tell the editors.
#[derive(Clone, Debug, PartialEq)]
pub enum SrLanguageEvent {
    /// The problems of one file.
    Diagnostics {
        doc: String,
        diagnostics: Vec<SrDiagnostic>,
    },
    /// Highlighting changed without an edit (models loaded): ask for tokens again.
    Refresh(SrLanguageId),
    /// A server or a file is in another state: the status bar shows it.
    State,
}

/// The way to the backend: the session of `Backend::open_sr_language_session`, or a stand-in.
pub struct SrTransport {
    pub send: Box<dyn Fn(SrLanguageClientMessage)>,
    pub events: async_channel::Receiver<SrLanguageServerMessage>,
    pub close: Box<dyn Fn()>,
}

/// Opens the line; none where there is no backend.
pub type SrConnect = Rc<dyn Fn(&mut App) -> Option<SrTransport>>;

struct OpenDoc {
    language: SrLanguageId,
    /// A change that waits to be sent, and its timer.
    waiting: Option<Rope>,
    _timer: Option<Task<()>>,
}

/// srpls's own JSON, or why there is none.
pub type Answer = Result<Value, String>;

pub struct SrLanguageStore {
    connect: SrConnect,
    transport: Option<SrTransport>,
    _reader: Option<Task<()>>,
    docs: BTreeMap<String, OpenDoc>,
    pending: HashMap<u64, async_channel::Sender<Answer>>,
    next_id: u64,
    servers: HashMap<SrLanguageId, SrServerState>,
    documents: HashMap<String, SrDocumentState>,
    /// Languages whose setup the user asked for: their missing models follow without asking
    /// again.
    setup_requested: HashSet<SrLanguageId>,
}

impl EventEmitter<SrLanguageEvent> for SrLanguageStore {}

struct GlobalStore(Entity<SrLanguageStore>);

impl Global for GlobalStore {}

/// The session of the app's backend.
fn backend_transport(cx: &mut App) -> Option<SrTransport> {
    let backend = cx
        .try_global::<crate::features::sftp::services::SftpServices>()?
        .backend
        .clone();
    let session = Rc::new(backend.open_sr_language_session());
    let events = session.events.clone();
    let sender = session.clone();
    Some(SrTransport {
        send: Box::new(move |message| sender.send(message)),
        events,
        close: Box::new(move || session.close()),
    })
}

/// Whether SR configs are checked (the `srLanguageServer` preference; on unless turned off).
pub fn enabled(cx: &App) -> bool {
    let prefs = crate::features::command_buttons::model::prefs(cx);
    serde_json::to_value(&prefs)
        .ok()
        .and_then(|prefs| prefs.get("srLanguageServer")?.as_bool())
        .unwrap_or(true)
}

impl SrLanguageStore {
    pub fn new(connect: SrConnect) -> Self {
        Self {
            connect,
            transport: None,
            _reader: None,
            docs: BTreeMap::new(),
            pending: HashMap::new(),
            next_id: 1,
            servers: HashMap::new(),
            documents: HashMap::new(),
            setup_requested: HashSet::new(),
        }
    }

    /// The app's store, made on first use.
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<GlobalStore>() {
            return global.0.clone();
        }
        let store = cx.new(|_| Self::new(Rc::new(backend_transport)));
        cx.set_global(GlobalStore(store.clone()));
        store
    }

    /// Put another store in the app's place (tests, scenes).
    pub fn set_global(store: Entity<Self>, cx: &mut App) {
        cx.set_global(GlobalStore(store));
    }

    pub fn server(&self, language: SrLanguageId) -> Option<&SrServerState> {
        self.servers.get(&language)
    }

    pub fn document(&self, doc: &str) -> Option<&SrDocumentState> {
        self.documents.get(doc)
    }

    pub fn is_open(&self, doc: &str) -> bool {
        self.docs.contains_key(doc)
    }

    fn raw(&self, message: SrLanguageClientMessage) {
        if let Some(transport) = &self.transport {
            (transport.send)(message);
        }
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.transport.is_some() {
            return;
        }
        let connect = self.connect.clone();
        let Some(transport) = connect(cx) else {
            return;
        };
        let events = transport.events.clone();
        self.transport = Some(transport);
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Ok(message) = events.recv().await {
                if this
                    .update(cx, |store, cx| store.receive(message, cx))
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |store, _| store.closed());
        }));
    }

    /// The line closed under the store: whoever waits for an answer is told.
    fn closed(&mut self) {
        self.transport = None;
        for (_, pending) in self.pending.drain() {
            let _ = pending.try_send(Err(
                "The connection to the language server closed.".to_string()
            ));
        }
    }

    fn receive(&mut self, message: SrLanguageServerMessage, cx: &mut Context<Self>) {
        match message {
            SrLanguageServerMessage::Result { id, result, error } => {
                if let Some(pending) = self.pending.remove(&id) {
                    let _ = pending.try_send(match error {
                        Some(error) => Err(error),
                        None => Ok(result.unwrap_or(Value::Null)),
                    });
                }
            }
            SrLanguageServerMessage::Server { language, state } => {
                self.servers.insert(language, state);
                self.models_follow_setup();
                cx.emit(SrLanguageEvent::State);
                cx.notify();
            }
            SrLanguageServerMessage::Document { doc, state } => {
                if self.docs.contains_key(&doc) {
                    self.documents.insert(doc, state);
                    self.models_follow_setup();
                    cx.emit(SrLanguageEvent::State);
                    cx.notify();
                }
            }
            SrLanguageServerMessage::Diagnostics { doc, diagnostics } => {
                if self.docs.contains_key(&doc) {
                    cx.emit(SrLanguageEvent::Diagnostics { doc, diagnostics });
                }
            }
            SrLanguageServerMessage::Refresh { language } => {
                cx.emit(SrLanguageEvent::Refresh(language));
            }
        }
    }

    /// After "Set up", the models a file needs come down without a second click.
    fn models_follow_setup(&mut self) {
        let mut wanted = Vec::new();
        for (doc, open) in &self.docs {
            if !self.setup_requested.contains(&open.language) {
                continue;
            }
            let Some(server) = self.servers.get(&open.language) else {
                continue;
            };
            let Some(document) = self.documents.get(doc) else {
                continue;
            };
            if server.status == SrServerStatus::Running
                && server.download.is_none()
                && document.models_missing == Some(true)
                && let Some(version) = &document.download_version
            {
                wanted.push((open.language, version.clone()));
            }
        }
        for (language, version) in wanted {
            if self.setup_requested.remove(&language) {
                self.raw(SrLanguageClientMessage::Setup {
                    language,
                    version: Some(version),
                });
            }
        }
    }

    /// Name a file to its language's server, with its text.
    pub fn open(&mut self, doc: &str, language: SrLanguageId, text: &Rope, cx: &mut Context<Self>) {
        self.docs.insert(
            doc.to_string(),
            OpenDoc {
                language,
                waiting: None,
                _timer: None,
            },
        );
        self.connect(cx);
        self.raw(SrLanguageClientMessage::Open {
            doc: doc.to_string(),
            language,
            text: text.to_string(),
        });
    }

    /// The file's text changed: it is sent once typing pauses, or before the next question.
    pub fn change(&mut self, doc: &str, text: &Rope, cx: &mut Context<Self>) {
        let Some(open) = self.docs.get_mut(doc) else {
            return;
        };
        open.waiting = Some(text.clone());
        let name = doc.to_string();
        open._timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CHANGE_DELAY).await;
            let _ = this.update(cx, |store, _| store.flush(&name));
        }));
    }

    /// Send a file's text now, if a change is waiting: before every question about it.
    pub fn flush(&mut self, doc: &str) {
        let Some(open) = self.docs.get_mut(doc) else {
            return;
        };
        open._timer = None;
        if let Some(text) = open.waiting.take() {
            self.raw(SrLanguageClientMessage::Change {
                doc: doc.to_string(),
                text: text.to_string(),
            });
        }
    }

    pub fn close(&mut self, doc: &str, cx: &mut Context<Self>) {
        if self.docs.remove(doc).is_none() {
            return;
        }
        self.raw(SrLanguageClientMessage::Close {
            doc: doc.to_string(),
        });
        self.documents.remove(doc);
        if self.docs.is_empty() {
            // Nothing of SR open: the line goes, and the backend lets the servers stop.
            if let Some(transport) = self.transport.take() {
                (transport.close)();
            }
            self._reader = None;
            self.closed();
        }
        cx.emit(SrLanguageEvent::State);
        cx.notify();
    }

    /// Ask the language server; the answer is srpls's own JSON.
    pub fn call(&mut self, call: SrLanguageCall, cx: &mut Context<Self>) -> Task<Answer> {
        if self.transport.is_none() {
            return Task::ready(Err("Not connected to the language server.".to_string()));
        }
        let id = self.next_id;
        self.next_id += 1;
        let (answer, answered) = async_channel::bounded(1);
        self.pending.insert(id, answer);
        self.raw(SrLanguageClientMessage::Call { id, call });
        let timeout = cx.background_executor().timer(CALL_TIMEOUT);
        cx.spawn(async move |this, cx| {
            let answer = futures_lite::future::or(async { answered.recv().await.ok() }, async {
                timeout.await;
                None
            })
            .await;
            match answer {
                Some(answer) => answer,
                None => {
                    let _ = this.update(cx, |store, _| store.pending.remove(&id));
                    Err("The language server did not answer.".to_string())
                }
            }
        })
    }

    /// Ask about a file after its newest text was sent; the answer says what went wrong.
    pub fn call_about(
        &mut self,
        doc: &str,
        call: SrLanguageCall,
        cx: &mut Context<Self>,
    ) -> Task<Answer> {
        self.flush(doc);
        self.call(call, cx)
    }

    /// A question about an open file, asked of its newest text; none when the file is not
    /// open or the server has no answer.
    pub fn ask(
        &mut self,
        doc: &str,
        call: SrLanguageCall,
        cx: &mut Context<Self>,
    ) -> Task<Option<Value>> {
        if !self.is_open(doc) {
            return Task::ready(None);
        }
        self.flush(doc);
        let answer = self.call(call, cx);
        cx.background_spawn(async move { answer.await.ok() })
    }

    /// Download what a language still needs: the language server, and the YANG models of
    /// `version` when one is given. Without one, the models the open file needs follow.
    pub fn setup(&mut self, language: SrLanguageId, version: Option<String>) {
        if version.is_none() {
            self.setup_requested.insert(language);
        }
        self.raw(SrLanguageClientMessage::Setup { language, version });
    }

    pub fn restart(&mut self, language: SrLanguageId) {
        self.raw(SrLanguageClientMessage::Restart { language });
    }
}

/// A stand-in for the backend: what the store sent, and a way to answer it.
pub mod testing {
    use std::cell::RefCell;

    use super::*;

    #[derive(Clone)]
    pub struct FakeLine {
        pub sent: Rc<RefCell<Vec<SrLanguageClientMessage>>>,
        pub tell: async_channel::Sender<SrLanguageServerMessage>,
        events: async_channel::Receiver<SrLanguageServerMessage>,
        pub closed: Rc<RefCell<usize>>,
    }

    impl Default for FakeLine {
        fn default() -> Self {
            let (tell, events) = async_channel::unbounded();
            Self {
                sent: Rc::default(),
                tell,
                events,
                closed: Rc::default(),
            }
        }
    }

    impl FakeLine {
        pub fn connect(&self) -> SrConnect {
            let line = self.clone();
            Rc::new(move |_| {
                let (sent, closed) = (line.sent.clone(), line.closed.clone());
                Some(SrTransport {
                    send: Box::new(move |message| sent.borrow_mut().push(message)),
                    events: line.events.clone(),
                    close: Box::new(move || *closed.borrow_mut() += 1),
                })
            })
        }

        pub fn store(&self, cx: &mut App) -> Entity<SrLanguageStore> {
            let connect = self.connect();
            cx.new(|_| SrLanguageStore::new(connect))
        }

        pub fn tell(&self, message: SrLanguageServerMessage) {
            self.tell.try_send(message).expect("the line is open");
        }

        /// The id of the last call the store sent.
        pub fn last_call(&self) -> Option<(u64, SrLanguageCall)> {
            self.sent
                .borrow()
                .iter()
                .rev()
                .find_map(|message| match message {
                    SrLanguageClientMessage::Call { id, call } => Some((*id, call.clone())),
                    _ => None,
                })
        }

        pub fn take_sent(&self) -> Vec<SrLanguageClientMessage> {
            std::mem::take(&mut self.sent.borrow_mut())
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use muxus_core::sr_language::SrPosition;
    use serde_json::json;

    use super::testing::FakeLine;
    use super::*;

    fn running() -> SrServerState {
        serde_json::from_value(json!({ "status": "running", "serverVersion": "0.1.8" })).unwrap()
    }

    #[gpui::test]
    fn a_file_is_named_changed_in_bursts_and_closed(cx: &mut TestAppContext) {
        let line = FakeLine::default();
        let store = cx.update(|cx| line.store(cx));
        store.update(cx, |store, cx| {
            store.open(
                "tab:/a.cfg",
                SrLanguageId::Sros,
                &Rope::from("configure {"),
                cx,
            );
            store.change("tab:/a.cfg", &Rope::from("configure { p"), cx);
            store.change("tab:/a.cfg", &Rope::from("configure { port"), cx);
            // A file that is not open is not mirrored.
            store.change("tab:/b.cfg", &Rope::from("x"), cx);
        });
        assert_eq!(
            line.take_sent(),
            [SrLanguageClientMessage::Open {
                doc: "tab:/a.cfg".into(),
                language: SrLanguageId::Sros,
                text: "configure {".into(),
            }]
        );
        cx.executor().advance_clock(CHANGE_DELAY);
        cx.run_until_parked();
        assert_eq!(
            line.take_sent(),
            [SrLanguageClientMessage::Change {
                doc: "tab:/a.cfg".into(),
                text: "configure { port".into(),
            }]
        );
        store.update(cx, |store, cx| store.close("tab:/a.cfg", cx));
        assert_eq!(
            line.take_sent(),
            [SrLanguageClientMessage::Close {
                doc: "tab:/a.cfg".into()
            }]
        );
        // Nothing of SR open: the line is closed.
        assert_eq!(*line.closed.borrow(), 1);
        assert!(!store.read_with(cx, |store, _| store.is_open("tab:/a.cfg")));
    }

    #[gpui::test]
    async fn a_question_is_asked_of_the_newest_text_and_answered(cx: &mut TestAppContext) {
        let line = FakeLine::default();
        let store = cx.update(|cx| line.store(cx));
        let call = SrLanguageCall::Hover {
            doc: "d".into(),
            position: SrPosition {
                line: 0,
                character: 2,
            },
        };
        let answer = store.update(cx, |store, cx| {
            store.open("d", SrLanguageId::Srlinux, &Rope::from("a"), cx);
            store.change("d", &Rope::from("ab"), cx);
            store.ask("d", call.clone(), cx)
        });
        let sent = line.take_sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(
            sent[1],
            SrLanguageClientMessage::Change {
                doc: "d".into(),
                text: "ab".into()
            }
        );
        assert_eq!(sent[2], SrLanguageClientMessage::Call { id: 1, call });
        line.tell(SrLanguageServerMessage::Result {
            id: 1,
            result: Some(json!({ "contents": "x" })),
            error: None,
        });
        cx.run_until_parked();
        let answer = answer.await;
        assert_eq!(answer, Some(json!({ "contents": "x" })));
        // The change was sent with the question: its timer has nothing left to send.
        cx.executor().advance_clock(CHANGE_DELAY);
        cx.run_until_parked();
        assert!(line.take_sent().is_empty());
        // A file that is not open is not asked about.
        let none = store.update(cx, |store, cx| {
            store.ask(
                "other",
                SrLanguageCall::Symbols {
                    doc: "other".into(),
                },
                cx,
            )
        });
        assert_eq!(none.await, None);
    }

    #[gpui::test]
    async fn an_error_and_a_server_that_stays_silent_are_told(cx: &mut TestAppContext) {
        let line = FakeLine::default();
        let store = cx.update(|cx| line.store(cx));
        let symbols = || SrLanguageCall::Symbols { doc: "d".into() };
        // Not connected: nothing is open yet.
        let unconnected = store.update(cx, |store, cx| store.call(symbols(), cx));
        assert_eq!(
            unconnected.await,
            Err("Not connected to the language server.".to_string())
        );
        let (failed, silent) = store.update(cx, |store, cx| {
            store.open("d", SrLanguageId::Sros, &Rope::from(""), cx);
            (store.call(symbols(), cx), store.call(symbols(), cx))
        });
        line.tell(SrLanguageServerMessage::Result {
            id: 1,
            result: None,
            error: Some("That file is not open.".into()),
        });
        cx.run_until_parked();
        assert_eq!(failed.await, Err("That file is not open.".to_string()));
        cx.executor().advance_clock(CALL_TIMEOUT);
        cx.run_until_parked();
        assert_eq!(
            silent.await,
            Err("The language server did not answer.".to_string())
        );
    }

    #[gpui::test]
    fn states_are_kept_and_problems_and_refreshes_passed_on(cx: &mut TestAppContext) {
        let line = FakeLine::default();
        let store = cx.update(|cx| line.store(cx));
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&store, move |_, event: &SrLanguageEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
        });
        store.update(cx, |store, cx| {
            store.open("d", SrLanguageId::Sros, &Rope::from(""), cx)
        });
        line.tell(SrLanguageServerMessage::Server {
            language: SrLanguageId::Sros,
            state: running(),
        });
        let state: SrDocumentState =
            serde_json::from_value(json!({ "format": "brace", "version": "25.10.R1" })).unwrap();
        line.tell(SrLanguageServerMessage::Document {
            doc: "d".into(),
            state: state.clone(),
        });
        // A file of another window, or one closed since: not kept.
        line.tell(SrLanguageServerMessage::Document {
            doc: "gone".into(),
            state: state.clone(),
        });
        line.tell(SrLanguageServerMessage::Diagnostics {
            doc: "d".into(),
            diagnostics: Vec::new(),
        });
        line.tell(SrLanguageServerMessage::Refresh {
            language: SrLanguageId::Sros,
        });
        cx.run_until_parked();
        store.read_with(cx, |store, _| {
            assert_eq!(store.server(SrLanguageId::Sros), Some(&running()));
            assert_eq!(store.server(SrLanguageId::Srlinux), None);
            assert_eq!(store.document("d"), Some(&state));
            assert_eq!(store.document("gone"), None);
        });
        assert_eq!(
            *events.borrow(),
            [
                SrLanguageEvent::State,
                SrLanguageEvent::State,
                SrLanguageEvent::Diagnostics {
                    doc: "d".into(),
                    diagnostics: Vec::new()
                },
                SrLanguageEvent::Refresh(SrLanguageId::Sros),
            ]
        );
    }

    #[gpui::test]
    fn the_models_a_file_needs_follow_its_setup(cx: &mut TestAppContext) {
        let line = FakeLine::default();
        let store = cx.update(|cx| line.store(cx));
        store.update(cx, |store, cx| {
            store.open("d", SrLanguageId::Sros, &Rope::from(""), cx);
            store.setup(SrLanguageId::Sros, None);
        });
        line.take_sent();
        let missing: SrDocumentState = serde_json::from_value(
            json!({ "version": "25.10.R1", "modelsMissing": true, "downloadVersion": "25.10.R1" }),
        )
        .unwrap();
        line.tell(SrLanguageServerMessage::Document {
            doc: "d".into(),
            state: missing.clone(),
        });
        cx.run_until_parked();
        // The server is not running yet.
        assert!(line.take_sent().is_empty());
        line.tell(SrLanguageServerMessage::Server {
            language: SrLanguageId::Sros,
            state: running(),
        });
        cx.run_until_parked();
        assert_eq!(
            line.take_sent(),
            [SrLanguageClientMessage::Setup {
                language: SrLanguageId::Sros,
                version: Some("25.10.R1".into()),
            }]
        );
        // Asked once: the next state does not ask again.
        line.tell(SrLanguageServerMessage::Document {
            doc: "d".into(),
            state: missing,
        });
        cx.run_until_parked();
        assert!(line.take_sent().is_empty());
    }
}
