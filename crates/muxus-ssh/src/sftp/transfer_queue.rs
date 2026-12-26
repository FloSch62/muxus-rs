//! Runs the requests of a transfer a few at a time (port of `client/src/transfer-queue.ts`).
//!
//! A small file takes several round trips to the host and next to no time to send, so a folder
//! of them is transferred a few at a time. What the user sees stays that of files going one
//! after the other.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;

use std::time::Instant;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use unicode_normalization::UnicodeNormalization as _;

use super::progress::{ByteProgress, CancelSignal};
use super::upload::TransferPhase;

/// From this size on a file fills the link by itself, and is transferred alone.
pub const ALONE_FROM_BYTES: u64 = 1024 * 1024;
/// Requests a job has under way at most.
pub const AT_ONCE: usize = 3;
/// Every job may have one request under way at any time. For more it needs one of these
/// places, which all jobs share: saves, listings and other requests need the connection too.
const SHARED_PLACES: usize = 2;
/// The first files go one by one. A host that refuses them, or a folder that holds them
/// already, shows before others are under way.
const ONE_BY_ONE_FIRST: usize = 2;

/// The code a transfer the user stopped fails with.
pub const TRANSFER_CANCELLED: &str = "TRANSFER_CANCELLED";

/// Whether a file is transferred beside others. One of unknown size may be large.
pub fn goes_beside_others(size: Option<u64>) -> bool {
    size.is_some_and(|size| size < ALONE_FROM_BYTES)
}

/// The paths that a file system may take for one before them, as Windows takes `makefile` for
/// `Makefile`. Their files go alone, so that the second finds the first and the user is asked.
pub fn paths_like_earlier_ones<'a>(paths: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut alike = HashSet::new();
    for path in paths {
        let folded = path.nfc().collect::<String>().to_lowercase();
        if !seen.insert(folded) {
            alike.insert(path.to_string());
        }
    }
    alike
}

/// The places jobs share for what they run beside their one request.
#[derive(Clone)]
pub struct Places(Arc<Semaphore>);

impl Places {
    /// The places every job of the app shares.
    pub fn shared() -> Self {
        static SHARED: OnceLock<Places> = OnceLock::new();
        SHARED.get_or_init(Self::own).clone()
    }

    /// Places of their own, for jobs that are counted apart (tests).
    pub fn own() -> Self {
        Self(Arc::new(Semaphore::new(SHARED_PLACES)))
    }

    /// Takes a place, if one is free. Dropping it gives it back.
    fn take(&self) -> Option<OwnedSemaphorePermit> {
        self.0.clone().try_acquire_owned().ok()
    }
}

impl Default for Places {
    fn default() -> Self {
        Self::shared()
    }
}

/// What a job's requests fail with.
pub trait JobError: Sized {
    /// What a job the user stopped ends with.
    fn cancelled() -> Self;

    /// Whether asking again can help. It cannot where nothing answered at all, or where Muxus
    /// refuses the request itself.
    fn worth_another_try(&self) -> bool;
}

/// Who may stop a job, and the places it shares with the others.
#[derive(Clone, Default)]
pub struct Job {
    pub cancel: Option<CancelSignal>,
    pub places: Places,
}

impl Job {
    pub fn new(cancel: &CancelSignal) -> Self {
        Self {
            cancel: Some(cancel.clone()),
            places: Places::shared(),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(CancelSignal::is_cancelled)
    }

    fn check<E: JobError>(&self) -> Result<(), E> {
        if self.cancelled() {
            Err(E::cancelled())
        } else {
            Ok(())
        }
    }

    /// The job is over, nothing answered, or the request is refused: asking again is of no use.
    fn worth_another_try<E: JobError>(&self, error: &E) -> bool {
        !self.cancelled() && error.worth_another_try()
    }
}

struct Running<F: Future> {
    index: usize,
    count: u64,
    beside_at_first: bool,
    /// The shared place it holds; a job's one request without a place holds none.
    place: Option<OwnedSemaphorePermit>,
    request: Pin<Box<F>>,
    /// Its outcome, where it had one as soon as it was started.
    outcome: Option<F::Output>,
}

/// A request that is over: which one, how, and whether others were under way meanwhile.
struct Settled<R> {
    index: usize,
    outcome: R,
    beside: bool,
}

/// The requests a job has under way, never more than its places allow.
///
/// A request runs while the job waits for one of them. It is polled once when it starts, so
/// one that hands its work to a runtime goes on between those waits too.
struct UnderWay<F: Future> {
    places: Places,
    requests: Vec<Running<F>>,
    started: u64,
    without_place: usize,
}

impl<F: Future> UnderWay<F> {
    fn new(places: Places) -> Self {
        Self {
            places,
            requests: Vec::new(),
            started: 0,
            without_place: 0,
        }
    }

