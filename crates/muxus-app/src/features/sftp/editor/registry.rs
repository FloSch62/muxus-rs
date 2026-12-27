//! `client/src/editor/remote-editor-registry.ts`: the open editor workspaces by the tab (or
//! SFTP window) that holds them, so closing a tab can ask about unsaved files and the
//! close-file chord reaches the file in front first.
//!
//! The questions are plain futures over a [`Questions`] seat, so the rules are tested without
//! a window. In the client every window is a process of its own; here they share one, so an
//! editor is registered with the window it is in and the window's questions leave the other
//! windows' files alone.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use muxus_ui::gpui_kit::{AsyncApp, Entity};

use super::super::dialogs::{ConfirmOptions, DialogHost, UnsavedFileChoice};

/// A question's answer, or a save's outcome, on its way.
pub type Answer<T> = Pin<Box<dyn Future<Output = T>>>;

/// Writes a file and says whether that worked.
pub type SaveFile = Rc<dyn Fn() -> Answer<bool>>;

/// A window, by `WindowId::as_u64`.
pub type WindowKey = u64;

/// An open file with edits that are not saved.
#[derive(Clone)]
pub struct UnsavedFile {
    pub name: String,
    /// The folder it is in.
    pub folder: String,
    /// Writes the file and says whether that worked; when it did not, the file is in front
    /// with the reason. Absent while the file cannot be written.
    pub save: Option<SaveFile>,
}

impl UnsavedFile {
    /// A file that cannot be written now.
    pub fn new(name: impl Into<String>, folder: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            folder: folder.into(),
            save: None,
        }
    }
}

impl std::fmt::Debug for UnsavedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnsavedFile")
            .field("name", &self.name)
            .field("folder", &self.folder)
            .field("save", &self.save.is_some())
            .finish()
    }
}

/// What a workspace answers for the registry.
pub trait RemoteEditorHandle {
    fn unsaved(&self) -> Vec<UnsavedFile>;
    /// Close the file in front; false when the terminal is in front instead.
    fn close_active(&self) -> bool;
    /// Resolves once the editor asks nothing of its own: the answer to a question that is
    /// open may be about the very files the next one would name.
    fn questions_answered(&self) -> Answer<()> {
        Box::pin(async {})
    }
}

struct Registered {
    tab_id: String,
    window: Option<WindowKey>,
    handle: Rc<dyn RemoteEditorHandle>,
}

thread_local! {
    /// In the order the editors were first registered, as the client's `Map` keeps them.
    static HANDLES: RefCell<Vec<Registered>> = const { RefCell::new(Vec::new()) };
    static UNSAVED_TABS: RefCell<Vec<(String, Option<WindowKey>)>> = const { RefCell::new(Vec::new()) };
    static UNSAVED_LISTENER: RefCell<Option<UnsavedListener>> = const { RefCell::new(None) };
}

/// File names a question lists before it only counts the rest.
const MAX_NAMED_FILES: usize = 5;

/// Removes its registration when dropped or [`unregister`](Self::unregister)ed,
/// unless a newer one for the same tab replaced it meanwhile.
#[must_use = "dropping the registration unregisters the editor"]
pub struct RemoteEditorRegistration {
    tab_id: String,
    handle: Option<Rc<dyn RemoteEditorHandle>>,
}

impl RemoteEditorRegistration {
    pub fn unregister(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        HANDLES.with(|handles| {
            handles.borrow_mut().retain(|registered| {
                registered.tab_id != self.tab_id || !Rc::ptr_eq(&registered.handle, &handle)
            });
        });
    }
}

