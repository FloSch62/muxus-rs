//! Windows whose files have edits that are not saved (`electron/src/unsaved-files.ts`).
//! What would take the text away with every window, quitting and restarting to update, asks
//! each window first, which offers to save it; the first one to stay keeps them all.
//!
//! A window's own close asks through its shell (`AppShell::close_when_settled`); the
//! question itself is the editors' (`confirm_discard_all_remote_editors`), put to the person
//! by the window it is about ([`WindowQuestions`]).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use muxus_ui::gpui_kit::{App, AsyncApp, BorrowAppContext, Global, Task};

use crate::features::sftp::editor::registry::has_unsaved_files;

/// A window, by the number GPUI gives it (`WindowId::as_u64`).
pub type WindowKey = u64;

/// What a window says to the question: it has it, and then what the person chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsavedFilesReply {
    Asking,
    Leave,
    Stay,
}

/// How long a window may take to say that it has the question before it counts as hung.
pub const WINDOW_ANSWERS_WITHIN: Duration = Duration::from_millis(3000);

/// What the model does to the windows.
pub trait EditedWindows {
    fn is_destroyed(&self, window: WindowKey) -> bool;
    /// Bring the window forward: the question is asked there.
    fn focus(&self, window: WindowKey);
    /// Put the question to the window (`muxus:unsaved-files-question`); it answers with
    /// [`UnsavedFiles::reply`].
    fn ask(&self, window: WindowKey);
    fn close(&self, window: WindowKey);
}

/// Whether a window may leave, once that is known. Every asker of one question gets the
/// same answer.
#[derive(Clone)]
pub struct Leave(Rc<RefCell<LeaveState>>);

struct LeaveState {
    answer: Option<bool>,
    waiting: Vec<Waker>,
}

impl Leave {
    fn open() -> Self {
        Self(Rc::new(RefCell::new(LeaveState {
            answer: None,
            waiting: Vec::new(),
        })))
    }

    fn known(answer: bool) -> Self {
        let leave = Self::open();
        leave.settle(answer);
        leave
    }

    fn settle(&self, answer: bool) {
        let waiting = {
            let mut state = self.0.borrow_mut();
            if state.answer.is_some() {
                return;
            }
            state.answer = Some(answer);
            std::mem::take(&mut state.waiting)
        };
        for waker in waiting {
            waker.wake();
        }
    }
}