    fn count(&self) -> usize {
        self.requests.len()
    }

    /// Room for one more request: `None` where there is none, else the place it takes, if any.
    fn room(&self) -> Option<Option<OwnedSemaphorePermit>> {
        if self.count() >= AT_ONCE {
            return None;
        }
        if self.without_place == 0 {
            return Some(None);
        }
        self.places.take().map(Some)
    }

    /// Starts `request` in the `room` found for it.
    async fn start(&mut self, room: Option<OwnedSemaphorePermit>, index: usize, request: F) {
        if room.is_none() {
            self.without_place += 1;
        }
        self.started += 1;
        let mut request = Box::pin(request);
        let outcome = std::future::poll_fn(|cx| Poll::Ready(request.as_mut().poll(cx))).await;
        self.requests.push(Running {
            index,
            count: self.started,
            beside_at_first: self.count() > 0,
            place: room,
            request,
            outcome: match outcome {
                Poll::Ready(outcome) => Some(outcome),
                Poll::Pending => None,
            },
        });
    }

    /// Settles when one of them has, with all that have by then.
    async fn one(&mut self) -> Vec<Settled<F::Output>> {
        std::future::poll_fn(|cx| {
            let mut settled = Vec::new();
            let mut at = 0;
            while at < self.requests.len() {
                let running = &mut self.requests[at];
                let outcome = match running.outcome.take() {
                    Some(outcome) => Poll::Ready(outcome),
                    None => running.request.as_mut().poll(cx),
                };
                let Poll::Ready(outcome) = outcome else {
                    at += 1;
                    continue;
                };
                let running = self.requests.remove(at);
                if running.place.is_none() {
                    self.without_place -= 1;
                }
                settled.push(Settled {
                    index: running.index,
                    outcome,
                    beside: running.beside_at_first || self.started != running.count,
                });
            }
            if settled.is_empty() {
                Poll::Pending
            } else {
                Poll::Ready(settled)
            }
        })
        .await
    }

