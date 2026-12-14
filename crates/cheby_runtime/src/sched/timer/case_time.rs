//! The clock and the timer heap of one case of a property (D-1836,
//! D-2045): virtual time.
//!
//! - **The clock** is `i128` nanoseconds since the case's origin. It starts
//!   at 0, which the monotonic reading gives as `(0, 0)`
//!   (`instant::from_origin(duration::zero)`) and the wall reading as
//!   2000-01-01T00:00:00Z, 946 684 800 s after the Unix epoch. It moves only
//!   when a timer fires, to that timer's deadline, so a sleep of an hour
//!   costs nothing (D-1836).
//! - **Deadlines** are the clock plus a span of at most 2⁶³ − 1 ns
//!   ([`super::Span`], D-891), summed in `i128` with saturation: the spans
//!   of a case never overflow it. A span of zero or less arms nothing
//!   (D-652), and a span past D-891's cap arms nothing either, so a sleep
//!   that never ends blocks (D-1058).
//! - **Entries** are the runtime's [`TimerEntry`]s with the case's own live
//!   count, so a [`TimerHandle`] cancels a virtual timer at the same call
//!   sites as a real one. They count in no domain (D-857): a virtual timer
//!   is no pending work of the runtime, and never enters its heap.
//! - **Pending** ([`CaseTime::pending`]) is what the case's own rules read
//!   in place of a domain's count. Like that count, it covers a timer from
//!   its arming until its firing has **returned**, so after the wake it
//!   stands for (D-857): the armed entries plus the entries of a
//!   [`Firing`] whose targets have not all run. A pending count that fell
//!   before the wake would let a firing timer look like a deadlock.
//! - **Order**: `(deadline, seq)`, so timers with equal deadlines fire in
//!   the order they were armed (D-682, D-1836). Each entry keeps the
//!   operation that armed it ([`TimerSite`]), which a world line of the
//!   report names (D-2029). Where the timer was armed is not kept: D-2029
//!   writes the place of the decision point instead. Each entry also keeps
//!   the case's real idle total at its arming ([`CaseTime::set_idle`]), so
//!   that D-2031's real wait counts only the idles since the timer was
//!   armed (D-2069).
//! - **Firing** comes in two phases, so that the case can decide under its
//!   own lock and still wake fibers with no lock held (D-2045). The first,
//!   [`CaseTime::take_earliest`], settles every armed timer at the earliest
//!   deadline, in arming order, and moves the clock to that deadline. It
//!   may run under the case lock, so the clock moves only while the case
//!   lock says no fiber of the case can act (D-1836), with one exception:
//!   under `with_timer_races` a decision that chooses the race firing
//!   takes it at a kernel's entry, while the deciding fiber keeps the turn,
//!   or at the pick of a wait, while the turn is reserved, so the clock
//!   moves although a fiber of the case can still act (D-2045). The second,
//!   [`Firing::fire`], calls the targets, and runs with no lock held: a
//!   target wakes a fiber through `Shared::schedule`, which takes the case
//!   lock, or cancels a scope. The tests' `CaseTime::fire_earliest` is the
//!   two in sequence.
//! - **Locks**: the case lock, then the lock of a case's time, then an
//!   entry's own lock. The time lock may also be taken under a channel lock
//!   (a `select` arms its timer under its channels' locks). While it is
//!   held only an entry's lock is taken, by the settle, which is a leaf. A
//!   cancel takes only the entry's lock.
//! - **Clear** ([`CaseTime::clear`]) drops every armed entry unfired at the
//!   case's finish (D-2051); a cleared case's time arms nothing after it.
//!   It does not wait for a [`Firing`] taken before it: that firing's
//!   targets still run when it fires, and [`CaseTime::pending`] counts them
//!   until they have, so the finish can tell when the last has returned.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use super::{
    MAX_SPAN_NANOS, NANOS_PER_SECOND, Span, TimerEntry, TimerHandle, TimerHeap, TimerTarget, state,
};
use crate::sched::WaitOp;

/// The wall reading of a case's origin, 2000-01-01T00:00:00Z, in seconds
/// since the Unix epoch (D-1836).
const ORIGIN_WALL_SECONDS: i64 = 946_684_800;