impl Drop for RemoteEditorRegistration {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// Register the editor of a tab that belongs to no particular window.
pub fn register_remote_editor(
    tab_id: &str,
    handle: Rc<dyn RemoteEditorHandle>,
) -> RemoteEditorRegistration {
    register_remote_editor_in(None, tab_id, handle)
}

/// Register the editor of a tab in `window`.
pub fn register_remote_editor_in(
    window: Option<WindowKey>,
    tab_id: &str,
    handle: Rc<dyn RemoteEditorHandle>,
) -> RemoteEditorRegistration {
    HANDLES.with(|handles| {
        let mut handles = handles.borrow_mut();
        match handles
            .iter_mut()
            .find(|registered| registered.tab_id == tab_id)
        {
            Some(registered) => {
                registered.handle = handle.clone();
                registered.window = window;
            }
            None => handles.push(Registered {
                tab_id: tab_id.to_string(),
                window,
                handle: handle.clone(),
            }),
        }
    });
    RemoteEditorRegistration {
        tab_id: tab_id.to_string(),
        handle: Some(handle),
    }
}

fn handle_of(tab_id: &str) -> Option<Rc<dyn RemoteEditorHandle>> {
    HANDLES.with(|handles| {
        handles
            .borrow()
            .iter()
            .find(|registered| registered.tab_id == tab_id)
            .map(|registered| registered.handle.clone())
    })
}

/// The tabs with an editor in `window` (every window's without one), oldest first.
pub fn remote_editor_tabs(window: Option<WindowKey>) -> Vec<String> {
    HANDLES.with(|handles| {
        handles
            .borrow()
            .iter()
            .filter(|registered| window.is_none() || registered.window == window)
            .map(|registered| registered.tab_id.clone())
            .collect()
    })
}

/// Told when a window gets its first file with unsaved edits and when its last one is saved
/// or closed (`setUnsavedFiles`).
pub type UnsavedListener = Rc<dyn Fn(Option<WindowKey>, bool)>;

/// Hear when a window starts and stops having unsaved files; `None` stops listening.
pub fn on_unsaved_files_changed(listener: Option<UnsavedListener>) {
    UNSAVED_LISTENER.with(|slot| *slot.borrow_mut() = listener);
}

/// Tell the desktop shell while any file has unsaved edits: the window then asks before it
/// closes.
pub fn note_unsaved_files(tab_id: &str, window: Option<WindowKey>, unsaved: bool) {
    let changed = UNSAVED_TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        let in_window = |tabs: &[(String, Option<WindowKey>)]| {
            tabs.iter().any(|(_, tab_window)| *tab_window == window)
        };
        let before = in_window(&tabs);
        tabs.retain(|(id, _)| id != tab_id);
        if unsaved {
            tabs.push((tab_id.to_string(), window));
        }
        let now = in_window(&tabs);
        (now != before).then_some(now)
    });
    if let Some(now) = changed {
        let listener = UNSAVED_LISTENER.with(|slot| slot.borrow().clone());
        if let Some(listener) = listener {
            listener(window, now);
        }
    }
}

/// Whether a file of `window` (of any window without one) has unsaved edits.
pub fn has_unsaved_files(window: Option<WindowKey>) -> bool {
    UNSAVED_TABS.with(|tabs| {
        tabs.borrow()
            .iter()
            .any(|(_, tab_window)| window.is_none() || *tab_window == window)
    })
}

/// An edited file and the tab it is open in.
#[derive(Clone, Debug)]
pub struct UnsavedFileInTab {
    pub tab_id: String,
    pub file: UnsavedFile,
}

/// Which files are unsaved in `window` (in every window without one), by tab.
pub fn unsaved_files(window: Option<WindowKey>) -> Vec<UnsavedFileInTab> {
    unsaved_in(&remote_editor_tabs(window))
}

fn unsaved_in(tab_ids: &[String]) -> Vec<UnsavedFileInTab> {
    tab_ids
        .iter()
        .flat_map(|tab_id| {
            handle_of(tab_id)
                .map(|handle| handle.unsaved())
                .unwrap_or_default()
                .into_iter()
                .map(|file| UnsavedFileInTab {
                    tab_id: tab_id.clone(),
                    file,
                })
        })
        .collect()
}

