//! The monitor's move of the fiber in a busy worker's runnext slot
//! (D-2653, D-2746, D-2747), D-2618's case: a running fiber wakes another
//! into its worker's runnext slot, which no thief takes, and then blocks
//! that worker in a call the runtime does not know of, as a foreign
//! function without `@blocking` or a write to a stalled standard stream
//! does. The tests block the worker with a spin that runs no entry check
//! and hands nothing off, so the yield the monitor asks for never comes,
//! and only the monitor's move can bring the woken fiber to another worker.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::fiber::state;
use super::testing::{Mailbox, root, scaled, spawn, tuned};
use super::{AfterSwitch, FiberRef, Unlock, park};
use crate::ctx::ExecCtx;

/// How long the blocked worker waits for the woken fiber before it gives
/// up: 10 s times `CHEBY_HARNESS_SCALE` (D-872). The move takes 10 to
/// 20 ms.
fn cap() -> Duration {
    scaled(Duration::from_secs(10))
}

/// Not set: no worker yet.
const NONE: usize = 0;

/// Spins on the running fiber's worker, with no entry check and no
/// hand-off, until `ran_on` is set or `limit` has passed; returns
/// whether it was set.
fn block_until(ran_on: &AtomicUsize, limit: Duration) -> bool {
    let begun = Instant::now();
    while ran_on.load(Ordering::SeqCst) == NONE {
        if begun.elapsed() > limit {
            return false;
        }
        std::hint::spin_loop();
    }
    true
}

/// What the blocking root saw: the worker it blocked, plus one, and the
/// worker the woken fiber ran on, plus one, or [`NONE`] if it gave up.
fn report(blocked: usize, ran_on: usize) -> u64 {
    let blocked = u64::try_from(blocked).unwrap();
    let ran_on = u64::try_from(ran_on).unwrap();
    blocked << 32 | ran_on
}

/// The two halves of [`report`]'s word.
fn read_report(word: u64) -> (usize, usize) {
    (
        usize::try_from(word >> 32).unwrap(),
        usize::try_from(word & 0xffff_ffff).unwrap(),
    )
}

/// Spawns a fiber that waits on `mailbox`, and once woken stores the
/// worker it runs on, plus one, in `ran_on`; then yields until it has
/// parked, and wakes it into this worker's runnext slot, as a send does.
/// Returns this worker's index plus one.
fn wake_into_runnext(me: &ExecCtx, mailbox: &Arc<Mailbox>, ran_on: &Arc<AtomicUsize>) -> usize {
    {
        let (mailbox, ran_on) = (Arc::clone(mailbox), Arc::clone(ran_on));
        spawn(me, false, move |fiber| {
            let _ = mailbox.receive(fiber);
            ran_on.store(fiber.sched.worker().wrapping_add(1), Ordering::SeqCst);
        });
    }
    while !mailbox.parked() {
        park(me, AfterSwitch::Requeue);
    }
    mailbox.send(7, true);
    me.sched.worker().wrapping_add(1)
}

/// D-2618, D-2653, H3.2's done-when: the fiber that a running fiber woke
/// into its worker's runnext slot runs on the other worker while the waker
/// blocks its own, and the monitor's probe saw the move. Before the move
/// it waited for the blocked worker, with the other one idle, and nothing
/// reported it (`limit-runnext` in `docs/models/scheduler`).
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_fiber_in_a_blocked_workers_runnext_slot_runs_on_another_worker() {
    let runtime = tuned(2, false, true);
    let shared = Arc::clone(&runtime.shared);
    let word = root(&runtime, |me| {
        let mailbox = Arc::new(Mailbox::default());
        let ran_on = Arc::new(AtomicUsize::new(NONE));
        let blocked = wake_into_runnext(me, &mailbox, &ran_on);
        block_until(&ran_on, cap());
        report(blocked, ran_on.load(Ordering::SeqCst))
    });
    runtime.shutdown();
    let (blocked, ran_on) = read_report(word);
    assert_ne!(
        ran_on, NONE,
        "the woken fiber waited for the blocked worker"
    );
    assert_ne!(ran_on, blocked, "the woken fiber ran on the blocked worker");
    assert!(shared.probe.retaken.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        shared.probe.retaken_from.load(Ordering::SeqCst),
        blocked,
        "the monitor moved a fiber off another worker"
    );
}

