//! Removing a folder with everything in it (port of `server/src/routes/sftp-delete.ts`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::fs::{RemoteFs, SftpError, SftpResult, sent};
use super::paths;
use super::types::SftpEntryType;
use crate::Problem;
use crate::connection::BoxFuture;

/// How many requests of a deletion wait for their answers at once.
const REQUESTS: usize = 32;
/// How many branches of the tree are walked at once; each has a folder open while it lists it.
const BRANCHES: usize = 4;

/// Removes a folder and everything in it, children before their folder, `limit` entries at
/// most. Links are removed, not followed. The tree is walked depth first and counted on the
/// way, so past the limit what was counted is gone and the rest is untouched. A failure is
/// reported once the requests under way have been answered.
pub(crate) async fn delete_tree(fs: &RemoteFs, root: &str, limit: usize) -> Result<(), Problem> {
    let failed = Arc::new(AtomicBool::new(false));
    let tree = Arc::new(TreeDelete {
        fs: fs.clone(),
        requests: Arc::new(Requests::new(failed.clone())),
        remaining: AtomicI64::new(limit as i64),
        branches: AtomicUsize::new(1),
        refused: AtomicBool::new(false),
        failed,
        failure: Mutex::new(None),
    });
    tree.clone().remove(root.to_string()).await;
    if let Some(error) = tree
        .failure
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        return Err(error.into());
    }
    if tree.refused.load(Ordering::SeqCst) {
        return Err(Problem::bad_request(format!(
            "refusing to delete more than {limit} entries"
        )));
    }
    Ok(())
}

struct TreeDelete {
    fs: RemoteFs,
    requests: Arc<Requests>,
    remaining: AtomicI64,
    branches: AtomicUsize,
    refused: AtomicBool,
    failed: Arc<AtomicBool>,
    /// The first failure: it is the one reported.
    failure: Mutex<Option<SftpError>>,
}

impl TreeDelete {
    fn fail(&self, error: SftpError) {
        let mut failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
        if failure.is_none() {
            *failure = Some(error);
            self.failed.store(true, Ordering::SeqCst);
        }
    }

    fn has_failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }

    /// Whether the folder is gone. It never fails: what fails goes to `fail`.
    fn remove(self: Arc<Self>, dir: String) -> BoxFuture<'static, bool> {
        Box::pin(async move {
            let mut inside: Vec<JoinHandle<bool>> = Vec::new();
            let mut seen = true;
            let listing = {
                let (fs, dir) = (self.fs.clone(), dir.clone());
                self.requests
                    .send(move || {
                        let (fs, dir) = (fs.clone(), dir.clone());
                        Box::pin(async move { fs.read_dir(&dir).await })
                    })
                    .await
            };
            match listing {
                Ok(listing) => {
                    for item in listing {
                        if item.filename == "." || item.filename == ".." {
                            continue;
                        }
                        if !self.has_failed()
                            && !self.refused.load(Ordering::SeqCst)
                            && self.remaining.fetch_sub(1, Ordering::SeqCst) - 1 < 0
                        {
                            self.refused.store(true, Ordering::SeqCst);
                        }
                        if self.has_failed() || self.refused.load(Ordering::SeqCst) {
                            seen = false;
                            break;
                        }
                        let child = paths::join(&dir, &item.filename);
                        if super::service::entry_type(item.attrs.permissions.unwrap_or(0))
                            == SftpEntryType::Dir
                        {
                            // With every branch busy the folder is this one's to walk, which
                            // keeps the walk deep, not wide.
                            if self.branches.load(Ordering::SeqCst) < BRANCHES {
                                self.branches.fetch_add(1, Ordering::SeqCst);
                                let tree = self.clone();
                                inside.push(tokio::spawn(async move {
                                    let gone = tree.clone().remove(child).await;
                                    tree.branches.fetch_sub(1, Ordering::SeqCst);
                                    gone
                                }));
                            } else if !self.clone().remove(child).await {
                                seen = false;
                            }
                        } else {
                            let fs = self.fs.clone();
                            let answer = self
                                .requests
                                .start(move || {
                                    let (fs, child) = (fs.clone(), child.clone());
                                    Box::pin(async move { fs.remove(&child).await })
                                })
                                .await;
                            let tree = self.clone();
                            inside.push(tokio::spawn(async move {
                                match answer.await {
                                    Ok(Ok(())) => true,
                                    Ok(Err(error)) => {
                                        tree.fail(error);
                                        false
                                    }
                                    Err(join) => {
                                        tree.fail(SftpError::Other(join.to_string()));
                                        false
                                    }
                                }
                            }));
                        }
                    }
                }
                Err(error) => self.fail(error),
            }
            let mut emptied = true;
            for one in inside {
                emptied &= one.await.unwrap_or(false);
            }
            if !seen || !emptied || self.has_failed() {
                return false;
            }
            let (fs, folder) = (self.fs.clone(), dir.clone());
            let removed = self
                .requests
                .send(move || {
                    let (fs, folder) = (fs.clone(), folder.clone());
                    Box::pin(async move { fs.rmdir(&folder).await })
                })
                .await;
            match removed {
                Ok(()) => true,
                Err(error) => {
                    self.fail(error);
                    false
                }
            }
        })
    }
}

