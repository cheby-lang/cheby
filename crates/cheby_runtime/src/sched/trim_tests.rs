//! Tests of the trim of an idle worker (D-2141): the monitor counts a
//! worker as busy when two looks in a row find it running a fiber, and
//! asks a worker that has not been busy for `idle_trim`, and that has run
//! a fiber since it was last asked, to trim itself, at most once per
//! `idle_trim`; the worker empties its block cache and calls the
//! allocator's collect. A heartbeat's worker is asked although it never
//! stays parked that long; a beat that one look finds running does not
//! make its worker busy, and one that two looks in a row find running
//! does; a worker the looks see running is not asked; a request the worker ran a fiber after is
//! dropped; a retiring worker is never asked, nor any worker once a stop or
//! a halt began; and a wake that comes while a worker trims is not lost.
//!
//! The runtimes here trim after a few milliseconds instead of a second, and
//! never rescue a queued fiber from the monitor, so a lost wake hangs the
//! test. Time is asserted only through waits capped at 5 s times
//! `CHEBY_HARNESS_SCALE` (D-872), as the order of the monitor's own look
//! times, and as "nothing happened after a while"; where an outcome depends
//! on the moment of a look, a test hook holds the monitor at that moment.
//! The test of the block cache's contents runs a second time in a child
//! process with poisoning off, from
//! `alloc::tests::the_block_cache_works_without_poisoning`, since this
//! crate's tests poison by default and the cache is then bypassed.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use super::testing::{
    Mailbox, PassHook, Trim, TrimRequest, WorkerHook, hang, root, runtime_stopping, scaled,
    start_root, trimming,
};
use super::timer_tests::sleep;
use super::worker::life;
use super::{Runtime, Shared};
use crate::abi::{self, Word};
use crate::alloc::tests::tuple;
use crate::alloc::{poison_enabled, set_idle_collect};
use crate::ctx::ExecCtx;
use crate::entry::{EntryOutcome, MIN_STACK_SIZE};
use crate::rc;

/// The collects the allocator hook was asked for in this process: each test
/// runs in its own process under nextest, and the child run with poisoning
/// off runs one test.
static COLLECTS: AtomicUsize = AtomicUsize::new(0);

fn count_collect() {
    COLLECTS.fetch_add(1, Ordering::SeqCst);
}

/// How long a test waits for something that should happen soon: 5 s times
/// `CHEBY_HARNESS_SCALE` (D-872).
fn cap() -> Duration {
    scaled(Duration::from_secs(5))
}

