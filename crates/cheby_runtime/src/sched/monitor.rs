//! The monitor thread of a runtime, Go's `sysmon` (D-688, architecture
//! §3.6).
//!
//! Every 10 ms it looks at each worker. A worker that has run the same
//! fiber since the previous look (its count of resumed fibers did not
//! change) for 10 ms or more gets a yield request on that fiber
//! ([`reason::YIELD`]), which its next function-entry check turns into a
//! `park(Requeue)`. So a fiber that loops through function entries yields
//! between 10 and 20 ms after it started running, and a fiber inside a
//! long kernel yields when the kernel returns. Only while some other fiber
//! waits in a run queue: a lone running fiber is left alone, since a yield
//! would only move it off its worker's warm caches
//! (D-737; no program can observe the
//! difference). The migration stress mode preempts lone fibers too, so
//! that a long-running fiber moves whenever another worker is idle (D-1320).
//!
//! When it asks a fiber to yield, it also moves the fiber in that worker's
//! runnext slot to the global queue, and wakes a parked worker if nobody
//! searches (D-2653). A worker that runs one fiber for 10 ms may be
//! blocked in a call that the runtime does not know of, a foreign function
//! without `@blocking` or a write to a stalled standard stream, and no
//! thief takes from the slot, so the fiber the running one woke last would
//! wait for the call (D-2618). The slot is the worker's, and the monitor
//! takes from it with the same swap as the worker, so whichever swap comes
//! first owns the fiber, and pushes it under the worker's gate, so that
//! the worker's next look finds it (D-2746). In the migration stress mode
//! it also moves the fibers of the worker's targeted queue, which only
//! that worker reads (D-2747). The move costs nothing when a fiber is
//! sent, woken or resumed, and a ping-pong through the slot keeps it: the
//! yield request breaks such a chain after one quantum anyway (D-688).
//!
//! On every tick it also fires the timers that are due
//! (D-682, D-789): nobody polls while every worker runs
//! a fiber, and D-737 leaves a lone fiber alone, so without this a
//! `timeout` around CPU-bound work at one thread would never fire. A fiber
//! a timer wakes goes to the global queue, which makes the next tick
//! preempt the fiber running on its worker.
//!
//! For the same reason it polls the sockets on every tick (D-984): while a
//! socket is registered and no worker holds the poller, a zero-timeout
//! poll dispatches the ready sockets' events, so a fiber waiting on a
//! socket wakes within about one tick (`PREEMPT_AFTER`) while every worker
//! is busy.
//!
//! When every worker is idle the monitor backs off to 100 ms; a worker that
//! wakes up, or a new root fiber, kicks it back to 10 ms. It also wakes a
//! parked worker when the global queue holds fibers and nobody searches,
//! a safety net for the idle protocol.
//!
//! It also asks idle workers to trim themselves (D-2141). The monitor
//! counts a worker as busy when two looks in a row find it running a
//! fiber. A worker that has not been busy for one second
//! (`Tuning::idle_trim`), and that has run a fiber since it was last asked,
//! is asked to trim itself, at most once a second, if it is live and its
//! runtime does not stop. For each worker the monitor keeps the time of
//! the last look that found it busy, or of the last request, and the
//! worker's resume count when it was last asked. It asks by storing the
//! resume count it read as the request and unparking the worker without
//! taking it out of the parked list, as a retirement does, and then counts
//! the second from that look again. The worker checks the count before it
//! trims (module `worker`), so a request it ran a fiber after is dropped.
//!
//! One look that finds a fiber running is not enough: a worker that starts
//! a fiber while the monitor is backed off kicks it, and the look that
//! follows comes right after the fiber started, so it finds a short fiber
//! running far more often than chance. A heartbeat that wakes every
//! 100 ms and works for 1 ms would then hold its worker's trim off for
//! good, though the worker idles 99% of the time. The look before a kicked
//! one found the worker idle, since the monitor backs off only then, so a
//! kicked look alone never counts. A fiber that runs across two looks, 10
//! ms apart while a fiber runs, does: a spinner, a call blocked inline, a
//! worker kept busy by many short fibers, or a beat of 20 ms. A worker is
//! asked between 1.0 and 1.1 s after the last look that found it busy:
//! the looks come every 100 ms while every worker idles.
//!
//! The monitor reads a worker's running fiber with the worker's `looking`
//! flag set. A worker that clears its running fiber waits while the flag
//! is set before that fiber can be queued, woken or retired, so the
//! monitor never touches a retired control block, whichever worker
//! retires it (I-8).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use super::Shared;
use super::deadlock::{self, Detector};
use super::worker::{WorkerShared, life};
use crate::ctx::{self, ExecCtx, reason};