    async fn all(&mut self) -> Vec<Settled<F::Output>> {
        let mut settled = Vec::new();
        while self.count() > 0 {
            settled.append(&mut self.one().await);
        }
        settled
    }
}

/// For [`each_in_turn`]: every item may go beside others.
pub fn all_beside<T>(_item: &T) -> bool {
    true
}

/// For [`each_in_turn`]: no error is a question to the user.
pub fn no_answer<T, E>(
    _item: &T,
    _index: usize,
    _error: &E,
) -> std::future::Ready<Result<bool, E>> {
    std::future::ready(Ok(false))
}

/// Runs a job's requests, one for each item, in the order of the items and a few at a time
/// where `beside` allows it.
///
/// After a failure nothing new starts, and what is under way finishes. A host may refuse only
/// because it manages one file at a time, as some devices do: what failed beside others is
/// tried once more alone, and if that helps the rest goes one by one. Otherwise its error is
/// the job's.
///
/// `answer` may deal with an error that is a question to the user instead, and says whether it
/// did. It runs with nothing else under way, so there is one question at a time, in the order
/// of the items.
pub async fn each_in_turn<'a, T, E, F, A>(
    items: &'a [T],
    run: impl Fn(&'a T, usize) -> F,
    job: &Job,
    beside: impl Fn(&T) -> bool,
    answer: impl Fn(&'a T, usize, &E) -> A,
) -> Result<(), E>
where
    E: JobError,
    F: Future<Output = Result<(), E>>,
    A: Future<Output = Result<bool, E>>,
{
    let mut under_way = UnderWay::new(job.places.clone());
    let mut failures: Vec<(usize, E, bool)> = Vec::new();
    let mut alone = false;
    let mut next = 0;
    loop {
        loop {
            let may_start = next < items.len()
                && failures.is_empty()
                && !job.cancelled()
                // A file that goes alone was started with nothing under way, and is the last
                // one started.
                && (under_way.count() == 0
                    || (!alone
                        && next > ONE_BY_ONE_FIRST
                        && beside(&items[next])
                        && beside(&items[next - 1])));
            if !may_start {
                break;
            }
            let Some(room) = under_way.room() else { break };
            let index = next;
            next += 1;
            under_way
                .start(room, index, run(&items[index], index))
                .await;
        }
        if under_way.count() > 0 {
            let mut settled = under_way.one().await;
            loop {
                for one in settled {
                    if let Err(error) = one.outcome {
                        failures.push((one.index, error, one.beside));
                    }
                }
                if under_way.count() == 0 || (failures.is_empty() && !job.cancelled()) {
                    break;
                }
                settled = under_way.all().await;
            }
            if failures.is_empty() && !job.cancelled() {
                continue;
            }
        }
        if failures.is_empty() && next >= items.len() {
            return Ok(());
        }
        job.check()?;
        failures.sort_by_key(|(index, ..)| *index);
        for (index, error, beside) in std::mem::take(&mut failures) {
            let item = &items[index];
            job.check()?;
            if answer(item, index, &error).await? {
                continue;
            }
            if !beside || !job.worth_another_try(&error) {
                return Err(error);
            }
            match run(item, index).await {
                Ok(()) => alone = true,
                Err(again) => {
                    if answer(item, index, &again).await? {
                        continue;
                    }
                    job.check()?;
                    // The first one tells more: by now the connection may be gone.
                    return Err(error);
                }
            }
        }
    }
}

/// Reads items, which may be added meanwhile, a few ahead of [`next`](Self::next), which hands
/// out one result after the other in the order of the items. As in [`each_in_turn`], one that
/// fails beside others is tried again alone.
pub struct ReadAhead<T, R, F, Read>
where
    F: Future<Output = R>,
{
    items: Vec<T>,
    read: Read,
    job: Job,
    under_way: UnderWay<F>,
    outcomes: HashMap<usize, (R, bool)>,
    started: usize,
    handed: usize,
    alone: bool,
}

impl<T, V, E, F, Read> ReadAhead<T, Result<V, E>, F, Read>
where
    T: Clone,
    E: JobError,
    F: Future<Output = Result<V, E>>,
    Read: Fn(T) -> F,
{
    pub fn new(items: Vec<T>, read: Read, job: &Job) -> Self {
        Self {
            items,
            read,
            job: job.clone(),
            under_way: UnderWay::new(job.places.clone()),
            outcomes: HashMap::new(),
            started: 0,
            handed: 0,
            alone: false,
        }
    }

    /// Adds an item to read after the others.
    pub fn push(&mut self, item: T) {
        self.items.push(item);
    }

    /// How many items there are, read or not.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn may_start(&self) -> bool {
        self.started < self.items.len()
            && !self.job.cancelled()
            && (self.under_way.count() == 0
                || (!self.alone && self.started < self.handed + AT_ONCE))
    }

    fn keep(&mut self, settled: Vec<Settled<Result<V, E>>>) {
        for one in settled {
            self.outcomes.insert(one.index, (one.outcome, one.beside));
        }
    }

    /// The result for the next item; `None` once every item has been handed out.
    pub async fn next(&mut self) -> Option<Result<V, E>> {
        if self.handed >= self.items.len() {
            return None;
        }
        let index = self.handed;
        self.handed += 1;
        loop {
            if let Err(cancelled) = self.job.check() {
                return Some(Err(cancelled));
            }
            if let Some((outcome, beside)) = self.outcomes.remove(&index) {
                let reason = match outcome {
                    Ok(result) => return Some(Ok(result)),
                    Err(reason) => reason,
                };
                let settled = self.under_way.all().await;
                self.keep(settled);
                if !beside || !self.job.worth_another_try(&reason) {
                    return Some(Err(reason));
                }
                return Some(match (self.read)(self.items[index].clone()).await {
                    Ok(result) => {
                        self.alone = true;
                        Ok(result)
                    }
                    Err(_) => Err(match self.job.check() {
                        Err(cancelled) => cancelled,
                        Ok(()) => reason,
                    }),
                });
            }
            while self.may_start() {
                let Some(room) = self.under_way.room() else {
                    break;
                };
                let at = self.started;
                self.started += 1;
                let request = (self.read)(self.items[at].clone());
                self.under_way.start(room, at, request).await;
            }
            if !self.outcomes.contains_key(&index) {
                let settled = self.under_way.one().await;
                self.keep(settled);
            }
        }
    }
}

const SPEED_SAMPLE_MS: f64 = 250.0;

/// What a [`TransferMeter`] reports: the job's one progress bar.
#[derive(Debug, Clone, PartialEq)]
pub struct MeterProgress {
    pub name: String,
    pub file_index: usize,
    pub loaded: u64,
    pub total: Option<u64>,
    pub bytes_per_second: f64,
    pub phase: TransferPhase,
}

#[derive(Default)]
struct MeteredFile {
    loaded: u64,
    phase: Option<TransferPhase>,
}

struct Meter<'r> {
    completed: u64,
    files: HashMap<u64, MeteredFile>,
    next_file: u64,
    latest: Option<(String, usize)>,
    loaded: u64,
    speed: f64,
    sampled_at: Instant,
    sampled_bytes: u64,
    total: u64,
    report: Box<dyn FnMut(MeterProgress) + Send + 'r>,
}