/// Waits up to [`cap()`] for `ready`.
fn wait_until(mut ready: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !ready() {
        if start.elapsed() > cap() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

/// The trims of `runtime`'s workers so far.
fn trims(runtime: &Runtime) -> Vec<Trim> {
    runtime.shared.probe.trims()
}

/// The monitor's requests to trim in `runtime` so far.
fn requests(runtime: &Runtime) -> Vec<TrimRequest> {
    runtime.shared.probe.trim_requests()
}

/// The runtime of the fiber `me`.
fn shared_of(me: &ExecCtx) -> &Shared {
    me.sched.runtime().unwrap()
}

/// Makes the monitor look on every pass, with no sleep and no backoff.
fn eager(runtime: &Runtime) {
    runtime
        .shared
        .probe
        .eager_detection
        .store(true, Ordering::SeqCst);
}

/// Allocates and frees `count` small objects on the running fiber, which
/// leaves their blocks in its worker's block cache unless poisoning is on.
fn churn(count: usize) {
    let objects: Vec<Word> = (0..count)
        .map(|_| tuple(&[abi::tag_int(1).unwrap()]))
        .collect();
    for object in objects {
        // SAFETY: the only reference.
        unsafe { rc::drop(object) };
    }
}

/// A worker that ran a fiber and idles empties its block cache and calls
/// the collect hook, once. It is not asked again while it runs nothing,
/// and trims once more after its next fiber. The other worker, which never
/// ran a fiber, is never asked.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn an_idle_worker_empties_its_block_cache_and_collects_once() {
    set_idle_collect(count_collect);
    let runtime = trimming(2, Duration::from_millis(20));
    root(&runtime, |_| {
        churn(64);
        0
    });
    assert!(
        wait_until(|| !trims(&runtime).is_empty()),
        "the worker never trimmed"
    );
    // Several looks of the backed-off monitor: no other request.
    std::thread::sleep(Duration::from_millis(300));
    let first = trims(&runtime);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(requests(&runtime).len(), 1, "{:?}", requests(&runtime));
    let trim = first[0];
    assert_eq!(trim.after, 0, "the block cache was not emptied");
    if poison_enabled() {
        assert_eq!(trim.before, 0, "poisoning bypasses the cache");
    } else {
        assert!(trim.before >= 64, "the cache held {} blocks", trim.before);
    }
    assert_eq!(COLLECTS.load(Ordering::SeqCst), 1);
    // The next fiber makes its worker eligible again, whichever it is.
    root(&runtime, |_| {
        churn(64);
        0
    });
    assert!(
        wait_until(|| trims(&runtime).len() == 2),
        "the worker did not trim after its next fiber"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(trims(&runtime).len(), 2, "{:?}", trims(&runtime));
    assert_eq!(COLLECTS.load(Ordering::SeqCst), 2);
    assert_eq!(runtime.shared.probe.trims_dropped.load(Ordering::SeqCst), 0);
}

/// A heartbeat: a fiber that wakes on a 5 ms timer, does a little work and
/// sleeps again, so its worker never stays parked for the 50 ms of
/// `idle_trim`. The monitor's looks, 10 ms apart while a fiber runs and
/// 100 ms apart while none does, all but never land in one of its short
/// runs, so its worker is asked to trim and trims while the heartbeat goes
/// on. Two requests to one worker are at least `idle_trim` apart, in the
/// monitor's own look times.
fn a_heartbeat_is_trimmed(threads: usize) {
    const IDLE_TRIM: Duration = Duration::from_millis(50);
    let runtime = trimming(threads, IDLE_TRIM);
    let beats = root(&runtime, |me| {
        let start = Instant::now();
        let mut beats: u64 = 0;
        while shared_of(me).probe.trims().len() < 3 && start.elapsed() < cap() {
            sleep(me, Duration::from_millis(5));
            churn(8);
            beats = beats.wrapping_add(1);
        }
        beats
    });
    let trims = trims(&runtime);
    assert!(
        trims.len() >= 3,
        "{} trims in {beats} beats: {trims:?}",
        trims.len()
    );
    let requests = requests(&runtime);
    for worker in 0..threads {
        let times: Vec<Instant> = requests
            .iter()
            .filter(|request| request.worker == worker)
            .map(|request| request.at)
            .collect();
        for pair in times.windows(2) {
            assert!(
                pair[1].saturating_duration_since(pair[0]) >= IDLE_TRIM,
                "worker {worker} was asked twice within {IDLE_TRIM:?}: {requests:?}"
            );
        }
    }
}

#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_heartbeat_is_trimmed_at_one_worker() {
    a_heartbeat_is_trimmed(1);
}

#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_heartbeat_is_trimmed_at_two_workers() {
    a_heartbeat_is_trimmed(2);
}

/// A worker the monitor sees running a fiber at its looks is not asked:
/// with the monitor looking on every pass and `idle_trim` at 10 ms, a
/// fiber that spins for ten times that and then blocks inline in a sleep
/// for as long is running at every look. The other worker never ran a
/// fiber and is not asked either.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_worker_seen_running_is_not_asked() {
    const IDLE_TRIM: Duration = Duration::from_millis(10);
    let runtime = trimming(2, IDLE_TRIM);
    eager(&runtime);
    let asked = root(&runtime, |me| {
        let start = Instant::now();
        while start.elapsed() < IDLE_TRIM * 10 {
            std::hint::spin_loop();
        }
        std::thread::sleep(IDLE_TRIM * 10);
        u64::try_from(shared_of(me).probe.trim_requests().len()).unwrap()
    });
    assert_eq!(asked, 0, "{:?}", requests(&runtime));
}

/// Lets the monitor of a runtime look one pass at a time: the hook at the
/// start of each pass waits for a permit, or for the runtime to stop.
struct Stepper {
    /// Passes the monitor may start.
    permits: AtomicUsize,
    /// Passes that reached the hook.
    entered: AtomicUsize,
}