/// Save every unsaved file of `window`, one after the other. True when nothing is left
/// unsaved; a file that could not be written is in front of its workspace with the reason.
pub async fn save_all_unsaved_files(window: Option<WindowKey>) -> bool {
    let mut all = true;
    for UnsavedFileInTab { file, .. } in unsaved_files(window) {
        all &= match &file.save {
            Some(save) => save().await,
            None => false,
        };
    }
    all
}

/// Write a file that is about to close. The editor takes keys meanwhile, and what was typed
/// after the text went out is not saved: the file then stays.
pub async fn save_before_closing(
    text: impl Fn() -> Option<String>,
    save: impl FnOnce() -> Answer<bool>,
) -> bool {
    let written = text();
    save().await && text() == written
}

/// Where the registry's questions are asked (`state/dialogs.ts`).
pub trait Questions {
    /// What to do with an edited file that is about to close; `None` keeps it open.
    fn choose_unsaved_file(&self, name: &str) -> Answer<Option<UnsavedFileChoice>>;
    /// Resolves false on Cancel, Escape or a backdrop click.
    fn confirm(&self, options: ConfirmOptions) -> Answer<bool>;
    /// Resolves once no question is open.
    fn answered(&self) -> Answer<()>;
}

/// What a tab is called, by its id; `None` for one that is gone.
pub type TabTitle = Rc<dyn Fn(&str) -> Option<String>>;

/// What the questions need of the window around the editors.
#[derive(Clone)]
pub struct ClosingContext {
    pub questions: Rc<dyn Questions>,
    /// `tabTitle(tab)`: tells files with one name in different tabs apart.
    pub tab_title: TabTitle,
    /// Bring a tab to the front: the reason a save failed is shown in the file's own tab,
    /// which may be behind another.
    pub activate_tab: Rc<dyn Fn(&str)>,
}

impl ClosingContext {
    /// Questions asked in `questions`, for editors that are not in tabs (the SFTP window).
    pub fn new(questions: Rc<dyn Questions>) -> Self {
        Self {
            questions,
            tab_title: Rc::new(|_| None),
            activate_tab: Rc::new(|_| {}),
        }
    }
}

/// Whether an edited file may close: it was saved now, or its edits may go.
pub async fn confirm_unsaved_file(file: &UnsavedFile, questions: &dyn Questions) -> bool {
    if let Some(save) = &file.save {
        return match questions.choose_unsaved_file(&file.name).await {
            Some(UnsavedFileChoice::Save) => save().await,
            Some(UnsavedFileChoice::Discard) => true,
            None => false,
        };
    }
    questions
        .confirm(ConfirmOptions {
            title: format!("Discard changes to {}?", file.name),
            description: Some(
                "This file has unsaved changes. Closing it now loses those edits.".into(),
            ),
            confirm_label: "Discard changes".into(),
            destructive: true,
            enter_cancels: true,
            ..ConfirmOptions::default()
        })
        .await
}

/// One deliberate question covers every dirty file in the requested tab set. True when the
/// tabs may close.
pub async fn confirm_discard_remote_editors(tab_ids: Vec<String>, context: ClosingContext) -> bool {
    let mut dirty = unsaved_in(&tab_ids);
    match dirty.len() {
        0 => true,
        1 => {
            let UnsavedFileInTab { tab_id, mut file } = dirty.remove(0);
            if let Some(save) = file.save.take() {
                let activate = context.activate_tab.clone();
                file.save = Some(Rc::new(move || {
                    let (saving, activate, tab_id) = (save(), activate.clone(), tab_id.clone());
                    Box::pin(async move {
                        let saved = saving.await;
                        // The reason is shown in the file's own tab, which may be behind
                        // another.
                        if !saved {
                            activate(&tab_id);
                        }
                        saved
                    })
                }));
            }
            confirm_unsaved_file(&file, context.questions.as_ref()).await
        }
        _ => {
            let names: Vec<String> = dirty
                .iter()
                .map(|file| told_apart(file, &dirty, context.tab_title.as_ref()))
                .collect();
            context
                .questions
                .confirm(ConfirmOptions {
                    title: "Discard unsaved files?".into(),
                    description: Some(format!(
                        "{} have unsaved changes. Closing them now loses those edits.",
                        name_files(names)
                    )),
                    confirm_label: "Discard changes".into(),
                    destructive: true,
                    enter_cancels: true,
                    ..ConfirmOptions::default()
                })
                .await
        }
    }
}

