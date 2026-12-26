//! Port of tests/unit/client/transfer-queue.test.ts. "goes one by one where windows cannot
//! share their places" has no counterpart: the places are this process's own.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use super::*;
use crate::Problem;

async fn wait(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn numbers(count: usize) -> Vec<usize> {
    (0..count).collect()
}

fn own_job() -> Job {
    Job {
        cancel: None,
        places: Places::own(),
    }
}

fn cancellable() -> (CancelSignal, Job) {
    let cancel = CancelSignal::new();
    let job = Job {
        cancel: Some(cancel.clone()),
        places: Places::own(),
    };
    (cancel, job)
}

#[derive(Default)]
struct Log {
    started: Vec<usize>,
    finished: Vec<usize>,
    under_way: usize,
    /// How many were under way at once.
    most: usize,
    sizes: Vec<usize>,
    /// What started after the first failure.
    late: Vec<usize>,
    failed: bool,
}

type Fail = Rc<dyn Fn(usize, usize, usize) -> Option<Problem>>;

/// Requests that take a moment each.
#[derive(Clone)]
struct Host {
    log: Rc<RefCell<Log>>,
    fail: Fail,
}

impl Host {
    fn new() -> Self {
        Self::failing(|_, _, _| None)
    }

    fn failing(fail: impl Fn(usize, usize, usize) -> Option<Problem> + 'static) -> Self {
        Self {
            log: Rc::default(),
            fail: Rc::new(fail),
        }
    }

    async fn run(&self, item: usize) -> Result<(), Problem> {
        let error = {
            let mut log = self.log.borrow_mut();
            log.started.push(item);
            if log.failed {
                log.late.push(item);
            }
            log.under_way += 1;
            log.most = log.most.max(log.under_way);
            let under_way = log.under_way;
            log.sizes.push(under_way);
            let attempt = log.started.iter().filter(|one| **one == item).count();
            (self.fail)(item, under_way, attempt)
        };
        wait(5).await;
        let mut log = self.log.borrow_mut();
        log.under_way -= 1;
        if let Some(error) = error {
            log.failed = true;
            return Err(error);
        }
        log.finished.push(item);
        Ok(())
    }

    fn sorted_finished(&self) -> Vec<usize> {
        let mut finished = self.log.borrow().finished.clone();
        finished.sort_unstable();
        finished
    }
}

/// A host that allows one open file: every request beside another is refused.
fn one_at_a_time(_item: usize, under_way: usize, _attempt: usize) -> Option<Problem> {
    (under_way > 1).then(|| Problem::internal("Too many open files"))
}

/// Runs `request` after `then`, which sees it started and nothing more of it.
async fn started<F: Future>(request: F, then: impl FnOnce()) -> F::Output {
    let mut request = std::pin::pin!(request);
    let first = std::future::poll_fn(|cx| Poll::Ready(request.as_mut().poll(cx))).await;
    then();
    match first {
        Poll::Ready(outcome) => outcome,
        Poll::Pending => request.await,
    }
}

async fn each(items: &[usize], host: &Host, job: &Job) -> Result<(), Problem> {
    each_in_turn(items, |item, _| host.run(*item), job, all_beside, no_answer).await
}

#[tokio::test]
async fn starts_them_in_order_the_first_two_alone_and_then_three_at_once() {
    let host = Host::new();
    each(&numbers(12), &host, &own_job()).await.unwrap();
    let log = host.log.borrow();
    assert_eq!(log.started, numbers(12));
    assert_eq!(host.sorted_finished(), numbers(12));
    assert_eq!(log.sizes[..3], [1, 1, 1]);
    assert_eq!(log.most, 3);
}

#[tokio::test]
async fn leaves_room_for_others_when_several_jobs_run_at_once() {
    let hosts = [Host::new(), Host::new(), Host::new()];
    let most = RefCell::new(0);
    let job = own_job();
    let items = numbers(12);
    let one = |host: &Host| {
        let (hosts, most, job, items) = (&hosts, &most, &job, &items);
        let host = host.clone();
        async move {
            each_in_turn(
                items,
                |item, _| {
                    started(host.run(*item), || {
                        let under_way = hosts.iter().map(|job| job.log.borrow().under_way).sum();
                        most.replace_with(|most| (*most).max(under_way));
                    })
                },
                job,
                all_beside,
                no_answer,
            )
            .await
            .unwrap();
            assert_eq!(host.log.borrow().finished.len(), 12);
        }
    };
    tokio::join!(one(&hosts[0]), one(&hosts[1]), one(&hosts[2]));
    // One for each job, and two more between them.
    assert_eq!(*most.borrow(), 5);
}

#[tokio::test]
async fn runs_an_item_that_goes_alone_with_nothing_beside_it() {
    let host = Host::new();
    let beside: RefCell<Vec<(usize, usize)>> = RefCell::default();
    let items = numbers(10);
    each_in_turn(
        &items,
        |item, _| {
            started(host.run(*item), || {
                beside
                    .borrow_mut()
                    .push((*item, host.log.borrow().under_way));
            })
        },
        &own_job(),
        |item| *item != 5,
        no_answer,
    )
    .await
    .unwrap();
    let log = host.log.borrow();
    assert_eq!(log.started, numbers(10));
    let beside = beside.borrow();
    assert_eq!(beside.iter().find(|(item, _)| *item == 5), Some(&(5, 1)));
    assert_eq!(beside.iter().find(|(item, _)| *item == 6), Some(&(6, 1)));
    assert_eq!(log.finished.iter().position(|item| *item == 5), Some(5));
    assert_eq!(log.most, 3);
}

#[tokio::test]
async fn finishes_everything_on_a_host_that_manages_one_at_a_time_and_goes_one_by_one_from_then_on()
{
    let host = Host::failing(one_at_a_time);
    each(&numbers(10), &host, &own_job()).await.unwrap();
    assert_eq!(host.sorted_finished(), numbers(10));
    let log = host.log.borrow();
    // Only the first three that were tried beside others are asked for twice.
    assert!(log.started.len() <= 13);
    assert!(log.sizes[6..].iter().all(|size| *size == 1));
}

#[tokio::test]
async fn lets_the_others_finish_after_a_failure_tries_it_once_more_alone_and_starts_nothing_new() {
    let failure = Problem::internal("Permission denied");
    let host = {
        let failure = failure.clone();
        Host::failing(move |item, _, _| (item == 3).then(|| failure.clone()))
    };
    assert_eq!(each(&numbers(10), &host, &own_job()).await, Err(failure));
    let log = host.log.borrow();
    assert_eq!(log.late, [3]);
    assert!(!log.started.contains(&6));
    assert!(log.finished.contains(&4));
    assert_eq!(log.sizes.last(), Some(&1));
}

#[tokio::test]
async fn does_not_try_again_what_failed_with_nothing_beside_it_or_got_no_answer() {
    let alone = Host::failing(|item, _, _| (item == 1).then(|| Problem::internal("no")));
    let error = each(&numbers(3), &alone, &own_job()).await.unwrap_err();
    assert_eq!(error.message, "no");
    assert_eq!(alone.log.borrow().started, [0, 1]);

    let gone = Host::failing(|item, _, _| {
        (item == 3).then(|| Problem::new(0, "Cannot reach the Muxus backend"))
    });
    let error = each(&numbers(9), &gone, &own_job()).await.unwrap_err();
    assert!(error.message.contains("Cannot reach"));
    assert!(gone.log.borrow().late.is_empty());

    let refused = Host::failing(|item, _, _| {
        (item == 3).then(|| Problem::bad_request("refusing to delete that many"))
    });
    let error = each(&numbers(9), &refused, &own_job()).await.unwrap_err();
    assert!(error.message.contains("refusing"));
    assert!(refused.log.borrow().late.is_empty());
}

#[tokio::test]
async fn reports_what_went_wrong_first_when_the_second_try_fails_for_another_reason() {
    fn lost(item: usize, _under_way: usize, attempt: usize) -> Option<Problem> {
        (item == 3).then(|| {
            if attempt == 1 {
                Problem::internal("The session has ended")
            } else {
                Problem::not_found("connection not found")
            }
        })
    }
    let error = each(&numbers(9), &Host::failing(lost), &own_job())
        .await
        .unwrap_err();
    assert_eq!(error.message, "The session has ended");

    let host = Host::failing(lost);
    let mut ahead = ReadAhead::new(numbers(6), |item| host.run(item), &own_job());
    for _ in 0..3 {
        ahead.next().await.unwrap().unwrap();
    }
    let error = ahead.next().await.unwrap().unwrap_err();
    assert_eq!(error.message, "The session has ended");
}

#[tokio::test]
async fn asks_one_question_at_a_time_in_order_and_with_nothing_under_way() {
    let taken = Problem::new(409, "exists");
    let host = {
        let taken = taken.clone();
        Host::failing(move |item, _, _| (item == 3 || item == 4).then(|| taken.clone()))
    };
    let asked: RefCell<Vec<(usize, usize)>> = RefCell::default();
    let open = RefCell::new(0);
    let items = numbers(8);
    each_in_turn(
        &items,
        |item, _| host.run(*item),
        &own_job(),
        all_beside,
        |item, _, error: &Problem| {
            assert_eq!(error, &taken);
            let (host, asked, open) = (&host, &asked, &open);
            async move {
                assert_eq!(open.replace_with(|open| *open + 1), 0);
                asked
                    .borrow_mut()
                    .push((*item, host.log.borrow().under_way));
                let started = host.log.borrow().started.len();
                wait(10).await;
                assert_eq!(host.log.borrow().started.len(), started);
                *open.borrow_mut() -= 1;
                Ok(true)
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(*asked.borrow(), [(3, 0), (4, 0)]);
    assert_eq!(host.log.borrow().started, numbers(8));
}

#[tokio::test]
async fn starts_nothing_after_a_cancel_and_settles_once_what_was_under_way_has() {
    let (cancel, job) = cancellable();
    let host = Host::new();
    let items = numbers(20);
    let result = each_in_turn(
        &items,
        |item, _| {
            if *item == 4 {
                cancel.cancel();
            }
            host.run(*item)
        },
        &job,
        all_beside,
        no_answer,
    )
    .await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some(TRANSFER_CANCELLED)
    );
    let log = host.log.borrow();
    assert_eq!(log.started, [0, 1, 2, 3, 4]);
    assert_eq!(log.under_way, 0);
    assert_eq!(log.finished.len(), 5);
}

#[tokio::test]
async fn starts_nothing_after_a_cancel_while_a_question_is_open() {
    let (cancel, job) = cancellable();
    let host = Host::failing(|item, _, _| (item == 3).then(|| Problem::new(409, "exists")));
    let items = numbers(20);
    let result = each_in_turn(
        &items,
        |item, _| host.run(*item),
        &job,
        all_beside,
        |_, _, _: &Problem| {
            cancel.cancel();
            std::future::ready(Ok(true))
        },
    )
    .await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some(TRANSFER_CANCELLED)
    );
    assert!(host.log.borrow().late.is_empty());
}

#[tokio::test]
async fn gives_its_places_back_after_a_failure_too() {
    let job = own_job();
    let failing = Host::failing(|item, _, _| (item == 4).then(|| Problem::internal("no")));
    let error = each(&numbers(9), &failing, &job).await.unwrap_err();
    assert_eq!(error.message, "no");
    let host = Host::new();
    each(&numbers(9), &host, &job).await.unwrap();
    assert_eq!(host.log.borrow().most, 3);
}

#[tokio::test]
async fn hands_results_out_in_order_while_the_list_grows_and_asks_for_three_at_once() {
    let host = Host::new();
    let mut ahead = ReadAhead::new(
        vec![0],
        |item| {
            let host = &host;
            async move {
                // The first of them takes longest.
                if item == 1 {
                    wait(20).await;
                }
                host.run(item).await?;
                Ok::<_, Problem>(item * 10)
            }
        },
        &own_job(),
    );
    let mut results = Vec::new();
    while let Some(result) = ahead.next().await {
        results.push(result.unwrap());
        if results.len() == 1 {
            for item in 1..7 {
                ahead.push(item);
            }
        }
    }
    assert_eq!(results, [0, 10, 20, 30, 40, 50, 60]);
    let log = host.log.borrow();
    assert_eq!(log.started.len(), 7);
    assert!(log.most > 1);
}

#[tokio::test]
async fn manages_with_a_host_that_lists_one_folder_at_a_time() {
    let host = Host::failing(one_at_a_time);
    let mut ahead = ReadAhead::new(
        numbers(6),
        |item| {
            let host = &host;
            async move {
                host.run(item).await?;
                Ok::<_, Problem>(item)
            }
        },
        &own_job(),
    );
    for item in numbers(6) {
        assert_eq!(ahead.next().await.unwrap().unwrap(), item);
    }
    assert_eq!(host.log.borrow().sizes.last(), Some(&1));
    assert!(ahead.next().await.is_none());
}

#[tokio::test]
async fn reports_a_failure_for_the_item_that_failed_tried_again_alone_and_leaves_no_other_behind() {
    let host =
        Host::failing(|item, _, _| (item > 0).then(|| Problem::internal(format!("no {item}"))));
    let mut ahead = ReadAhead::new(numbers(6), |item| host.run(item), &own_job());
    ahead.next().await.unwrap().unwrap();
    let error = ahead.next().await.unwrap().unwrap_err();
    assert_eq!(error.message, "no 1");
    let log = host.log.borrow();
    assert_eq!(log.under_way, 0);
    assert_eq!(log.started.iter().filter(|item| **item == 1).count(), 2);
}

#[tokio::test]
async fn hands_out_nothing_after_a_cancel() {
    let (cancel, job) = cancellable();
    let host = Host::new();
    let mut ahead = ReadAhead::new(numbers(3), |item| host.run(item), &job);
    ahead.next().await.unwrap().unwrap();
    wait(20).await;
    cancel.cancel();
    let error = ahead.next().await.unwrap().unwrap_err();
    assert_eq!(error.code.as_deref(), Some(TRANSFER_CANCELLED));
}

#[test]
fn adds_the_files_up_never_goes_back_and_never_past_the_end() {
    let seen: Mutex<Vec<MeterProgress>> = Mutex::default();
    let meter = TransferMeter::new(300, |progress| seen.lock().unwrap().push(progress));
    let bytes = |loaded| ByteProgress {
        loaded,
        total: None,
        bytes_per_second: 0.0,
    };
    let first = meter.start("a", 1, Some(100));
    first.progress(bytes(60));
    let second = meter.start("b", 2, Some(100));
    second.preparing();
    second.progress(bytes(50));
    // The first one starts over.
    first.end(0);
    meter.start("a", 1, Some(100)).progress(bytes(0));
    second.finalizing(100);
    second.end(100);
    meter.start("c", 3, Some(100)).progress(bytes(250));
    let completed = meter.completed();
    drop(meter);

    let seen = seen.into_inner().unwrap();
    let shown: Vec<(&str, u64, TransferPhase)> = seen
        .iter()
        .map(|progress| (progress.name.as_str(), progress.loaded, progress.phase))
        .collect();
    assert_eq!(
        shown,
        [
            ("a", 60, TransferPhase::Transferring),
            ("b", 60, TransferPhase::Transferring),
            ("b", 110, TransferPhase::Transferring),
            ("a", 110, TransferPhase::Transferring),
            ("a", 110, TransferPhase::Transferring),
            ("c", 350, TransferPhase::Transferring),
        ]
    );
    assert!(
        seen.iter()
            .all(|progress| Some(progress.loaded) <= progress.total)
    );
    assert_eq!(completed, 100);
}

#[test]
fn keeps_large_files_and_those_of_unknown_size_apart() {
    assert!(goes_beside_others(Some(0)));
    assert!(goes_beside_others(Some(1024 * 1024 - 1)));
    assert!(!goes_beside_others(Some(1024 * 1024)));
    assert!(!goes_beside_others(None));
}

#[test]
fn finds_the_paths_a_file_system_may_take_for_an_earlier_one() {
    let alike = paths_like_earlier_ones([
        "Makefile",
        "src/a.c",
        "makefile",
        "caf\u{e9}",
        "cafe\u{301}",
    ]);
    assert_eq!(
        alike,
        HashSet::from(["makefile".to_string(), "cafe\u{301}".to_string()])
    );
}