type Request<T> = dyn Fn() -> BoxFuture<'static, SftpResult<T>> + Send + Sync;

struct Turns {
    running: usize,
    started: u64,
    limit: usize,
    exclusive: bool,
    /// Who waits for a turn, and whether alone.
    waiting: VecDeque<(bool, oneshot::Sender<()>)>,
}

/// Sends requests several at a time. Some servers manage only one, as one that allows a single
/// open folder: a request that fails beside others is sent again with nothing else under way,
/// and if that helps, so are all that follow.
struct Requests {
    turns: Mutex<Turns>,
    stopped: Arc<AtomicBool>,
}

impl Requests {
    fn new(stopped: Arc<AtomicBool>) -> Self {
        Self {
            turns: Mutex::new(Turns {
                running: 0,
                started: 0,
                limit: REQUESTS,
                exclusive: false,
                waiting: VecDeque::new(),
            }),
            stopped,
        }
    }

    fn turns(&self) -> std::sync::MutexGuard<'_, Turns> {
        self.turns.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Settles with the answer.
    async fn send<T, F>(self: &Arc<Self>, request: F) -> SftpResult<T>
    where
        T: Send + 'static,
        F: Fn() -> BoxFuture<'static, SftpResult<T>> + Send + Sync + 'static,
    {
        match self.start(request).await.await {
            Ok(answer) => answer,
            Err(join) => Err(SftpError::Other(join.to_string())),
        }
    }

    /// Settles once the request is on its way; the answer follows.
    async fn start<T, F>(self: &Arc<Self>, request: F) -> JoinHandle<SftpResult<T>>
    where
        T: Send + 'static,
        F: Fn() -> BoxFuture<'static, SftpResult<T>> + Send + Sync + 'static,
    {
        self.turn(false).await;
        let requests = self.clone();
        sent(async move { requests.answer(&request).await }).await
    }

    async fn answer<T>(&self, request: &Request<T>) -> SftpResult<T> {
        let (count, beside) = {
            let mut turns = self.turns();
            turns.started += 1;
            (turns.started, turns.running > 1)
        };
        let failed = match request().await {
            Ok(answer) => {
                self.done();
                return Ok(answer);
            }
            Err(error) => {
                let alone = !beside && self.turns().started == count;
                self.done();
                if alone {
                    return Err(error);
                }
                error
            }
        };
        self.turn(true).await;
        let answer = if self.stopped.load(Ordering::SeqCst) {
            Err(failed)
        } else {
            let answer = request().await;
            if answer.is_ok() {
                self.turns().limit = 1;
            }
            answer
        };
        self.turns().exclusive = false;
        self.done();
        answer
    }

    async fn turn(&self, alone: bool) {
        let (go, gone) = oneshot::channel();
        {
            let mut turns = self.turns();
            if alone {
                turns.waiting.push_front((alone, go));
            } else {
                turns.waiting.push_back((alone, go));
            }
            Self::next(&mut turns);
        }
        let _ = gone.await;
    }

    fn done(&self) {
        let mut turns = self.turns();
        turns.running -= 1;
        Self::next(&mut turns);
    }

    fn next(turns: &mut Turns) {
        while let Some((alone, _)) = turns.waiting.front() {
            let alone = *alone;
            if turns.exclusive || turns.running >= if alone { 1 } else { turns.limit } {
                return;
            }
            turns.exclusive = alone;
            turns.running += 1;
            if let Some((_, go)) = turns.waiting.pop_front() {
                let _ = go.send(());
            }
        }
    }
}