/// Whether `fiber`, which runs on a worker, is blocked inline in a system
/// call (D-786: marked and `RUNNING`) in a group a teardown marked stuck:
/// it does not count as a running fiber of its domain (D-857 under UQ-12
/// (b)). Read under the worker's gate; the group's lock is the fiber's
/// own, which the fiber, blocked in its call, does not hold.
fn stuck_inline(fiber: &ExecCtx) -> bool {
    fiber.sched.blocking()
        && fiber.sched.state().load(Ordering::SeqCst) == super::fiber::state::RUNNING
        && fiber.conc.group().is_some_and(|group| group.stuck())
}

/// Whether the tests asked the monitor to survey on every pass, with no
/// sleep and no backoff (the probe's `eager_detection`).
#[cfg_attr(
    not(test),
    expect(
        clippy::cfg_not_test,
        reason = "the build without tests has no test probe"
    )
)]
fn eager_detection(shared: &Shared) -> bool {
    #[cfg(test)]
    {
        shared.probe.eager_detection.load(Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        let _ = shared;
        false
    }
}

/// How long a fiber may run before the monitor asks it to yield, and how
/// often the monitor looks while some worker is busy (D-688).
pub(crate) const PREEMPT_AFTER: Duration = Duration::from_millis(10);

/// How often the monitor looks while every worker is idle.
const IDLE_INTERVAL: Duration = Duration::from_millis(100);

/// The monitor's sleep, shared with the workers that wake it.
#[derive(Debug, Default)]
pub(crate) struct MonitorWake {
    lock: Mutex<()>,
    condvar: Condvar,
    /// Whether it sleeps the long, idle interval.
    backed_off: AtomicBool,
    /// Set by the last unparked worker when it parks (D-860): the monitor
    /// surveys for deadlocks at once, skipping the backoff.
    check_now: AtomicBool,
}

impl MonitorWake {
    /// Asks the monitor to look for deadlocks at once (D-860): the last
    /// unparked worker calls it when it parks. One store, then the lock and
    /// a notify, on the idle path only.
    pub(crate) fn check_now(&self) {
        self.check_now.store(true, Ordering::SeqCst);
        let guard = self.lock.lock();
        self.condvar.notify_one();
        drop(guard);
    }

    /// Brings a backed-off monitor back to its short interval. A worker
    /// calls it after it published the fiber it runs.
    pub(crate) fn kick(&self) {
        if self.backed_off.load(Ordering::SeqCst) {
            let guard = self.lock.lock();
            self.backed_off.store(false, Ordering::SeqCst);
            self.condvar.notify_one();
            drop(guard);
        }
    }

    /// Wakes the monitor so that it sees the runtime stopping.
    pub(crate) fn stop(&self) {
        let guard = self.lock.lock();
        self.condvar.notify_one();
        drop(guard);
    }
}

/// What the monitor saw of one worker at its previous look.
#[derive(Clone, Copy, Debug)]
struct Sample {
    resumes: u64,
    since: Instant,
    /// The time of the last look that found the worker busy, the second in
    /// a row to find it running a fiber, or of the last request to trim
    /// (D-2141).
    idle_since: Instant,
    /// The worker's resume count when the monitor last asked it to trim;
    /// at first 0, the count of a worker that has resumed nothing, which
    /// is therefore never asked.
    trimmed_at: u64,
}

impl Sample {
    /// The sample of a worker slot the monitor has not looked at yet, or
    /// whose worker ended.
    const fn new(now: Instant) -> Self {
        Self {
            resumes: u64::MAX,
            since: now,
            idle_since: now,
            trimmed_at: 0,
        }
    }
}

/// Asks worker `index`, which has resumed `resumes` fibers and which has
/// not been busy for `Shared::idle_trim` up to the look at `now`, to trim
/// itself (D-2141),
/// unless it is no longer live or the runtime stops; returns whether it
/// asked. Called with no gate held. The life word and the stop flag are
/// read last, right before the request: a retirement or a stop that comes
/// after them finds the worker still parked, and the worker reads both
/// again before it trims, so only a wake reaches it.
#[cfg_attr(
    not(test),
    expect(unused_variables, reason = "only the tests' probe reads them")
)]
fn ask_to_trim(
    shared: &Shared,
    index: usize,
    worker: &WorkerShared,
    resumes: u64,
    now: Instant,
) -> bool {
    #[cfg(test)]
    shared.probe.before_trim_request(index);
    if worker.life() != life::LIVE || shared.stopping() {
        #[cfg(test)]
        shared.probe.trim_withheld();
        return false;
    }
    worker.ask_to_trim(resumes);
    #[cfg(test)]
    shared.probe.trim_requested(index, resumes, now);
    worker.unpark(shared);
    true
}