impl Future for Leave {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let mut state = self.0.borrow_mut();
        match state.answer {
            Some(answer) => Poll::Ready(answer),
            None => {
                state.waiting.push(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

struct Question {
    leave: Leave,
    since: Instant,
    /// The window has the question; until then it may be one that hangs.
    taken: bool,
}

#[derive(Default)]
struct State {
    edited: BTreeSet<WindowKey>,
    /// Windows that were asked and may close.
    released: BTreeSet<WindowKey>,
    questions: HashMap<WindowKey, Question>,
}

/// Windows whose files have edits that are not saved. What would take the text away with
/// the window asks it first, which offers to save it.
#[derive(Clone)]
pub struct UnsavedFiles {
    state: Rc<RefCell<State>>,
    now: Rc<dyn Fn() -> Instant>,
}

impl Default for UnsavedFiles {
    fn default() -> Self {
        Self::with_clock(Rc::new(Instant::now))
    }
}

impl UnsavedFiles {
    pub fn new() -> Self {
        Self::default()
    }

    /// With a clock of the caller's (tests).
    pub fn with_clock(now: Rc<dyn Fn() -> Instant>) -> Self {
        Self {
            state: Rc::default(),
            now,
        }
    }

    /// A window says whether it has edits that are not saved.
    pub fn report(&self, window: WindowKey, unsaved: bool) {
        let mut state = self.state.borrow_mut();
        if unsaved {
            state.edited.insert(window);
        } else {
            state.edited.remove(&window);
        }
    }

    pub fn reply(&self, window: WindowKey, reply: UnsavedFilesReply) {
        match reply {
            UnsavedFilesReply::Asking => {
                if let Some(question) = self.state.borrow_mut().questions.get_mut(&window) {
                    question.taken = true;
                }
            }
            UnsavedFilesReply::Leave | UnsavedFilesReply::Stay => {
                self.answer(window, reply == UnsavedFilesReply::Leave);
            }
        }
    }

    /// Close the open question of a window with this answer.
    fn answer(&self, window: WindowKey, leave: bool) {
        let question = self.state.borrow_mut().questions.remove(&window);
        if let Some(question) = question {
            question.leave.settle(leave);
        }
    }

    /// The window is gone, and its files with it.
    pub fn forget(&self, window: WindowKey) {
        {
            let mut state = self.state.borrow_mut();
            state.edited.remove(&window);
            state.released.remove(&window);
        }
        self.answer(window, false);
    }

    pub fn holds(&self, windows: &dyn EditedWindows, window: WindowKey) -> bool {
        if windows.is_destroyed(window) {
            return false;
        }
        let state = self.state.borrow();
        state.edited.contains(&window) && !state.released.contains(&window)
    }

    /// Whether the text in a window may go with it, which the person is asked where there
    /// is any.
    pub fn may_leave(&self, windows: &dyn EditedWindows, window: WindowKey) -> Leave {
        if !self.holds(windows, window) {
            return Leave::known(true);
        }
        let now = (self.now)();
        let open = {
            let state = self.state.borrow();
            state
                .questions
                .get(&window)
                .map(|open| (open.leave.clone(), open.taken, open.since))
        };
        if let Some((leave, taken, since)) = open {
            // A window that hangs shows no question, and must not stay for good.
            if !taken && now.duration_since(since) >= WINDOW_ANSWERS_WITHIN {
                self.answer(window, true);
            } else {
                windows.focus(window);
            }
            return leave;
        }
        let leave = Leave::open();
        self.state.borrow_mut().questions.insert(
            window,
            Question {
                leave: leave.clone(),
                since: now,
                taken: false,
            },
        );
        windows.focus(window);
        windows.ask(window);
        leave
    }

    /// One window after the other; the first one to stay keeps them all.
    pub async fn may_leave_all(&self, windows: &dyn EditedWindows, all: &[WindowKey]) -> bool {
        for window in all {
            if !self.may_leave(windows, *window).await {
                return false;
            }
        }
        true
    }

    /// Close a window that holds files once it may go.
    pub async fn close_when_settled(&self, windows: &dyn EditedWindows, window: WindowKey) {
        if !self.may_leave(windows, window).await || windows.is_destroyed(window) {
            return;
        }
        self.state.borrow_mut().released.insert(window);
        windows.close(window);
    }
}

/// The app windows, oldest first.
pub type ListWindows = Rc<dyn Fn(&App) -> Vec<WindowKey>>;
/// Bring a window forward.
pub type FocusWindow = Rc<dyn Fn(WindowKey, &mut App)>;
/// The question closing a tab asks, for every file of the window: true once its text may go
/// (it was saved, or the person let it go).
pub type AskWindow = Rc<dyn Fn(WindowKey, &mut App) -> Task<bool>>;

/// What the questions need of the windows that hold tabs; their shell provides it.
#[derive(Clone)]
pub struct WindowQuestions {
    pub app_windows: ListWindows,
    pub focus: FocusWindow,
    pub ask: AskWindow,
}

struct Desktop {
    files: UnsavedFiles,
    questions: Option<WindowQuestions>,
    /// The windows are being asked because the app is to quit.
    asking_to_quit: bool,
    /// The person was asked about the edited files, and quitting goes ahead.
    quit_agreed: bool,
}

impl Global for Desktop {}

/// The app's windows for the model. What it does to them waits for the end of the turn:
/// the code of the window it is about may be what is running.
struct AppWindows {
    cx: AsyncApp,
    files: UnsavedFiles,
    questions: WindowQuestions,
}

impl EditedWindows for AppWindows {
    fn is_destroyed(&self, _: WindowKey) -> bool {
        // A window that closed was forgotten, and holds nothing.
        false
    }

    fn focus(&self, window: WindowKey) {
        let focus = self.questions.focus.clone();
        self.cx
            .spawn(async move |cx| cx.update(|cx| focus(window, cx)))
            .detach();
    }

    fn ask(&self, window: WindowKey) {
        let (ask, files) = (self.questions.ask.clone(), self.files.clone());
        self.cx
            .spawn(async move |cx| {
                files.reply(window, UnsavedFilesReply::Asking);
                let leave = cx.update(|cx| ask(window, cx)).await;
                files.reply(
                    window,
                    if leave {
                        UnsavedFilesReply::Leave
                    } else {
                        UnsavedFilesReply::Stay
                    },
                );
            })
            .detach();
    }

    fn close(&self, _: WindowKey) {}
}

/// Start following which windows have unsaved files. Asking twice keeps what is there.
pub fn init(cx: &mut App) {
    if cx.has_global::<Desktop>() {
        return;
    }
    cx.set_global(Desktop {
        files: UnsavedFiles::new(),
        questions: None,
        asking_to_quit: false,
        quit_agreed: false,
    });
}

/// How the windows are asked (their shell registers it once).
pub fn set_window_questions(questions: WindowQuestions, cx: &mut App) {
    init(cx);
    cx.update_global::<Desktop, _>(|desktop, _| desktop.questions = Some(questions));
}

/// A window is gone, and its files with it.
pub fn forget(window: WindowKey, cx: &mut App) {
    if let Some(desktop) = cx.try_global::<Desktop>() {
        desktop.files.clone().forget(window);
    }
}

fn app_windows(cx: &App) -> Option<(UnsavedFiles, AppWindows, Vec<WindowKey>)> {
    let desktop = cx.try_global::<Desktop>()?;
    let questions = desktop.questions.clone()?;
    let all = (questions.app_windows)(cx);
    // What the editors of each window say right now (`muxus:unsaved-files`).
    for window in &all {
        desktop
            .files
            .report(*window, has_unsaved_files(Some(*window)));
    }
    Some((
        desktop.files.clone(),
        AppWindows {
            cx: cx.to_async(),
            files: desktop.files.clone(),
            questions,
        },
        all,
    ))
}

/// Whether any app window has unsaved files that it was not asked about yet.
pub fn any_window_holds(cx: &App) -> bool {
    app_windows(cx).is_some_and(|(files, windows, all)| {
        all.iter().any(|window| files.holds(&windows, *window))
    })
}

/// `mayLeaveAll(appWindows())`: whether every window may close, which the person is asked
/// where a file has unsaved edits. One window after the other; the first to stay keeps them
/// all.
pub fn may_leave_all(cx: &mut App) -> Task<bool> {
    let Some((files, windows, all)) = app_windows(cx) else {
        return Task::ready(true);
    };
    cx.spawn(async move |_| files.may_leave_all(&windows, &all).await)
}

/// Quit, asking about the edited files first (`before-quit`): asked while the backend
/// still runs, which is what saves the files.
pub fn quit(cx: &mut App) {
    let agreed = cx
        .try_global::<Desktop>()
        .is_none_or(|desktop| desktop.quit_agreed);
    if agreed || !any_window_holds(cx) {
        quit_without_asking(cx);
        return;
    }
    // Asked to quit again while a question is open: its window comes forward, and the
    // answer it gets is the one the first asker waits for.
    let again = cx.global::<Desktop>().asking_to_quit;
    cx.global_mut::<Desktop>().asking_to_quit = true;
    let leaving = may_leave_all(cx);
    cx.spawn(async move |cx| {
        let leave = leaving.await;
        if again {
            return;
        }
        cx.update(|cx| {
            cx.global_mut::<Desktop>().asking_to_quit = false;
            if leave {
                quit_without_asking(cx);
            }
        });
    })
    .detach();
}

/// `quitWithoutAsking`: the person agreed already, or nothing would be lost.
pub fn quit_without_asking(cx: &mut App) {
    if cx.has_global::<Desktop>() {
        cx.global_mut::<Desktop>().quit_agreed = true;
    }
    cx.quit();
}

/// Whether quitting was agreed to: every window let its files go, or none had any.
pub fn quit_agreed(cx: &App) -> bool {
    cx.try_global::<Desktop>()
        .is_some_and(|desktop| desktop.quit_agreed)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use futures_lite::future::{block_on, poll_once};

    use super::*;

    /// The windows of the test: what each was sent and how often one was brought forward.
    #[derive(Default)]
    struct Fake {
        destroyed: RefCell<BTreeSet<WindowKey>>,
        asked: RefCell<Vec<WindowKey>>,
        focused: RefCell<Vec<WindowKey>>,
        closed: RefCell<Vec<WindowKey>>,
    }

    impl Fake {
        fn asked(&self, window: WindowKey) -> usize {
            self.asked
                .borrow()
                .iter()
                .filter(|id| **id == window)
                .count()
        }
    }

    impl EditedWindows for Fake {
        fn is_destroyed(&self, window: WindowKey) -> bool {
            self.destroyed.borrow().contains(&window)
        }
        fn focus(&self, window: WindowKey) {
            self.focused.borrow_mut().push(window);
        }
        fn ask(&self, window: WindowKey) {
            self.asked.borrow_mut().push(window);
        }
        fn close(&self, window: WindowKey) {
            self.closed.borrow_mut().push(window);
            self.destroyed.borrow_mut().insert(window);
        }
    }

    /// A clock the test moves (`vi.useFakeTimers`).
    fn clock() -> (UnsavedFiles, Rc<Cell<Instant>>) {
        let now = Rc::new(Cell::new(Instant::now()));
        let read = now.clone();
        (UnsavedFiles::with_clock(Rc::new(move || read.get())), now)
    }

    fn advance(now: &Cell<Instant>, ms: u64) {
        now.set(now.get() + Duration::from_millis(ms));
    }

    /// What a future has to say right now.
    fn now<T>(future: &mut (impl Future<Output = T> + Unpin)) -> Option<T> {
        block_on(poll_once(future))
    }

    const WIN: WindowKey = 1;

    // tests/unit/electron/unsaved-files.test.ts

    #[test]
    fn lets_a_window_go_without_a_question_when_nothing_would_be_lost() {
        let (files, _) = clock();
        let windows = Fake::default();
        assert_eq!(now(&mut files.may_leave(&windows, WIN)), Some(true));
        files.report(WIN, true);
        files.report(WIN, false);
        assert!(!files.holds(&windows, WIN));
        assert_eq!(now(&mut files.may_leave(&windows, WIN)), Some(true));
        assert_eq!(windows.asked(WIN), 0);
    }

    #[test]
    fn closes_a_window_only_after_it_agreed() {
        let (files, _) = clock();
        let windows = Fake::default();
        files.report(WIN, true);
        assert!(files.holds(&windows, WIN));
        let mut closing = Box::pin(files.close_when_settled(&windows, WIN));
        assert_eq!(now(&mut closing), None);
        assert_eq!(*windows.focused.borrow(), [WIN]);
        assert_eq!(windows.asked(WIN), 1);
        files.reply(WIN, UnsavedFilesReply::Asking);
        assert_eq!(now(&mut closing), None);
        assert!(windows.closed.borrow().is_empty());
        files.reply(WIN, UnsavedFilesReply::Leave);
        assert_eq!(now(&mut closing), Some(()));
        assert_eq!(*windows.closed.borrow(), [WIN]);
        // The close that follows is not held back again.
        assert!(!files.holds(&windows, WIN));
    }

    #[test]
    fn asks_anew_after_the_files_were_kept() {
        let (files, _) = clock();
        let windows = Fake::default();
        files.report(WIN, true);
        let mut closing = Box::pin(files.close_when_settled(&windows, WIN));
        assert_eq!(now(&mut closing), None);
        files.reply(WIN, UnsavedFilesReply::Stay);
        assert_eq!(now(&mut closing), Some(()));
        assert!(windows.closed.borrow().is_empty());
        assert!(files.holds(&windows, WIN));
        let mut again = files.may_leave(&windows, WIN);
        assert_eq!(windows.asked(WIN), 2);
        files.reply(WIN, UnsavedFilesReply::Leave);
        assert_eq!(now(&mut again), Some(true));
    }

    #[test]
    fn asks_once_however_often_the_window_is_told_to_close() {
        let (files, time) = clock();
        let windows = Fake::default();
        files.report(WIN, true);
        let mut first = files.may_leave(&windows, WIN);
        files.reply(WIN, UnsavedFilesReply::Asking);
        advance(&time, 60_000);
        let mut second = files.may_leave(&windows, WIN);
        assert_eq!(windows.asked(WIN), 1);
        assert_eq!(windows.focused.borrow().len(), 2);
        files.reply(WIN, UnsavedFilesReply::Leave);
        assert_eq!(
            (now(&mut first), now(&mut second)),
            (Some(true), Some(true))
        );
    }

    #[test]
    fn lets_a_window_go_that_hangs_on_the_second_try() {
        let (files, time) = clock();
        let windows = Fake::default();
        files.report(WIN, true);
        let mut first = files.may_leave(&windows, WIN);
        advance(&time, 500);
        let mut early = files.may_leave(&windows, WIN);
        assert_eq!(now(&mut early), None);
        advance(&time, 4000);
        assert_eq!(now(&mut files.may_leave(&windows, WIN)), Some(true));
        assert_eq!(now(&mut first), Some(true));
    }

    #[test]
    fn drops_the_files_and_the_question_of_a_window_that_is_gone() {
        let (files, _) = clock();
        let windows = Fake::default();
        files.report(WIN, true);
        let mut closing = files.may_leave(&windows, WIN);
        files.forget(WIN);
        assert_eq!(now(&mut closing), Some(false));
        assert!(!files.holds(&windows, WIN));
    }

    #[test]
    fn keeps_every_window_as_soon_as_one_of_them_stays() {
        let (files, _) = clock();
        let windows = Fake::default();
        let (second, third) = (2, 3);
        for window in [WIN, second, third] {
            files.report(window, true);
        }
        let all = [WIN, second, third];
        let mut leaving = Box::pin(files.may_leave_all(&windows, &all));
        assert_eq!(now(&mut leaving), None);
        files.reply(WIN, UnsavedFilesReply::Leave);
        assert_eq!(now(&mut leaving), None);
        assert_eq!(windows.asked(second), 1);
        files.reply(second, UnsavedFilesReply::Stay);
        assert_eq!(now(&mut leaving), Some(false));
        assert_eq!(windows.asked(third), 0);
        // Nothing closed, so the first one still has its files, too.
        assert!(files.holds(&windows, WIN));

        let both = [WIN, second];
        let mut leaving = Box::pin(files.may_leave_all(&windows, &both));
        assert_eq!(now(&mut leaving), None);
        files.reply(WIN, UnsavedFilesReply::Leave);
        assert_eq!(now(&mut leaving), None);
        assert_eq!(windows.asked(second), 2);
        files.reply(second, UnsavedFilesReply::Leave);
        assert_eq!(now(&mut leaving), Some(true));
    }
}