impl Stepper {
    /// Installs the stepper on `runtime`'s monitor, made to look with no
    /// sleep between passes, and waits until it holds the first pass.
    fn install(runtime: &Runtime) -> Arc<Self> {
        let stepper = Arc::new(Self {
            permits: AtomicUsize::new(0),
            entered: AtomicUsize::new(0),
        });
        let shared: Weak<Shared> = Arc::downgrade(&runtime.shared);
        let hook = Arc::clone(&stepper);
        runtime
            .shared
            .probe
            .set_before_pass(Some(PassHook(Arc::new(move || {
                hook.entered.fetch_add(1, Ordering::SeqCst);
                let start = Instant::now();
                loop {
                    if hook
                        .permits
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |permits| {
                            permits.checked_sub(1)
                        })
                        .is_ok()
                    {
                        return;
                    }
                    let stopping = shared
                        .upgrade()
                        .is_none_or(|shared| runtime_stopping(&shared));
                    if stopping || start.elapsed() > hang() {
                        return;
                    }
                    std::thread::sleep(Duration::from_micros(100));
                }
            }))));
        eager(runtime);
        assert!(
            wait_until(|| stepper.entered.load(Ordering::SeqCst) >= 1),
            "the monitor never started a pass"
        );
        stepper
    }

    /// Lets the monitor make one whole pass, a look at every worker, and
    /// waits until it holds the next one.
    fn look(&self) {
        let entered = self.entered.load(Ordering::SeqCst);
        self.permits.fetch_add(1, Ordering::SeqCst);
        assert!(
            wait_until(|| self.entered.load(Ordering::SeqCst) > entered),
            "the monitor did not finish its pass"
        );
    }
}

/// A beat whose fiber the monitor finds running at `looks` looks in a row,
/// on a one-worker runtime whose monitor looks one pass at a time: the
/// fiber waits for a word, then spins until the host lets it park again.
/// Then the worker idles for `idle_trim` and the monitor looks once more.
/// Returns the looks that found the worker busy and the requests to trim.
fn a_beat_seen_by(looks: usize) -> (Vec<(usize, Instant)>, Vec<TrimRequest>) {
    const IDLE_TRIM: Duration = Duration::from_millis(50);
    let runtime = trimming(1, IDLE_TRIM);
    let stepper = Stepper::install(&runtime);
    let mailbox = Arc::new(Mailbox::default());
    let spin = Arc::new(AtomicBool::new(false));
    let outcome = {
        let mailbox = Arc::clone(&mailbox);
        let spin = Arc::clone(&spin);
        start_root(&runtime, MIN_STACK_SIZE, move |me| {
            while mailbox.receive(me) != 0 {
                churn(8);
                while spin.load(Ordering::SeqCst) {
                    std::hint::spin_loop();
                }
            }
            0
        })
    };
    let worker = runtime.shared.worker(0).unwrap();
    assert!(wait_until(|| mailbox.parked()), "the fiber did not park");
    // A look that finds the worker idle, as the one before a kicked look.
    stepper.look();
    spin.store(true, Ordering::SeqCst);
    mailbox.send(1, false);
    assert!(
        wait_until(|| !worker.running().is_null()),
        "the beat did not run"
    );
    for _ in 0..looks {
        stepper.look();
    }
    spin.store(false, Ordering::SeqCst);
    assert!(wait_until(|| mailbox.parked()), "the beat did not end");
    // Not busy for `idle_trim` at least, whatever the clock did before.
    std::thread::sleep(IDLE_TRIM);
    stepper.look();
    let busy = runtime.shared.probe.busy_looks();
    let requests = requests(&runtime);
    mailbox.send(0, false);
    match outcome.recv_timeout(cap()) {
        Ok(EntryOutcome::Returned(0)) => {}
        other => panic!("the fiber did not return: {other:?}"),
    }
    runtime.shared.probe.set_before_pass(None);
    stepper.permits.store(usize::MAX / 2, Ordering::SeqCst);
    (busy, requests)
}

/// A beat that one look finds running, as the look a waking worker kicks
/// finds a 1 ms beat of a heartbeat, does not make its worker busy: the
/// look after the idle period asks it to trim.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_beat_one_look_finds_running_is_not_busy() {
    let (busy, requests) = a_beat_seen_by(1);
    assert_eq!(busy, [], "one look made the worker busy");
    assert_eq!(requests.len(), 1, "{requests:?}");
}

/// A beat that two looks in a row find running, as the looks 10 ms apart
/// find a 20 ms beat, makes its worker busy at the second look, and the
/// worker is asked no sooner than `idle_trim` after it.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_beat_two_looks_in_a_row_find_running_is_busy() {
    let (busy, requests) = a_beat_seen_by(2);
    assert_eq!(busy.len(), 1, "{busy:?}");
    assert_eq!(busy[0].0, 0);
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(
        requests[0].at.saturating_duration_since(busy[0].1) >= Duration::from_millis(50),
        "asked within idle_trim of the busy look: {busy:?} {requests:?}"
    );
}