/// The monitor's poll (D-984, as D-789 for timers): with every worker
/// running a fiber nobody polls, so on each tick the monitor polls with a
/// zero timeout while a socket is registered and no worker holds the
/// poller; a fiber an event wakes goes to the global queue. If no worker
/// polls after it (one may have found the poller busy meanwhile and parked
/// on its condition variable), a parked one is woken to take the poller,
/// as a retiring worker does (`Worker::leave`). Nothing is polled once a
/// halt starts.
fn poll_sockets(shared: &Shared) {
    if shared.driver.has_sockets()
        && !shared.halting()
        && shared.driver.poll_now()
        && !shared.driver.polling()
        && let Some(index) = shared.idle.any_parked()
        && let Some(worker) = shared.worker(index)
    {
        worker.unpark(shared);
    }
}

/// Whether the monitor fires due timers itself: always, unless the tests
/// asked it not to (the probe's `skip_timers`).
#[cfg_attr(
    not(test),
    expect(
        clippy::cfg_not_test,
        reason = "the build without tests has no test probe"
    )
)]
fn fires_timers(shared: &Shared) -> bool {
    #[cfg(test)]
    {
        !shared.probe.skip_timers.load(Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        let _ = shared;
        true
    }
}

/// D-2653: moves the fiber in `worker`'s runnext slot, and in the migration
/// stress mode the fibers of its targeted queue (D-2747), to the global
/// queue; returns how many it moved, for which the caller then wakes a
/// parked worker if nobody searches. `index` is the worker's, for the
/// tests' probe. The monitor calls it under the worker's gate, with its
/// `looking` flag set, right after it asked the fiber that `worker` has
/// run for [`PREEMPT_AFTER`] or more to yield while another fiber waited.
/// A worker whose fiber switches back meanwhile clears `running` and then
/// waits for the gate before its next look (`wait_for_monitor`), so that
/// look finds what this pushed, and a stop cannot end the worker between
/// the swap and the push (D-2746). The slot is emptied by the swap the
/// worker uses, which only one of the two wins.
#[cfg_attr(
    not(test),
    expect(unused_variables, reason = "only the tests' probe reads it")
)]
fn retake(shared: &Shared, index: usize, worker: &WorkerShared) -> usize {
    #[cfg(test)]
    if shared.probe.no_retake.load(Ordering::SeqCst) {
        return 0;
    }
    let next = worker.take_next();
    let mut moved = usize::from(next.is_some());
    if let Some(fiber) = next {
        shared.injector.push(fiber);
    }
    if shared.stress_migrate {
        for fiber in worker.take_targeted() {
            shared.injector.push(fiber);
            moved = moved.saturating_add(1);
        }
    }
    #[cfg(test)]
    shared.probe.retaken(index, moved);
    moved
}