/// Adds up the files of a job for its one progress bar. The bar never goes back, not when a
/// file starts over either, and shows the file started last.
pub struct TransferMeter<'r> {
    meter: Mutex<Meter<'r>>,
}

impl<'r> TransferMeter<'r> {
    pub fn new(total: u64, report: impl FnMut(MeterProgress) + Send + 'r) -> Self {
        Self {
            meter: Mutex::new(Meter {
                completed: 0,
                files: HashMap::new(),
                next_file: 0,
                latest: None,
                loaded: 0,
                speed: 0.0,
                sampled_at: Instant::now(),
                sampled_bytes: 0,
                total,
                report: Box::new(report),
            }),
        }
    }

    fn meter(&self) -> std::sync::MutexGuard<'_, Meter<'r>> {
        self.meter.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Bytes of the files that are done.
    pub fn completed(&self) -> u64 {
        self.meter().completed
    }

    /// Counts `bytes` as done: a file that was left out on purpose.
    pub fn add_completed(&self, bytes: u64) {
        self.meter().completed += bytes;
    }

    /// The transfer of one file begins: the bar shows its name from now on.
    pub fn start(&self, name: &str, file_index: usize, size: Option<u64>) -> FileMeter<'_, 'r> {
        let mut meter = self.meter();
        let file = meter.next_file;
        meter.next_file += 1;
        meter.files.insert(file, MeteredFile::default());
        meter.latest = Some((name.to_string(), file_index));
        FileMeter {
            meter: self,
            file,
            // Of a small file the speed says nothing; what counts is how fast they arrive
            // together.
            own_speed: !goes_beside_others(size),
        }
    }
}

impl Meter<'_> {
    fn show(
        &mut self,
        file: u64,
        loaded: Option<u64>,
        phase: TransferPhase,
        own_speed: Option<f64>,
    ) {
        if let Some(file) = self.files.get_mut(&file) {
            if let Some(loaded) = loaded {
                file.loaded = loaded;
            }
            file.phase = Some(phase);
        }
        let loaded = self.completed + self.files.values().map(|file| file.loaded).sum::<u64>();
        self.loaded = self.loaded.max(loaded);
        self.sample();
        // Cancel is offered as long as something can still be cancelled.
        let phase = [
            TransferPhase::Transferring,
            TransferPhase::Preparing,
            TransferPhase::Finalizing,
        ]
        .into_iter()
        .find(|one| self.files.values().any(|file| file.phase == Some(*one)))
        .unwrap_or(TransferPhase::Transferring);
        let Some((name, file_index)) = self.latest.clone() else {
            return;
        };
        // A file that grew since it was listed must not run past the end of the bar.
        let total = self.total.max(self.loaded);
        let progress = MeterProgress {
            name,
            file_index,
            loaded: self.loaded,
            total: (total > 0).then_some(total),
            bytes_per_second: own_speed.unwrap_or(self.speed),
            phase,
        };
        (self.report)(progress);
    }

    fn sample(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.sampled_at).as_secs_f64() * 1000.0;
        if elapsed < SPEED_SAMPLE_MS {
            return;
        }
        let speed = (self.loaded - self.sampled_bytes) as f64 * 1000.0 / elapsed;
        self.speed = if self.speed > 0.0 {
            self.speed * 0.72 + speed * 0.28
        } else {
            speed
        };
        self.sampled_at = now;
        self.sampled_bytes = self.loaded;
    }
}

/// How the transfer of one file is going, as its [`TransferMeter`] hears it.
pub struct FileMeter<'m, 'r> {
    meter: &'m TransferMeter<'r>,
    file: u64,
    own_speed: bool,
}

impl FileMeter<'_, '_> {
    fn show(&self, loaded: Option<u64>, phase: TransferPhase, bytes_per_second: f64) {
        let own_speed = self.own_speed.then_some(bytes_per_second);
        self.meter.meter().show(self.file, loaded, phase, own_speed);
    }

    pub fn preparing(&self) {
        self.show(None, TransferPhase::Preparing, 0.0);
    }

    pub fn progress(&self, progress: ByteProgress) {
        self.show(
            Some(progress.loaded),
            TransferPhase::Transferring,
            progress.bytes_per_second,
        );
    }

    pub fn finalizing(&self, loaded: u64) {
        self.show(Some(loaded), TransferPhase::Finalizing, 0.0);
    }

    /// It is over; `bytes` count as done, none for a file that failed or was left out.
    pub fn end(&self, bytes: u64) {
        let mut meter = self.meter.meter();
        if meter.files.remove(&self.file).is_some() {
            meter.completed += bytes;
        }
    }
}

#[cfg(test)]
mod tests;