/// A request the worker ran a fiber after is dropped: the hook holds the
/// monitor after it decided to ask the idle worker, a second fiber runs on
/// that worker meanwhile, and the request, made with the count read before,
/// is taken and dropped. The next look asks again, with the new count, and
/// that request trims.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_stale_request_does_not_trim() {
    let runtime = trimming(1, Duration::from_millis(20));
    let held = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    {
        let held = Arc::clone(&held);
        let release = Arc::clone(&release);
        runtime
            .shared
            .probe
            .set_before_trim_request(Some(WorkerHook(Arc::new(move |_| {
                if !held.swap(true, Ordering::SeqCst) {
                    let start = Instant::now();
                    while !release.load(Ordering::SeqCst) && start.elapsed() < cap() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            }))));
    }
    root(&runtime, |_| {
        churn(64);
        0
    });
    assert!(
        wait_until(|| held.load(Ordering::SeqCst)),
        "the monitor never asked"
    );
    root(&runtime, |_| {
        churn(64);
        0
    });
    assert!(
        wait_until(|| runtime.shared.idle.is_parked(0)),
        "the worker did not park"
    );
    release.store(true, Ordering::SeqCst);
    let probe = &runtime.shared.probe;
    assert!(
        wait_until(|| probe.trims_dropped.load(Ordering::SeqCst) == 1),
        "the stale request was not dropped: {:?}",
        requests(&runtime)
    );
    assert_eq!(trims(&runtime), [], "a stale request trimmed");
    assert!(
        wait_until(|| trims(&runtime).len() == 1),
        "the worker was not asked again"
    );
    let requests = requests(&runtime);
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_ne!(requests[0].resumes, requests[1].resumes);
    runtime.shared.probe.set_before_trim_request(None);
}

/// A retiring worker is never asked: when the monitor is about to ask
/// worker 1, which ran a fiber, the hook lowers the thread count to 1,
/// which retires it, and the monitor withholds the request. Worker 1 leaves
/// without a request or a trim.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_retiring_worker_is_never_asked() {
    let runtime = trimming(2, Duration::from_millis(20));
    let retired = Arc::new(AtomicBool::new(false));
    {
        let shared: Weak<Shared> = Arc::downgrade(&runtime.shared);
        let retired = Arc::clone(&retired);
        runtime
            .shared
            .probe
            .set_before_trim_request(Some(WorkerHook(Arc::new(move |worker| {
                if worker == 1
                    && !retired.swap(true, Ordering::SeqCst)
                    && let Some(shared) = shared.upgrade()
                {
                    shared.set_thread_count(1);
                }
            }))));
    }
    // Two fibers that spin at once, until both workers have run one.
    let ran = |index| {
        runtime
            .shared
            .worker(index)
            .is_some_and(|w| w.resumes() != 0)
    };
    assert!(
        wait_until(|| {
            let spin = || {
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(20) {
                    std::hint::spin_loop();
                }
                0
            };
            let first = start_root(&runtime, MIN_STACK_SIZE, move |_| spin());
            let second = start_root(&runtime, MIN_STACK_SIZE, move |_| spin());
            for outcome in [first, second] {
                assert!(matches!(
                    outcome.recv_timeout(cap()),
                    Ok(EntryOutcome::Returned(0))
                ));
            }
            ran(0) && ran(1)
        }),
        "worker 1 never ran a fiber"
    );
    assert!(
        wait_until(|| retired.load(Ordering::SeqCst)),
        "the monitor never meant to ask worker 1"
    );
    assert!(
        wait_until(|| runtime
            .shared
            .worker(1)
            .is_some_and(|w| w.life() == life::DEAD)),
        "worker 1 did not retire"
    );
    let probe = &runtime.shared.probe;
    assert!(probe.trims_withheld.load(Ordering::SeqCst) >= 1);
    assert!(
        requests(&runtime).iter().all(|request| request.worker != 1),
        "{:?}",
        requests(&runtime)
    );
    assert!(
        trims(&runtime).iter().all(|trim| trim.worker != 1),
        "{:?}",
        trims(&runtime)
    );
    probe.set_before_trim_request(None);
}