/// What armed a virtual timer, for the report's world lines (D-2029): the
/// operation, `time::sleep`, also inside `time::sleep_until`,
/// `fiber::timeout` or `selector::select`.
///
/// D-2236: its alignment of 16 keeps the code of the case's
/// `Vec<TimerSite>` apart from that of a vector every program links. The
/// build test of D-2092 reads symbol names, and LLVM merges identical
/// functions when it compiles the runtime: with a 1-byte site, the drop of
/// `Vec<TimerSite>` was merged with that of a vector every program links,
/// kept the case's name, and showed in executables that run no property
/// (CI's macOS build). The alignment stays whatever the site holds, so that the
/// test keeps telling case code apart from common code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(align(16))]
pub(crate) struct TimerSite {
    /// The operation that armed the timer.
    pub(crate) op: WaitOp,
}

/// What one firing fired ([`Firing::fire`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fired {
    /// The deadline they shared, which the case's clock was moved to.
    pub(crate) at: i128,
    /// The sites of the timers that fired, in the order they were armed.
    pub(crate) sites: Vec<TimerSite>,
}

/// The timers that [`CaseTime::take_earliest`] settled, whose targets
/// have not run yet. [`CaseTime::pending`] counts each of them until its
/// target's `fire` has returned. Dropped unfired, it drops the remaining
/// targets unfired, as a clear does, and they stop counting.
#[must_use = "the targets of a firing run only in `Firing::fire`"]
pub(crate) struct Firing {
    /// The deadline the clock was moved to.
    at: i128,
    /// The settled entries, the last armed first, so that `fire` pops
    /// them in arming order and a `Drop` after a panic in a target sees
    /// the ones that did not run.
    due: Vec<(Arc<TimerEntry>, Arc<dyn TimerTarget>, TimerSite)>,
    /// The case's count of settled entries whose target has not returned.
    in_flight: Arc<AtomicUsize>,
}

impl fmt::Debug for Firing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Firing")
            .field("at", &self.at)
            .field("due", &self.due.len())
            .finish_non_exhaustive()
    }
}

impl Firing {
    /// The operations that armed the timers it settled, in the order they
    /// were armed, for the world lines of a race firing (D-2029, D-2068).
    pub(crate) fn ops(&self) -> impl Iterator<Item = WaitOp> + '_ {
        self.due.iter().rev().map(|(_, _, site)| site.op)
    }

    /// Calls each target in arming order, with no lock held: the caller
    /// holds neither the case lock nor any lock a target takes (module
    /// documentation). Each timer stops counting as pending once its
    /// target's `fire` has returned (D-857).
    pub(crate) fn fire(mut self) -> Fired {
        let mut sites = Vec::with_capacity(self.due.len());
        while let Some((entry, target, site)) = self.due.pop() {
            target.fire();
            drop(target);
            entry.done();
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            sites.push(site);
        }
        Fired { at: self.at, sites }
    }
}