/// The same question for every file of the window (of every window without one), before it
/// closes or reloads, the app quits or restarts to update.
pub async fn confirm_discard_all_remote_editors(
    window: Option<WindowKey>,
    context: ClosingContext,
) -> bool {
    // The answer to a question that is open may be about these very files.
    context.questions.answered().await;
    for tab_id in remote_editor_tabs(window) {
        if let Some(handle) = handle_of(&tab_id) {
            handle.questions_answered().await;
        }
    }
    confirm_discard_remote_editors(remote_editor_tabs(window), context).await
}

/// The name of a file, with its tab or its folder where another one has the same.
fn told_apart(
    file: &UnsavedFileInTab,
    files: &[UnsavedFileInTab],
    tab_title: &dyn Fn(&str) -> Option<String>,
) -> String {
    let name = &file.file.name;
    let namesakes: Vec<&UnsavedFileInTab> = files
        .iter()
        .filter(|other| other.file.name == *name)
        .collect();
    if namesakes.len() == 1 {
        return name.clone();
    }
    if namesakes
        .iter()
        .filter(|other| other.tab_id == file.tab_id)
        .count()
        > 1
    {
        return format!("{name} ({})", file.file.folder);
    }
    match tab_title(&file.tab_id) {
        Some(title) => format!("{name} ({title})"),
        None => name.clone(),
    }
}

fn name_files(mut names: Vec<String>) -> String {
    let rest = names.len().saturating_sub(MAX_NAMED_FILES);
    names.truncate(MAX_NAMED_FILES);
    let last = if rest > 0 {
        format!("{rest} more")
    } else {
        names.pop().unwrap_or_default()
    };
    format!("{} and {last}", names.join(", "))
}

/// Route the close-file chord to the active editor tab before the containing
/// terminal or SFTP window is considered for closing.
pub fn request_close_remote_editor(tab_id: &str) -> bool {
    handle_of(tab_id).is_some_and(|handle| handle.close_active())
}

/// [`Questions`] asked in a window's [`DialogHost`].
pub struct HostQuestions {
    host: Entity<DialogHost>,
    cx: AsyncApp,
}

impl HostQuestions {
    pub fn new(host: Entity<DialogHost>, cx: AsyncApp) -> Rc<Self> {
        Rc::new(Self { host, cx })
    }
}

impl Questions for HostQuestions {
    fn choose_unsaved_file(&self, name: &str) -> Answer<Option<UnsavedFileChoice>> {
        self.cx
            .update(|cx| DialogHost::choose_unsaved_file(&self.host, name, cx))
    }

    fn confirm(&self, options: ConfirmOptions) -> Answer<bool> {
        let answer = self
            .cx
            .update(|cx| DialogHost::ask(&self.host, options, cx));
        Box::pin(async move { answer.await.confirmed })
    }