/// The twin of the test above, with the monitor's move turned off
/// (`MonitorProbe::no_retake`): the woken fiber stays in the slot while
/// the worker is blocked, though the other worker is idle, which is
/// D-2618's limit. It shows that the move is what the test above checks.
/// Only a lower bound of time is asserted: the fiber waits the whole
/// block.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn without_the_move_the_fiber_waits_for_the_blocked_worker() {
    let runtime = tuned(2, false, true);
    let shared = Arc::clone(&runtime.shared);
    shared.probe.no_retake.store(true, Ordering::SeqCst);
    let word = root(&runtime, |me| {
        let mailbox = Arc::new(Mailbox::default());
        let ran_on = Arc::new(AtomicUsize::new(NONE));
        let blocked = wake_into_runnext(me, &mailbox, &ran_on);
        // Ten of the monitor's looks.
        let ran = block_until(&ran_on, Duration::from_millis(100));
        let seen = if ran {
            ran_on.load(Ordering::SeqCst)
        } else {
            NONE
        };
        // The fiber runs here once the worker is given back.
        park(me, AfterSwitch::Requeue);
        report(blocked, seen)
    });
    runtime.shutdown();
    let (_, ran_on) = read_report(word);
    assert_eq!(ran_on, NONE, "the fiber left the slot without the move");
    assert_eq!(shared.probe.retaken.load(Ordering::SeqCst), 0);
}

/// A one-fiber wait whose waker places the woken fiber itself.
#[derive(Default)]
struct Parked(parking_lot::Mutex<Option<FiberRef>>);

impl Parked {
    /// Parks `me` until a waker takes it.
    fn wait(&self, me: &ExecCtx) {
        let mut waiter = self.0.lock();
        *waiter = Some(FiberRef::from_ctx(me));
        park(me, AfterSwitch::Park(Some(Unlock::new(waiter))));
    }

    /// The waiting fiber, made runnable and placed in no queue, once it
    /// has finished parking.
    fn take(&self) -> Option<FiberRef> {
        let mut waiter = self.0.lock();
        let fiber = waiter.as_ref()?;
        // SAFETY: a fiber registered here and not taken is not retired.
        let ctx = unsafe { fiber.ctx() };
        ctx.sched
            .state()
            .compare_exchange(
                state::PARKED,
                state::RUNNABLE,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .ok()?;
        waiter.take()
    }
}

/// D-2747, D-2698: in the migration stress mode the monitor also moves the
/// fibers of a busy worker's targeted queue, which only that worker reads.
/// The root sends a parked fiber to its own worker's targeted queue, as
/// the mode sends a fiber to a worker that looked idle just before that
/// worker began to block, and then blocks the worker: the fiber runs on
/// another worker.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_stress_mode_moves_a_blocked_workers_targeted_fibers() {
    let runtime = tuned(2, true, true);
    let shared = Arc::clone(&runtime.shared);
    let word = {
        let shared = Arc::clone(&shared);
        root(&runtime, move |me| {
            let parked = Arc::new(Parked::default());
            let ran_on = Arc::new(AtomicUsize::new(NONE));
            {
                let (parked, ran_on) = (Arc::clone(&parked), Arc::clone(&ran_on));
                spawn(me, false, move |fiber| {
                    parked.wait(fiber);
                    ran_on.store(fiber.sched.worker().wrapping_add(1), Ordering::SeqCst);
                });
            }
            let fiber = loop {
                if let Some(fiber) = parked.take() {
                    break fiber;
                }
                park(me, AfterSwitch::Requeue);
            };
            let here = me.sched.worker();
            shared.push_targeted(here, fiber);
            block_until(&ran_on, cap());
            report(here.wrapping_add(1), ran_on.load(Ordering::SeqCst))
        })
    };
    runtime.shutdown();
    let (blocked, ran_on) = read_report(word);
    assert_ne!(
        ran_on, NONE,
        "the targeted fiber waited for the blocked worker"
    );
    assert_ne!(
        ran_on, blocked,
        "the targeted fiber ran on the blocked worker"
    );
    assert!(shared.probe.retaken.load(Ordering::SeqCst) >= 1);
}