/// The body of the monitor thread.
pub(super) fn main(shared: &Shared) {
    // One sample per worker slot, grown as slots fill
    // (D-795).
    let mut samples: Vec<Sample> = Vec::new();
    let mut detector = Detector::default();
    // The domains whose fibers run on a worker at this look (D-860).
    let mut busy_domains: Vec<usize> = Vec::new();
    loop {
        {
            let mut guard = shared.monitor.lock.lock();
            if shared.stopping() {
                break;
            }
            let interval = if eager_detection(shared) {
                Duration::ZERO
            } else if shared.monitor.backed_off.load(Ordering::SeqCst) {
                IDLE_INTERVAL
            } else {
                PREEMPT_AFTER
            };
            // A check-now set before the lock was taken is seen here; one
            // set later notifies under the lock, which wakes the wait.
            if !shared.monitor.check_now.load(Ordering::SeqCst) {
                shared.monitor.condvar.wait_for(&mut guard, interval);
            }
        }
        if shared.stopping() {
            break;
        }
        #[cfg(test)]
        shared.probe.before_pass();
        let check_now = shared.monitor.check_now.swap(false, Ordering::SeqCst);
        busy_domains.clear();
        let now = Instant::now();
        // D-789: with every worker running a lone
        // CPU-bound fiber nobody polls, so the monitor fires what is due
        // itself, with no lock held and no Cheby code run. A fiber a timer
        // wakes goes to the global queue, so `fibers_waiting` below sees
        // it and the spinner on its worker is asked to yield (D-737).
        if fires_timers(shared) {
            shared.fire_due(now);
        }
        poll_sockets(shared);
        // D-1073: as a poll holder does after its poll.
        super::signal::run_pending(shared);
        let mut busy = false;
        // In the migration stress mode a lone fiber yields too, so that it
        // moves between workers (D-687).
        let waiting = shared.stress_migrate || shared.fibers_waiting();
        samples.resize(shared.workers.filled(), Sample::new(now));
        for (index, worker) in shared.workers.indexed() {
            let Some(sample) = samples.get_mut(index) else {
                continue;
            };
            // A slot whose worker has ended runs nothing.
            if worker.life() == life::DEAD {
                *sample = Sample::new(now);
                continue;
            }
            // D-2653: the fibers the look moved off the worker, for which
            // a parked worker is woken once the gate is released.
            let mut moved = 0;
            let gate = worker.gate().lock();
            worker.set_looking(true);
            let running = worker.running();
            let resumes = worker.resumes();
            // D-2141: whether this worker is to be asked to trim, once the
            // gate is released.
            let trim = if running.is_null() {
                sample.resumes = u64::MAX;
                resumes != sample.trimmed_at
                    && now.saturating_duration_since(sample.idle_since) >= shared.idle_trim
            } else {
                busy = true;
                // D-2141: busy when the previous look found it running a
                // fiber too (module documentation).
                if sample.resumes != u64::MAX {
                    sample.idle_since = now;
                    #[cfg(test)]
                    shared.probe.seen_busy(index, now);
                }
                // SAFETY: as below: read after `looking` was set, so the
                // fiber is not retired before `looking` is cleared; only
                // its immutable domain and its atomics are read, and its
                // group's flag when it is blocked inline in a system call.
                if let Some(fiber) = unsafe { running.as_ref() }
                    && shared.detect_deadlocks
                    && !stuck_inline(fiber)
                {
                    busy_domains.push(Arc::as_ptr(fiber.domain()).addr());
                }
                if sample.resumes != resumes {
                    sample.resumes = resumes;
                    sample.since = now;
                } else if waiting
                    && now.saturating_duration_since(sample.since) >= PREEMPT_AFTER
                    // SAFETY: the fiber was running when it was read, after
                    // `looking` was set. Its worker clears `running` and
                    // then waits while `looking` is set
                    // (`WorkerShared::wait_for_monitor`) before the fiber
                    // can be queued, woken or retired, so it cannot be
                    // retired, by this worker or another one, before
                    // `looking` is cleared below. Only atomics of the
                    // control block are used.
                    && let Some(fiber) = unsafe { running.as_ref() }
                {
                    #[cfg(test)]
                    shared.probe.before_request(running);
                    ctx::request(fiber, reason::YIELD);
                    sample.since = now;
                    moved = retake(shared, index, worker);
                }
                false
            };
            worker.set_looking(false);
            drop(gate);
            if moved > 0 {
                shared.notify_parked();
            }
            if trim && ask_to_trim(shared, index, worker, resumes, now) {
                sample.trimmed_at = resumes;
                sample.idle_since = now;
            }
        }
        let queued = !shared.injector.is_empty();
        if queued && shared.rescue && shared.idle.num_searching() == 0 {
            shared.notify_parked();
        }
        // D-860: with no worker gate held. A check-now also covers the
        // domains a timer or pool completion settled since.
        deadlock::detect(shared, &mut detector, &busy_domains, check_now, now);
        // While every worker is idle one of them holds the poller and
        // fires timers on time, so pending timers do not keep the monitor
        // at its short interval.
        back_off_unless(shared, busy || queued);
    }
}

/// Brings the monitor to its short interval when `active`, a worker
/// found busy or a fiber queued at this pass, and otherwise backs it off to
/// [`IDLE_INTERVAL`].
fn back_off_unless(shared: &Shared, active: bool) {
    if active {
        shared.monitor.backed_off.store(false, Ordering::SeqCst);
    } else {
        // A worker stores its running fiber and then reads this flag
        // (`kick`), both sequentially consistent: either it sees the
        // flag and kicks, or this re-check sees its fiber.
        shared.monitor.backed_off.store(true, Ordering::SeqCst);
        if shared.workers.iter().any(|w| !w.running().is_null()) {
            shared.monitor.backed_off.store(false, Ordering::SeqCst);
        }
    }
}