    fn answered(&self) -> Answer<()> {
        Box::pin(self.cx.update(|cx| DialogHost::answered(&self.host, cx)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::task::{Context, Poll, Waker};

    use super::*;

    /// Run a future as far as it gets without anything else happening.
    fn poll<T>(future: &mut Answer<T>) -> Option<T> {
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => Some(value),
            Poll::Pending => None,
        }
    }

    fn now<T>(future: impl Future<Output = T> + 'static) -> T {
        poll(&mut (Box::pin(future) as Answer<T>)).expect("nothing to wait for")
    }

    struct Handle {
        closes: Cell<usize>,
        answer: bool,
        files: RefCell<Vec<UnsavedFile>>,
    }

    impl RemoteEditorHandle for Handle {
        fn unsaved(&self) -> Vec<UnsavedFile> {
            self.files.borrow().clone()
        }
        fn close_active(&self) -> bool {
            self.closes.set(self.closes.get() + 1);
            self.answer
        }
    }

    fn handle(answer: bool) -> Rc<Handle> {
        edited_handle(answer, Vec::new())
    }

    fn edited_handle(answer: bool, files: Vec<UnsavedFile>) -> Rc<Handle> {
        Rc::new(Handle {
            closes: Cell::new(0),
            answer,
            files: RefCell::new(files),
        })
    }

    fn edited(tab_id: &str, files: Vec<UnsavedFile>) -> RemoteEditorRegistration {
        register_remote_editor(tab_id, edited_handle(false, files))
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Asked {
        UnsavedFile(String),
        Confirm(ConfirmOptions),
    }

    enum Reply {
        UnsavedFile(async_channel::Sender<Option<UnsavedFileChoice>>),
        Confirm(async_channel::Sender<bool>),
    }

    /// The dialog store: questions in the order they were asked, answered from the front.
    #[derive(Default)]
    struct Asking {
        queue: RefCell<VecDeque<(Asked, Reply)>>,
        waiting: RefCell<Vec<async_channel::Sender<()>>>,
    }

    impl Asking {
        fn question(&self) -> Option<Asked> {
            self.queue.borrow().front().map(|(asked, _)| asked.clone())
        }

        fn description(&self) -> String {
            match self.question() {
                Some(Asked::Confirm(options)) => options.description.unwrap_or_default(),
                other => panic!("no confirmation is open: {other:?}"),
            }
        }

        fn resolve(&self, save: Option<UnsavedFileChoice>, confirmed: bool) {
            let (_, reply) = self.queue.borrow_mut().pop_front().expect("a question");
            match reply {
                Reply::UnsavedFile(reply) => drop(reply.try_send(save)),
                Reply::Confirm(reply) => drop(reply.try_send(confirmed)),
            }
            if self.queue.borrow().is_empty() {
                for waiting in self.waiting.borrow_mut().drain(..) {
                    let _ = waiting.try_send(());
                }
            }
        }

        fn save(&self) {
            self.resolve(Some(UnsavedFileChoice::Save), true);
        }

        fn discard(&self) {
            self.resolve(Some(UnsavedFileChoice::Discard), true);
        }

        fn dismiss(&self) {
            self.resolve(None, false);
        }
    }

    impl Questions for Asking {
        fn choose_unsaved_file(&self, name: &str) -> Answer<Option<UnsavedFileChoice>> {
            let (reply, answer) = async_channel::bounded(1);
            self.queue.borrow_mut().push_back((
                Asked::UnsavedFile(name.to_string()),
                Reply::UnsavedFile(reply),
            ));
            Box::pin(async move { answer.recv().await.unwrap_or(None) })
        }

        fn confirm(&self, options: ConfirmOptions) -> Answer<bool> {
            let (reply, answer) = async_channel::bounded(1);
            self.queue
                .borrow_mut()
                .push_back((Asked::Confirm(options), Reply::Confirm(reply)));
            Box::pin(async move { answer.recv().await.unwrap_or(false) })
        }

        fn answered(&self) -> Answer<()> {
            if self.queue.borrow().is_empty() {
                return Box::pin(async {});
            }
            let (done, wait) = async_channel::bounded(1);
            self.waiting.borrow_mut().push(done);
            Box::pin(async move {
                let _ = wait.recv().await;
            })
        }
    }

    struct Window {
        asking: Rc<Asking>,
        activated: Rc<RefCell<Vec<String>>>,
        context: ClosingContext,
    }

    fn window(titles: &'static [(&'static str, &'static str)]) -> Window {
        let asking = Rc::new(Asking::default());
        let activated = Rc::new(RefCell::new(Vec::new()));
        let log = activated.clone();
        Window {
            context: ClosingContext {
                questions: asking.clone(),
                tab_title: Rc::new(|tab_id| {
                    titles
                        .iter()
                        .find(|(id, _)| *id == tab_id)
                        .map(|(_, title)| title.to_string())
                }),
                activate_tab: Rc::new(move |tab_id| log.borrow_mut().push(tab_id.to_string())),
            },
            asking,
            activated,
        }
    }

    impl Window {
        fn closing(&self, tab_ids: &[&str]) -> Answer<bool> {
            let mut closing: Answer<bool> = Box::pin(confirm_discard_remote_editors(
                tab_ids.iter().map(|id| id.to_string()).collect(),
                self.context.clone(),
            ));
            // Ask, as the client's promise does before it is awaited.
            if let Some(decided) = poll(&mut closing) {
                return Box::pin(async move { decided });
            }
            closing
        }
    }

    fn saving(outcome: Rc<Cell<bool>>, saves: Rc<Cell<usize>>) -> SaveFile {
        Rc::new(move || {
            saves.set(saves.get() + 1);
            let saved = outcome.get();
            Box::pin(async move { saved })
        })
    }

    #[test]
    fn routes_a_close_request_to_the_registered_editor_and_cleans_up_safely() {
        let editor = handle(true);
        let mut registration = register_remote_editor("tab-1", editor.clone());
        assert!(request_close_remote_editor("tab-1"));
        assert_eq!(editor.closes.get(), 1);
        registration.unregister();
        assert!(!request_close_remote_editor("tab-1"));
    }

    #[test]
    fn does_not_let_an_older_cleanup_remove_a_replacement_handle() {
        let mut old = register_remote_editor("tab-2", handle(true));
        let replacement = handle(true);
        let mut current = register_remote_editor("tab-2", replacement.clone());
        old.unregister();
        assert!(request_close_remote_editor("tab-2"));
        assert_eq!(replacement.closes.get(), 1);
        current.unregister();
    }

    #[test]
    fn lets_the_close_request_through_to_the_tab_while_its_terminal_is_in_front() {
        let _registration = register_remote_editor("tab-3", handle(false));
        assert!(!request_close_remote_editor("tab-3"));
    }

    #[test]
    fn asks_nothing_without_edits() {
        let window = window(&[]);
        let _a = edited("a", Vec::new());
        assert_eq!(poll(&mut window.closing(&["a", "unknown"])), Some(true));
        assert_eq!(window.asking.question(), None);
    }

    #[test]
    fn offers_to_save_a_single_file_and_goes_on_only_when_that_worked() {
        let window = window(&[]);
        let outcome = Rc::new(Cell::new(true));
        let saves = Rc::new(Cell::new(0));
        let _a = edited("a", Vec::new());
        let _b = edited(
            "b",
            vec![UnsavedFile {
                save: Some(saving(outcome.clone(), saves.clone())),
                ..UnsavedFile::new("nginx.conf", "/etc/nginx")
            }],
        );

        let mut closing = window.closing(&["a", "b"]);
        assert_eq!(
            window.asking.question(),
            Some(Asked::UnsavedFile("nginx.conf".into()))
        );
        window.asking.save();
        assert_eq!(poll(&mut closing), Some(true));
        assert_eq!(saves.get(), 1);
        assert!(window.activated.borrow().is_empty());

        outcome.set(false);
        let mut closing = window.closing(&["a", "b"]);
        window.asking.save();
        assert_eq!(poll(&mut closing), Some(false));
        assert_eq!(*window.activated.borrow(), ["b"]);
    }

    #[test]
    fn discards_a_single_file_only_when_told_to_and_keeps_it_on_escape() {
        let window = window(&[]);
        let saves = Rc::new(Cell::new(0));
        let _a = edited(
            "a",
            vec![UnsavedFile {
                save: Some(saving(Rc::new(Cell::new(true)), saves.clone())),
                ..UnsavedFile::new("nginx.conf", "/etc/nginx")
            }],
        );
        let mut closing = window.closing(&["a"]);
        window.asking.discard();
        assert_eq!(poll(&mut closing), Some(true));
        let mut closing = window.closing(&["a"]);
        window.asking.dismiss();
        assert_eq!(poll(&mut closing), Some(false));
        assert_eq!(saves.get(), 0);
    }

    #[test]
    fn does_not_offer_to_save_what_cannot_be_written_now() {
        let window = window(&[]);
        let _a = edited("a", vec![UnsavedFile::new("nginx.conf", "/etc/nginx")]);
        let mut closing = window.closing(&["a"]);
        match window.asking.question() {
            Some(Asked::Confirm(options)) => {
                assert_eq!(options.title, "Discard changes to nginx.conf?");
                assert!(options.destructive && options.enter_cancels);
            }
            other => panic!("expected a confirmation, got {other:?}"),
        }
        window.asking.discard();
        assert_eq!(poll(&mut closing), Some(true));
    }

    #[test]
    fn names_several_files_and_counts_those_after_the_fifth() {
        let window = window(&[]);
        let description = |count: usize| {
            let files = (1..=count)
                .map(|index| UnsavedFile::new(format!("f{index}"), "/srv"))
                .collect();
            let _many = edited("many", files);
            let mut closing = window.closing(&["many"]);
            let asked = window.asking.description();
            window.asking.dismiss();
            assert_eq!(poll(&mut closing), Some(false));
            asked
        };
        assert!(description(2).starts_with("f1 and f2 have unsaved changes."));
        assert!(description(5).starts_with("f1, f2, f3, f4 and f5 have"));
        assert!(description(8).starts_with("f1, f2, f3, f4, f5 and 3 more have"));
    }

    #[test]
    fn tells_files_with_one_name_apart_by_their_tab_or_by_their_folder_in_the_same_tab() {
        let window = window(&[("web", "web-01"), ("db", "db-01")]);
        let readme = |folder: &str| UnsavedFile::new("README.md", folder);
        let asked = |tab_ids: &[&str]| {
            let mut closing = window.closing(tab_ids);
            let question = window.asking.question();
            let description = window.asking.description();
            window.asking.dismiss();
            assert_eq!(poll(&mut closing), Some(false));
            // Enter keeps the files: with a single one it would save.
            assert!(matches!(question, Some(Asked::Confirm(options)) if options.enter_cancels));
            description
        };
        {
            let _web = edited(
                "web",
                vec![readme("/srv"), UnsavedFile::new("app.ini", "/etc")],
            );
            let _db = edited("db", vec![readme("/srv")]);
            assert!(
                asked(&["web", "db"])
                    .starts_with("README.md (web-01), app.ini and README.md (db-01) have")
            );
        }
        let _web = edited("web", vec![readme("/srv"), readme("/opt")]);
        let _db = edited("db", vec![readme("/srv")]);
        assert!(
            asked(&["web", "db"])
                .starts_with("README.md (/srv), README.md (/opt) and README.md (db-01) have")
        );
    }

    #[test]
    fn lets_a_file_close_once_all_of_its_text_is_written() {
        let saved = |text: &'static str, outcome: bool| {
            now(save_before_closing(
                move || Some(text.to_string()),
                move || Box::pin(async move { outcome }),
            ))
        };
        assert!(saved("a = 1", true));
        assert!(saved("", true));
        assert!(!saved("a = 1", false));
    }

    #[test]
    fn keeps_a_file_open_when_more_was_typed_while_it_was_written() {
        let text = Rc::new(RefCell::new("a = 1".to_string()));
        let (written, wait) = async_channel::bounded::<bool>(1);
        let read = text.clone();
        let mut closing: Answer<bool> = Box::pin(save_before_closing(
            move || Some(read.borrow().clone()),
            move || Box::pin(async move { wait.recv().await.unwrap_or(false) }),
        ));
        assert_eq!(poll(&mut closing), None);
        *text.borrow_mut() = "a = 12".into();
        written.try_send(true).unwrap();
        assert_eq!(poll(&mut closing), Some(false));
    }

    #[test]
    fn tells_the_desktop_shell_about_the_first_edited_file_and_after_the_last_one() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let log = calls.clone();
        on_unsaved_files_changed(Some(Rc::new(move |window, unsaved| {
            log.borrow_mut().push((window, unsaved))
        })));
        note_unsaved_files("note-a", Some(7), false);
        note_unsaved_files("note-a", Some(7), true);
        note_unsaved_files("note-b", Some(7), true);
        note_unsaved_files("note-a", Some(7), false);
        assert_eq!(*calls.borrow(), [(Some(7), true)]);
        assert!(has_unsaved_files(Some(7)) && has_unsaved_files(None));
        // Another window's files are its own.
        assert!(!has_unsaved_files(Some(8)));
        note_unsaved_files("note-b", Some(7), false);
        assert_eq!(*calls.borrow(), [(Some(7), true), (Some(7), false)]);
        assert!(!has_unsaved_files(Some(7)));
        on_unsaved_files_changed(None);
    }

    #[test]
    fn asks_about_the_files_of_every_tab_and_not_about_one_that_a_question_open_before_it_dealt_with()
     {
        let window = window(&[]);
        let a = edited_handle(false, vec![UnsavedFile::new("a.conf", "/srv")]);
        let b = edited_handle(false, vec![UnsavedFile::new("b.conf", "/srv")]);
        let _a = register_remote_editor_in(Some(41), "all-a", a);
        let _b = register_remote_editor_in(Some(41), "all-b", b.clone());
        // An editor of another window is not this window's to ask about.
        let _other = register_remote_editor_in(
            Some(42),
            "all-c",
            edited_handle(false, vec![UnsavedFile::new("c.conf", "/srv")]),
        );
        let mut first = window.context.questions.confirm(ConfirmOptions {
            title: "Discard changes to b.conf?".into(),
            ..ConfirmOptions::default()
        });
        let mut leaving: Answer<bool> = Box::pin(confirm_discard_all_remote_editors(
            Some(41),
            window.context.clone(),
        ));
        assert_eq!(poll(&mut leaving), None);
        b.files.borrow_mut().clear();
        window.asking.discard();
        assert_eq!(poll(&mut first), Some(true));
        assert_eq!(poll(&mut leaving), None);
        match window.asking.question() {
            Some(Asked::Confirm(options)) => {
                assert_eq!(options.title, "Discard changes to a.conf?")
            }
            other => panic!("expected a confirmation, got {other:?}"),
        }
        window.asking.discard();
        assert_eq!(poll(&mut leaving), Some(true));
        assert_eq!(
            unsaved_files(Some(42))
                .iter()
                .map(|unsaved| unsaved.file.name.as_str())
                .collect::<Vec<_>>(),
            ["c.conf"]
        );
    }

    #[test]
    fn saves_every_unsaved_file_of_a_window_and_says_when_one_is_left() {
        let saves = Rc::new(Cell::new(0));
        let writable = |name: &str, outcome: bool| UnsavedFile {
            save: Some(saving(Rc::new(Cell::new(outcome)), saves.clone())),
            ..UnsavedFile::new(name, "/srv")
        };
        let _a = register_remote_editor_in(
            Some(51),
            "save-a",
            edited_handle(false, vec![writable("a", true), writable("b", true)]),
        );
        assert!(now(save_all_unsaved_files(Some(51))));
        assert_eq!(saves.get(), 2);
        let _b = register_remote_editor_in(
            Some(51),
            "save-b",
            edited_handle(false, vec![writable("c", false)]),
        );
        assert!(!now(save_all_unsaved_files(Some(51))));
        let _c = register_remote_editor_in(
            Some(52),
            "save-c",
            edited_handle(false, vec![UnsavedFile::new("d", "/srv")]),
        );
        assert!(!now(save_all_unsaved_files(Some(52))));
    }
}