impl Drop for Firing {
    fn drop(&mut self) {
        while let Some((entry, target, _)) = self.due.pop() {
            drop(target);
            entry.done();
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// What a case's heap keeps beside an entry: its site, and the case's real
/// idle total when it was armed (D-2031, D-2069).
#[derive(Clone, Copy, Debug)]
struct Armed {
    site: TimerSite,
    idle: Duration,
}

/// The state under a case's time lock.
#[derive(Default)]
struct Inner {
    /// The case's clock, in nanoseconds since its origin; never falls.
    now: i128,
    /// The case's timers, keyed by their deadlines on the clock.
    heap: TimerHeap<i128, Armed>,
    /// The case's real idle total as the case last set it
    /// ([`CaseTime::set_idle`]), which a timer armed now keeps.
    idle: Duration,
    /// Set by [`CaseTime::clear`]: nothing arms after it.
    cleared: bool,
}

/// The clock and the timer heap of one case (module documentation).
#[derive(Default)]
pub(crate) struct CaseTime {
    inner: Mutex<Inner>,
    /// Armed entries of the case: neither cancelled nor settled to fire.
    live: Arc<AtomicUsize>,
    /// Entries settled to fire whose target's `fire` has not returned;
    /// raised under the lock, lowered by [`Firing`].
    in_flight: Arc<AtomicUsize>,
}

impl fmt::Debug for CaseTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaseTime")
            .field("live", &self.live.load(Ordering::Relaxed))
            .field("in_flight", &self.in_flight.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl CaseTime {
    /// Arms a timer that fires `target` when the case's clock reaches the
    /// clock now plus `span`. A span that has elapsed or never ends arms
    /// nothing and gives `None`, as the runtime's arm sites do with
    /// [`super::Deadline::Elapsed`] and [`super::Deadline::Never`] (D-652,
    /// D-891). After [`CaseTime::clear`] the handle never fires and the
    /// target is dropped at once.
    pub(crate) fn arm_after(
        &self,
        span: Span,
        target: Arc<dyn TimerTarget>,
        site: TimerSite,
    ) -> Option<TimerHandle> {
        let nanos = match span {
            Span::Elapsed | Span::Never => return None,
            Span::Nanos(nanos) => nanos,
        };
        debug_assert!(
            (1..=MAX_SPAN_NANOS).contains(&nanos),
            "a span that ends is from 1 ns to the cap (D-891)"
        );
        let mut inner = self.inner.lock();
        if inner.cleared {
            drop(inner);
            // Never armed: the target goes now, with no lock held.
            drop(target);
            return Some(TimerHandle::never(&self.live));
        }
        let entry = TimerEntry::armed(target, &self.live, None);
        let deadline = inner.now.saturating_add(nanos);
        self.live.fetch_add(1, Ordering::SeqCst);
        let armed = Armed {
            site,
            idle: inner.idle,
        };
        inner.heap.push(deadline, Arc::clone(&entry), armed);
        inner
            .heap
            .rebuild_if_mostly_dead(self.live.load(Ordering::SeqCst));
        drop(inner);
        Some(TimerHandle(entry))
    }

    /// Arms a timer that fires `target` at the case's clock now: a deadline
    /// that has passed, for a timed scope whose limit is zero or less
    /// (D-652), which fires at the case's next firing. After
    /// [`CaseTime::clear`] it never fires, as [`CaseTime::arm_after`].
    pub(crate) fn arm_now(&self, target: Arc<dyn TimerTarget>, site: TimerSite) -> TimerHandle {
        let mut inner = self.inner.lock();
        if inner.cleared {
            drop(inner);
            drop(target);
            return TimerHandle::never(&self.live);
        }
        let entry = TimerEntry::armed(target, &self.live, None);
        let deadline = inner.now;
        self.live.fetch_add(1, Ordering::SeqCst);
        let armed = Armed {
            site,
            idle: inner.idle,
        };
        inner.heap.push(deadline, Arc::clone(&entry), armed);
        inner
            .heap
            .rebuild_if_mostly_dead(self.live.load(Ordering::SeqCst));
        drop(inner);
        TimerHandle(entry)
    }

    /// Timers of the case that are pending: armed, or settled by a
    /// [`Firing`] whose target's `fire` has not returned (module
    /// documentation, D-857). Read under the lock, so a timer moving from
    /// armed to firing is never missed.
    pub(crate) fn pending(&self) -> usize {
        let inner = self.inner.lock();
        let pending = self
            .live
            .load(Ordering::SeqCst)
            .saturating_add(self.in_flight.load(Ordering::SeqCst));
        drop(inner);
        pending
    }

    /// The earliest deadline of an armed timer, on the case's clock, or
    /// `None` when no timer is armed (one being fired is not). The case
    /// reads [`CaseTime::earliest_armed`]; the tests read this.
    #[cfg(test)]
    pub(crate) fn earliest(&self) -> Option<i128> {
        let mut inner = self.inner.lock();
        inner.heap.drop_dead_top();
        inner.heap.earliest()
    }

    /// The earliest deadline of an armed timer, on the case's clock,
    /// with the case's real idle total when that timer was armed (D-2031,
    /// D-2069). Of timers with equal deadlines it is the first armed, the
    /// one with the least total.
    pub(crate) fn earliest_armed(&self) -> Option<(i128, Duration)> {
        let mut inner = self.inner.lock();
        inner.heap.drop_dead_top();
        inner
            .heap
            .earliest_with_site()
            .map(|(at, armed)| (at, armed.idle))
    }

    /// Sets the case's real idle total (D-2069), which every timer armed
    /// from now on keeps: the case calls it under its own lock whenever an
    /// idle of the case ends, which happens only while no member acts, so
    /// before any member arms a timer after it.
    pub(crate) fn set_idle(&self, total: Duration) {
        self.inner.lock().idle = total;
    }

    /// The case's clock, in nanoseconds since its origin.
    pub(crate) fn now(&self) -> i128 {
        self.inner.lock().now
    }

    /// The first phase of a firing (module documentation): settles every
    /// armed timer at the earliest deadline, in the order they were armed
    /// (D-1836, D-2045), and moves the clock to that deadline, so a target
    /// that reads the clock reads the new time. A deadline whose entries
    /// were all cancelled meanwhile is skipped: the clock moves only to the
    /// deadline of a timer that fires. `None` when no timer is armed. Safe
    /// under the case lock; the [`Firing`] it returns must be fired after
    /// that lock is released.
    pub(crate) fn take_earliest(&self) -> Option<Firing> {
        let mut inner = self.inner.lock();
        loop {
            inner.heap.drop_dead_top();
            let at = inner.heap.earliest()?;
            let mut due = Vec::new();
            inner.heap.pop_due(at, |entry, armed| {
                if let Some(target) = entry.settle(state::FIRED) {
                    // Under the lock, so `pending` sees the entry either
                    // armed or in flight, never neither.
                    self.in_flight.fetch_add(1, Ordering::SeqCst);
                    due.push((entry, target, armed.site));
                }
            });
            if !due.is_empty() {
                debug_assert!(at >= inner.now, "a case's clock never falls");
                inner.now = inner.now.max(at);
                let live = self.live.load(Ordering::SeqCst);
                inner.heap.rebuild_if_mostly_dead(live);
                drop(inner);
                due.reverse();
                return Some(Firing {
                    at,
                    due,
                    in_flight: Arc::clone(&self.in_flight),
                });
            }
        }
    }

    /// Both phases of a firing in sequence: [`CaseTime::take_earliest`],
    /// then [`Firing::fire`]. The caller holds no lock that a target
    /// takes, the case lock included. The case fires in two phases; the
    /// tests fire both at once.
    #[cfg(test)]
    pub(crate) fn fire_earliest(&self) -> Option<Fired> {
        self.take_earliest().map(Firing::fire)
    }

    /// Drops every armed entry unfired, at the case's finish; their targets
    /// are dropped after the lock is released. Nothing arms after it. A
    /// [`Firing`] taken before it still fires (module documentation).
    pub(crate) fn clear(&self) {
        let entries = {
            let mut inner = self.inner.lock();
            inner.cleared = true;
            inner.heap.drain()
        };
        for entry in entries {
            if let Some(target) = entry.settle(state::CANCELLED) {
                drop(target);
                entry.done();
            }
        }
    }

    /// The monotonic reading of the case's clock: the whole seconds since
    /// the case's origin and the nanoseconds after them (D-1836).
    pub(crate) fn monotonic(&self) -> (i64, i64) {
        reading(self.now(), 0)
    }

    /// The wall reading of the case's clock: the whole seconds since the
    /// Unix epoch and the nanoseconds after them, from 2000-01-01T00:00:00Z
    /// at the origin (D-1836).
    pub(crate) fn wall(&self) -> (i64, i64) {
        reading(self.now(), ORIGIN_WALL_SECONDS)
    }

    /// Whether the time lock is held (for tests: targets run without it).
    #[cfg(test)]
    pub(super) fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }
}

/// `nanos` (never negative) as `(seconds, nanoseconds)` after `offset`
/// seconds, the seconds saturated at `i64::MAX`, as the runtime's readings
/// are.
fn reading(nanos: i128, offset: i64) -> (i64, i64) {
    let nanos = nanos.max(0);
    let (Some(whole), Some(part)) = (
        nanos.checked_div(NANOS_PER_SECOND),
        nanos.checked_rem(NANOS_PER_SECOND),
    ) else {
        return (i64::MAX, 0);
    };
    let seconds = i64::try_from(whole)
        .unwrap_or(i64::MAX)
        .saturating_add(offset);
    (seconds, i64::try_from(part).unwrap_or(0))
}