/// Nothing is asked once a stop or a halt began: the hook holds the
/// monitor, about to ask the idle worker, until the host's stop or halt has
/// set its flag, and the monitor withholds the request.
fn nothing_is_asked_once_stopping(halt: bool) {
    let runtime = trimming(1, Duration::from_millis(20));
    let held = Arc::new(AtomicBool::new(false));
    {
        let shared: Weak<Shared> = Arc::downgrade(&runtime.shared);
        let held = Arc::clone(&held);
        runtime
            .shared
            .probe
            .set_before_trim_request(Some(WorkerHook(Arc::new(move |_| {
                if held.swap(true, Ordering::SeqCst) {
                    return;
                }
                let start = Instant::now();
                while shared
                    .upgrade()
                    .is_some_and(|shared| !runtime_stopping(&shared))
                    && start.elapsed() < cap()
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }))));
    }
    root(&runtime, |_| {
        churn(64);
        0
    });
    assert!(
        wait_until(|| held.load(Ordering::SeqCst)),
        "the monitor never meant to ask"
    );
    let shared = Arc::clone(&runtime.shared);
    if halt {
        runtime.halt();
    } else {
        runtime.shutdown();
    }
    assert_eq!(shared.probe.trim_requests(), [], "asked during a stop");
    assert_eq!(shared.probe.trims(), [], "trimmed during a stop");
    assert_eq!(shared.probe.trims_withheld.load(Ordering::SeqCst), 1);
    shared.probe.set_before_trim_request(None);
}

#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn nothing_is_asked_once_a_stop_began() {
    nothing_is_asked_once_stopping(false);
}

#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn nothing_is_asked_once_a_halt_began() {
    nothing_is_asked_once_stopping(true);
}

/// A wake that comes while a worker trims is not lost: the hook at the end
/// of the first trim sends the word the parked fiber waits for, so the
/// worker, still registered as parked, is notified then, and it must run
/// that fiber, with no rescue from the monitor.
fn a_wake_during_a_trim_is_kept(threads: usize) {
    let runtime = trimming(threads, Duration::from_millis(10));
    let mailbox = Arc::new(Mailbox::default());
    let sent = Arc::new(AtomicBool::new(false));
    {
        let mailbox = Arc::clone(&mailbox);
        let sent = Arc::clone(&sent);
        runtime
            .shared
            .probe
            .set_after_trim(Some(PassHook(Arc::new(move || {
                if !sent.swap(true, Ordering::SeqCst) {
                    mailbox.send(7, false);
                }
            }))));
    }
    let outcome = {
        let mailbox = Arc::clone(&mailbox);
        start_root(&runtime, MIN_STACK_SIZE, move |me| mailbox.receive(me))
    };
    match outcome.recv_timeout(cap()) {
        Ok(EntryOutcome::Returned(word)) => assert_eq!(word, 7),
        other => panic!("the wake sent during the trim was lost: {other:?}"),
    }
    assert!(sent.load(Ordering::SeqCst));
    runtime.shared.probe.set_after_trim(None);
}

#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_wake_during_a_trim_is_kept_at_one_worker() {
    a_wake_during_a_trim_is_kept(1);
}

#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_wake_during_a_trim_is_kept_at_four_workers() {
    a_wake_during_a_trim_is_kept(4);
}

/// Wakes that land around a trim, many times over: with the monitor
/// looking on every pass and `idle_trim` at 1 ms, a fiber receives words
/// that the host sends 0 to 3 ms after the fiber parked, so some wakes
/// come before the request, some while the worker trims and some after.
/// Every word arrives, with no rescue from the monitor.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn wakes_around_a_trim_are_never_lost() {
    const ROUNDS: u64 = 200;
    for threads in [1, 2] {
        let runtime = trimming(threads, Duration::from_millis(1));
        eager(&runtime);
        let mailbox = Arc::new(Mailbox::default());
        let outcome = {
            let mailbox = Arc::clone(&mailbox);
            start_root(&runtime, MIN_STACK_SIZE, move |me| {
                (0..ROUNDS).map(|_| mailbox.receive(me)).sum()
            })
        };
        for round in 0..ROUNDS {
            assert!(wait_until(|| mailbox.parked()), "round {round} lost a wake");
            std::thread::sleep(Duration::from_micros(round.wrapping_mul(997) % 3000));
            mailbox.send(1, false);
        }
        match outcome.recv_timeout(cap()) {
            Ok(EntryOutcome::Returned(sum)) => assert_eq!(sum, ROUNDS),
            other => panic!("the fiber did not return: {other:?}"),
        }
        println!(
            "{threads} workers: {} trims, {} dropped requests in {ROUNDS} rounds",
            trims(&runtime).len(),
            runtime.shared.probe.trims_dropped.load(Ordering::SeqCst)
        );
    }
}
