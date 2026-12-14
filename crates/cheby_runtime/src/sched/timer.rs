//! Timers (D-682, D-652, architecture §2.3): one heap per runtime.
//!
//! - **Spans** cross from std as `(seconds, nanoseconds)` ([`span_nanos`],
//!   D-652): a span of zero or less is [`Span::Elapsed`], and a span longer
//!   than [`MAX_SPAN_NANOS`] is [`Span::Never`], which arms nothing
//!   (D-891). [`deadline_after`] adds a span to `Instant::now()` for this
//!   heap; a case of a property adds it to its own clock (below).
//! - **Entries** are reference counted ([`TimerHandle`]): an entry outlives
//!   the frame that armed it (a `select` woken by a channel returns while
//!   its timer is still in the heap; D-708's frozen fibers leave timers
//!   behind), so it never points into a fiber's stack. Its own state word
//!   moves once, from armed to cancelled or fired, by a compare-and-swap
//!   under the entry's lock: only the winner acts, takes the target out of
//!   the entry and decrements the live count, still under the lock. A
//!   loser takes the lock too, so once any settle returns the live count no
//!   longer counts the entry: a cancel that loses to a firing returns after
//!   the firing lowered it. Cancellation is lazy: a cancelled entry stays
//!   in the heap until it is popped, or until a rebuild drops it when more
//!   than half the heap is dead. So the heap's length is never "timers pending";
//!   [`Shared::timers_pending`] reads the live count.
//! - **Per-domain counts** (D-857, `sched/deadlock.rs`): an entry armed by
//!   a fiber also counts as pending in the fiber's domain, from its arming
//!   until its firing has **returned** (so after the wake it stands for)
//!   or a cancel wins, which the deadlock detector reads.
//! - **Order**: `(deadline, seq)`, so timers with equal deadlines fire in
//!   the order they were armed (D-682).
//! - **The due check** is lock-free: an atomic holds the earliest deadline
//!   in the heap, in nanoseconds since the runtime's epoch.
//! - **Firing** ([`Shared::fire_due`]) pops the due entries under the heap's
//!   lock, releases it, and only then calls each target, with no runtime
//!   lock held: a scope's target runs the cancellation walk, which takes
//!   scope and fiber locks. A timer never fires before its deadline
//!   (D-671): the instant it fires at is never later than `Instant::now()`.
//!   Firing runs no Cheby code (ADR-0029). The poll holder, a worker that
//!   is about to search, and the monitor on every tick fire timers
//!   (D-789).
//! - **Locks**: the heap's lock is a leaf. It may be taken under a channel
//!   lock (a `select` arms its timer under its channels' locks), and
//!   nothing is taken while it is held. An entry's own lock, which guards
//!   its target and the move of its state word, is a leaf too and is never
//!   taken under the heap's lock.
//! - **Stop** (C7): [`Shared::clear_timers`] drops every entry unfired once
//!   every thread is joined, and a stopping runtime arms nothing: its
//!   handles never fire.
//! - **Keys.** The heap ([`TimerHeap`]) is generic over its key: an
//!   `Instant` here, and `i128` nanoseconds since a case's origin in the
//!   heap of a case of a property ([`case_time::CaseTime`], D-1836), whose
//!   entries are the same [`TimerEntry`]s, so a [`TimerHandle`] cancels
//!   either kind at the same call sites. A case's timers never enter this
//!   heap; [`Shared::arm_timer_internal`] is the one arm of this heap that
//!   the runtime makes for a case's own needs.
//!
//! Per-worker heaps wait for measurements (D-731).

use std::cmp::Ordering as CmpOrdering;
use std::collections::BinaryHeap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::Shared;
use super::deadlock::{self, DomainCounts};
use crate::tls;

pub(super) mod case_time;

/// What a timer does when it fires, with no runtime lock held; never runs
/// Cheby code and never blocks. A target of the runtime's heap runs on a
/// worker loop, the poll holder or the monitor; one of a case's heap runs
/// where the case completes a firing ([`case_time::Firing::fire`]).
///
/// The target is dropped where its timer ends: after it fired, in the
/// winning [`TimerHandle::cancel`] (on the canceller's thread, under any
/// lock the canceller holds), by [`Shared::clear_timers`] or
/// [`case_time::CaseTime::clear`], or with a [`case_time::Firing`]
/// dropped unfired. So its `Drop` takes no runtime lock either.
pub(crate) trait TimerTarget: Send + Sync {
    /// Fires the timer: wakes a fiber, cancels a scope.
    fn fire(&self);
}

/// A deadline from std's `(seconds, nanoseconds)` (D-652, D-682).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Deadline {
    /// The span was zero or less: the deadline has passed.
    Elapsed,
    /// The span is longer than [`MAX_SPAN_NANOS`]: the deadline never comes,
    /// and nothing is armed for it (D-891).
    Never,
    /// The span ends at this instant.
    At(Instant),
}

/// The deadline `(seconds, nanoseconds)` after now. `seconds < 0 ||
/// (seconds == 0 && nanoseconds <= 0)` is `Elapsed`; a span longer than
/// [`MAX_SPAN_NANOS`] is `Never`.
pub(crate) fn deadline_after(seconds: i64, nanoseconds: i64) -> Deadline {
    deadline_from(Instant::now(), seconds, nanoseconds)
}

/// The nanoseconds in a second.
const NANOS_PER_SECOND: i128 = 1_000_000_000;

/// The longest span that ends, in nanoseconds: 2⁶³ − 1, about 292 years
/// (D-891). It is the same on every platform, though `Instant`'s own range
/// is not: on Windows even `i64::MAX` seconds from now fits.
const MAX_SPAN_NANOS: i128 = 0x7fff_ffff_ffff_ffff;

/// A span from std's `(seconds, nanoseconds)` before it meets a clock
/// (D-652, D-891): the runtime's heap adds it to `Instant::now()`
/// ([`deadline_after`]), a case's heap to the case's clock
/// ([`case_time::CaseTime::arm_after`], D-1836).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Span {
    /// Zero or less: the deadline has passed (D-652).
    Elapsed,
    /// Longer than [`MAX_SPAN_NANOS`]: the deadline never comes, and
    /// nothing is armed for it (D-891).
    Never,
    /// A span that ends, in nanoseconds: from 1 to [`MAX_SPAN_NANOS`].
    Nanos(i128),
}

/// The span `(seconds, nanoseconds)`. Std passes both parts with the same
/// sign (it truncates toward zero, D-652); a mixed pair is read as the sum
/// of its parts, and a sum of zero or less is elapsed too. A sum longer
/// than [`MAX_SPAN_NANOS`] is [`Span::Never`] (D-891).
pub(crate) fn span_nanos(seconds: i64, nanoseconds: i64) -> Span {
    if seconds < 0 || (seconds == 0 && nanoseconds <= 0) {
        return Span::Elapsed;
    }
    let total = i128::from(seconds)
        .saturating_mul(NANOS_PER_SECOND)
        .saturating_add(i128::from(nanoseconds));
    if total <= 0 {
        Span::Elapsed
    } else if total > MAX_SPAN_NANOS {
        Span::Never
    } else {
        Span::Nanos(total)
    }
}

/// [`deadline_after`] from `now`: [`span_nanos`] added to `now`, and
/// [`Deadline::Never`] past `Instant`'s range too.
fn deadline_from(now: Instant, seconds: i64, nanoseconds: i64) -> Deadline {
    let total = match span_nanos(seconds, nanoseconds) {
        Span::Elapsed => return Deadline::Elapsed,
        Span::Never => return Deadline::Never,
        Span::Nanos(total) => total,
    };
    let (Some(whole), Some(part)) = (
        total.checked_div(NANOS_PER_SECOND),
        total.checked_rem(NANOS_PER_SECOND),
    ) else {
        return Deadline::Never;
    };
    let (Ok(whole), Ok(part)) = (u64::try_from(whole), u32::try_from(part)) else {
        return Deadline::Never;
    };
    match now.checked_add(Duration::new(whole, part)) {
        Some(at) => Deadline::At(at),
        None => Deadline::Never,
    }
}

/// The values of a timer entry's state word.
mod state {
    /// In the heap, waiting for its deadline.
    pub(super) const ARMED: u8 = 0;
    /// Cancelled by its handle, cleared at stop, or never armed.
    pub(super) const CANCELLED: u8 = 1;
    /// Fired.
    pub(super) const FIRED: u8 = 2;
}

/// One armed timer, shared by the heap and the arming code's handles.
struct TimerEntry {
    /// One of [`state`]'s values; leaves `ARMED` once.
    state: AtomicU8,
    /// The target, taken by whoever moves the state out of `ARMED`.
    target: Mutex<Option<Arc<dyn TimerTarget>>>,
    /// The count of armed entries of the heap the entry is in: the
    /// runtime's ([`Timers`]) or a case's ([`case_time::CaseTime`]).
    live: Arc<AtomicUsize>,
    /// The pending counts of the arming fiber's domain (D-857,
    /// `sched/deadlock.rs`), set when the entry is armed by a fiber of the
    /// runtime: its count rises when the entry is armed and falls once,
    /// after the firing has returned ([`Timers::fire_due`]) or when a
    /// cancel or a clear wins.
    domain: Option<Arc<DomainCounts>>,
}

impl TimerEntry {
    /// A new armed entry of the heap whose live count is `live`; the
    /// caller raises the count when it pushes the entry.
    fn armed(
        target: Arc<dyn TimerTarget>,
        live: &Arc<AtomicUsize>,
        domain: Option<Arc<DomainCounts>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: AtomicU8::new(state::ARMED),
            target: Mutex::new(Some(target)),
            live: Arc::clone(live),
            domain,
        })
    }

    /// Moves an armed entry to `to`. The one winner decrements the live
    /// count and gets the target; everyone else gets `None`. The move and
    /// the decrement happen under the entry's lock, which a loser takes
    /// before it reads the state word, so a loser returns only after the
    /// winner's decrement: once any call returns, the live count no longer
    /// counts the entry, and [`Timers::pending`] read after a cancel that
    /// lost to a firing is exact. The winner also lowers the domain's count
    /// ([`TimerEntry::done`]): at once for a cancel or a clear, after the
    /// target's `fire` for a firing.
    fn settle(&self, to: u8) -> Option<Arc<dyn TimerTarget>> {
        let mut target = self.target.lock();
        self.state
            .compare_exchange(state::ARMED, to, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        self.live.fetch_sub(1, Ordering::SeqCst);
        target.take()
    }

    /// The winner of [`TimerEntry::settle`] is done with the entry: its
    /// domain's pending count falls (D-857). For a firing, only after the
    /// target's `fire` has returned, so after the wake it stands for.
    fn done(&self) {
        if let Some(domain) = &self.domain {
            domain.timer_done();
        }
    }

    fn is_armed(&self) -> bool {
        self.state.load(Ordering::SeqCst) == state::ARMED
    }
}

/// An armed timer. Dropping the handle does not cancel it.
#[derive(Clone)]
pub(crate) struct TimerHandle(Arc<TimerEntry>);

impl fmt::Debug for TimerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("TimerHandle")
            .field(&self.0.state.load(Ordering::Relaxed))
            .finish()
    }
}

impl TimerHandle {
    /// A handle that never fires, of the heap whose live count is `live`:
    /// its entry is born cancelled, for a heap that arms nothing (a
    /// stopping runtime, a cleared case).
    fn never(live: &Arc<AtomicUsize>) -> Self {
        Self(Arc::new(TimerEntry {
            state: AtomicU8::new(state::CANCELLED),
            target: Mutex::new(None),
            live: Arc::clone(live),
            domain: None,
        }))
    }

    /// Armed -> Cancelled; false if it already fired or was cancelled. The
    /// winning call drops the entry's reference to its target here.
    pub(crate) fn cancel(&self) -> bool {
        let won = self.0.settle(state::CANCELLED).is_some();
        if won {
            self.0.done();
        }
        won
    }

    /// Whether the timer fired (for tests).
    #[cfg(test)]
    pub(crate) fn fired(&self) -> bool {
        self.0.state.load(Ordering::SeqCst) == state::FIRED
    }
}

/// A heap slot: the entry with its deadline, its arming number and what
/// the heap keeps beside it (`()` in the runtime's heap, the arming site
/// in a case's, [`case_time::TimerSite`]).
struct Slot<K, S> {
    deadline: K,
    seq: u64,
    entry: Arc<TimerEntry>,
    site: S,
}

impl<K: Ord + Copy, S> Slot<K, S> {
    /// The heap is a max-heap: the earliest `(deadline, seq)` is greatest.
    fn key(&self) -> (K, u64) {
        (self.deadline, self.seq)
    }
}

impl<K: Ord + Copy, S> PartialEq for Slot<K, S> {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl<K: Ord + Copy, S> Eq for Slot<K, S> {}

impl<K: Ord + Copy, S> PartialOrd for Slot<K, S> {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl<K: Ord + Copy, S> Ord for Slot<K, S> {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other.key().cmp(&self.key())
    }
}

/// The heap itself, pure logic under its owner's lock (the `miri_timer_*`
/// tests run it alone). The key `K` is an `Instant` in the runtime's heap
/// and `i128` nanoseconds since the case's origin in a case's (D-1836);
/// `S` is kept beside each entry and handed back when the entry pops.
struct TimerHeap<K, S = ()> {
    slots: BinaryHeap<Slot<K, S>>,
    /// The next arming number.
    next_seq: u64,
}

impl<K, S> Default for TimerHeap<K, S> {
    fn default() -> Self {
        Self {
            slots: BinaryHeap::new(),
            next_seq: 0,
        }
    }
}

impl<K: Ord + Copy, S> TimerHeap<K, S> {
    /// Adds an armed entry.
    fn push(&mut self, deadline: K, entry: Arc<TimerEntry>, site: S) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.slots.push(Slot {
            deadline,
            seq,
            entry,
            site,
        });
    }

    /// The deadline at the top, armed or dead.
    fn earliest(&self) -> Option<K> {
        self.slots.peek().map(|slot| slot.deadline)
    }

    /// The deadline at the top, armed or dead, with what was kept beside
    /// its entry.
    fn earliest_with_site(&self) -> Option<(K, &S)> {
        self.slots.peek().map(|slot| (slot.deadline, &slot.site))
    }

    /// Drops the dead slots at the top, so that [`TimerHeap::earliest`] is
    /// the earliest deadline of an armed entry, as a case's clock needs:
    /// it moves only to the deadline of a timer that fires (D-1836).
    fn drop_dead_top(&mut self) {
        while self.slots.peek().is_some_and(|slot| !slot.entry.is_armed()) {
            self.slots.pop();
        }
    }

    /// Pops every slot due at `now` in `(deadline, seq)` order, handing
    /// the armed ones to `due` with what was kept beside them, and dropping
    /// the dead ones (whose targets their winners already took).
    fn pop_due(&mut self, now: K, mut due: impl FnMut(Arc<TimerEntry>, S)) {
        while self.slots.peek().is_some_and(|slot| slot.deadline <= now) {
            if let Some(slot) = self.slots.pop()
                && slot.entry.is_armed()
            {
                due(slot.entry, slot.site);
            }
        }
    }

    /// Drops the dead slots when they are more than half the heap. Returns
    /// whether it rebuilt.
    fn rebuild_if_mostly_dead(&mut self, live: usize) -> bool {
        if self.slots.len() <= live.saturating_mul(2) {
            return false;
        }
        self.slots.retain(|slot| slot.entry.is_armed());
        true
    }

    /// Takes every slot out.
    fn drain(&mut self) -> Vec<Arc<TimerEntry>> {
        self.slots.drain().map(|slot| slot.entry).collect()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.slots.len()
    }
}

/// No timer in the heap, in [`Timers::earliest`].
pub(super) const NO_TIMER: u64 = u64::MAX;

/// A runtime's timers.
pub(super) struct Timers {
    /// The heap; its lock is a leaf (module documentation).
    heap: Mutex<TimerHeap<Instant>>,
    /// Armed entries: neither cancelled nor fired.
    live: Arc<AtomicUsize>,
    /// The deadline at the top of the heap in nanoseconds since `epoch`,
    /// or [`NO_TIMER`]; written under the heap's lock.
    earliest: AtomicU64,
    /// The runtime's epoch for the nanosecond words.
    epoch: Instant,
}

impl fmt::Debug for Timers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Timers")
            .field("live", &self.live.load(Ordering::Relaxed))
            .field("earliest", &self.earliest.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Timers {
    /// No timers; nanosecond words count from `epoch`.
    pub(super) fn new(epoch: Instant) -> Self {
        Self {
            heap: Mutex::new(TimerHeap::default()),
            live: Arc::new(AtomicUsize::new(0)),
            earliest: AtomicU64::new(NO_TIMER),
            epoch,
        }
    }

    /// `at` in nanoseconds since the epoch: 0 before it, and below
    /// [`NO_TIMER`] however late.
    pub(super) fn nanos(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_nanos())
            .unwrap_or(NO_TIMER)
            .min(NO_TIMER.saturating_sub(1))
    }

    /// The instant `nanos` after the epoch, or `None` past `Instant`'s
    /// range.
    pub(super) fn instant(&self, nanos: u64) -> Option<Instant> {
        self.epoch.checked_add(Duration::from_nanos(nanos))
    }

    /// The earliest deadline in the heap, armed or dead, in nanoseconds
    /// since the epoch, or [`NO_TIMER`]. Lock-free.
    pub(super) fn earliest(&self) -> u64 {
        self.earliest.load(Ordering::SeqCst)
    }

    /// Whether some deadline in the heap has passed at `now`. Lock-free.
    pub(super) fn is_due(&self, now: Instant) -> bool {
        let earliest = self.earliest();
        earliest != NO_TIMER && self.nanos(now) >= earliest
    }

    /// Stores the heap's earliest deadline; called under its lock.
    fn publish(&self, heap: &TimerHeap<Instant>) {
        let earliest = heap.earliest().map_or(NO_TIMER, |at| self.nanos(at));
        self.earliest.store(earliest, Ordering::SeqCst);
    }

    /// Arms a timer at `at` unless `stopping` says the runtime stops (read
    /// under the heap's lock, so a timer is either armed before
    /// [`Timers::clear`] takes the heap or never). Returns the handle and,
    /// when armed, the deadline in nanoseconds since the epoch. When it
    /// arms, `domain`'s pending count rises, under the heap's lock (D-857).
    pub(super) fn arm(
        &self,
        at: Instant,
        target: Arc<dyn TimerTarget>,
        domain: Option<Arc<DomainCounts>>,
        stopping: impl FnOnce() -> bool,
    ) -> (TimerHandle, Option<u64>) {
        let entry = TimerEntry::armed(target, &self.live, domain);
        let mut heap = self.heap.lock();
        if stopping() {
            drop(heap);
            // Never armed: the target goes now, with no lock held, and no
            // domain counted it.
            drop(entry);
            return (TimerHandle::never(&self.live), None);
        }
        if let Some(domain) = &entry.domain {
            domain.timer_armed();
        }
        self.live.fetch_add(1, Ordering::SeqCst);
        heap.push(at, Arc::clone(&entry), ());
        heap.rebuild_if_mostly_dead(self.live.load(Ordering::SeqCst));
        self.publish(&heap);
        drop(heap);
        (TimerHandle(entry), Some(self.nanos(at)))
    }

    /// Armed timers.
    pub(super) fn pending(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    /// Fires every timer due at `now`, or at `Instant::now()` if that is
    /// earlier, so that no timer fires before its deadline (D-671). The
    /// due entries are popped under the heap's lock and fired after it is
    /// released, with no lock held. Returns how many fired.
    pub(super) fn fire_due(&self, now: Instant) -> usize {
        let now = now.min(Instant::now());
        if !self.is_due(now) {
            return 0;
        }
        let mut due = Vec::new();
        {
            let mut heap = self.heap.lock();
            heap.pop_due(now, |entry, ()| due.push(entry));
            heap.rebuild_if_mostly_dead(self.live.load(Ordering::SeqCst));
            self.publish(&heap);
        }
        let mut fired = 0_usize;
        for entry in due {
            if let Some(target) = entry.settle(state::FIRED) {
                target.fire();
                // D-857: the domain's count falls only now, after the wake
                // (or the cancellation walk) the firing stands for, never
                // between the settle and the firing (survey-deadlock §2.4).
                entry.done();
                fired = fired.saturating_add(1);
            }
        }
        fired
    }

    /// Drops every entry unfired; their targets are dropped after the
    /// heap's lock is released.
    pub(super) fn clear(&self) {
        let entries = {
            let mut heap = self.heap.lock();
            let entries = heap.drain();
            self.publish(&heap);
            entries
        };
        for entry in entries {
            if let Some(target) = entry.settle(state::CANCELLED) {
                drop(target);
                entry.done();
            }
        }
    }

    /// The heap's length, dead entries included (for tests).
    #[cfg(test)]
    pub(super) fn heap_len(&self) -> usize {
        self.heap.lock().len()
    }
}

impl Shared {
    /// Arms a timer that fires `target` at `at`; after `stopping` it
    /// returns a handle that never fires (C7). A deadline earlier than the
    /// poll holder's wakes the holder, which recomputes its timeout.
    ///
    /// A timer armed by a fiber of this runtime counts as pending in the
    /// fiber's domain until its firing has returned or a cancel wins
    /// (D-857, `sched/deadlock.rs`); one armed off every fiber counts in no
    /// domain.
    ///
    /// A fiber of a controlled case never arms here: its timers go on the
    /// case's heap (`case_hooks::timed`, D-1836), and the runtime's own waits
    /// around a case use [`Shared::arm_timer_internal`] (G3), which a debug
    /// build checks.
    pub(crate) fn arm_timer(&self, at: Instant, target: Arc<dyn TimerTarget>) -> TimerHandle {
        debug_assert!(
            !Self::arming_in_case(),
            "a fiber of a case armed a timer on the runtime's heap (G3)"
        );
        self.arm_on_heap(at, target)
    }

    /// Whether the fiber that runs on this thread has its case word set.
    fn arming_in_case() -> bool {
        // SAFETY: the current fiber's control block lives while it runs on
        // this thread, and the reference ends with this function.
        unsafe { tls::current_fiber().as_ref() }.is_some_and(|me| me.sched.case() != 0)
    }

    /// Arms a timer on this runtime's heap exactly as [`Shared::arm_timer`]
    /// does, for the runtime's own waits around a case of a property: the
    /// fallback of a finish that cannot end (D-2051), the real timer of a
    /// case that waits on the system (D-2031) and the wait for a case's
    /// children at its end. A fiber of a case arms its own timers on
    /// the case's heap ([`case_time::CaseTime`], D-1836), never here; this
    /// arm is the one exception, for the runtime's waits, not the fiber's.
    pub(crate) fn arm_timer_internal(
        &self,
        at: Instant,
        target: Arc<dyn TimerTarget>,
    ) -> TimerHandle {
        self.arm_on_heap(at, target)
    }

    /// [`Shared::arm_timer`] and [`Shared::arm_timer_internal`].
    fn arm_on_heap(&self, at: Instant, target: Arc<dyn TimerTarget>) -> TimerHandle {
        let domain = self.arming_domain();
        let (handle, armed) = self.timers.arm(at, target, domain, || self.stopping());
        if let Some(nanos) = armed {
            self.driver.timer_armed(nanos);
        }
        handle
    }

    /// The pending counts of the domain of the fiber that runs on this
    /// thread, if it is a fiber of this runtime (D-857).
    fn arming_domain(&self) -> Option<Arc<DomainCounts>> {
        // SAFETY: the current fiber's control block lives while it runs on
        // this thread, and the reference ends with this function.
        let me = unsafe { tls::current_fiber().as_ref() }?;
        let runtime = me.sched.runtime()?;
        if !std::ptr::eq(Arc::as_ptr(runtime), self) {
            return None;
        }
        deadlock::counts_of(me)
    }

    /// Live timers (armed, neither cancelled nor fired) in the whole
    /// runtime. Never the heap's length, which counts dead entries. The
    /// deadlock detector reads each domain's count instead (D-857).
    pub(crate) fn timers_pending(&self) -> usize {
        self.timers.pending()
    }

    /// Drops every entry unfired; `Runtime::stop` calls it after joining
    /// every thread (C7).
    pub(crate) fn clear_timers(&self) {
        self.timers.clear();
    }

    /// Fires every timer due at `now`, after releasing the heap lock
    /// (D-789). The monitor calls it on every tick, the
    /// poll holder after each poll, and a worker before it searches; firing
    /// never runs Cheby code. A fiber a target wakes goes to the global
    /// queue (none of these threads runs a fiber), which makes
    /// `fibers_waiting()` true, so the monitor's next tick preempts a lone
    /// CPU-bound fiber (D-737) and `timeout` cancels CPU-bound work at every
    /// thread count (§10.8). Returns how many fired.
    pub(crate) fn fire_due(&self, now: Instant) -> usize {
        // C-4: once a halt has started no timer fires, at any of the three
        // sites; the halt joins every thread that fires, and the entries of
        // frozen fibers stay in the heap, never dereferenced (D-708).
        if self.halting() {
            return 0;
        }
        self.timers.fire_due(now)
    }

    /// [`Shared::fire_due`] now, for a worker's search: with no timer in
    /// the heap it reads one atomic and not the clock. Returns whether any
    /// fired.
    pub(super) fn fire_if_due(&self) -> bool {
        self.timers.earliest() != NO_TIMER && self.fire_due(Instant::now()) > 0
    }
}

#[cfg(test)]
mod tests {

    use super::case_time::{CaseTime, Fired, TimerSite};
    use super::*;
    use crate::sched::WaitOp;

    /// A target that counts its firings.
    #[derive(Default)]
    struct Probe {
        fired: AtomicUsize,
    }

    impl TimerTarget for Probe {
        fn fire(&self) {
            self.fired.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn tagged(tag: u32, order: &Arc<Mutex<Vec<u32>>>) -> Arc<Ordered> {
        Arc::new(Ordered {
            tag,
            order: Arc::clone(order),
        })
    }

    /// A target that appends its tag to a shared list.
    struct Ordered {
        tag: u32,
        order: Arc<Mutex<Vec<u32>>>,
    }

    impl TimerTarget for Ordered {
        fn fire(&self) {
            self.order.lock().push(self.tag);
        }
    }

    fn timers() -> Timers {
        Timers::new(Instant::now())
    }

    fn arm(timers: &Timers, at: Instant, target: Arc<dyn TimerTarget>) -> TimerHandle {
        timers.arm(at, target, None, || false).0
    }

    fn armed_entry(live: &Arc<AtomicUsize>) -> Arc<TimerEntry> {
        live.fetch_add(1, Ordering::SeqCst);
        Arc::new(TimerEntry {
            state: AtomicU8::new(state::ARMED),
            target: Mutex::new(Some(Arc::new(Probe::default()))),
            live: Arc::clone(live),
            domain: None,
        })
    }

    #[test]
    fn timer_spans_of_zero_or_less_have_elapsed() {
        let now = Instant::now();
        for (seconds, nanoseconds) in [(0, 0), (0, -1), (-1, 0), (-1, -999_999_999), (i64::MIN, 0)]
        {
            assert_eq!(
                deadline_from(now, seconds, nanoseconds),
                Deadline::Elapsed,
                "({seconds}, {nanoseconds})"
            );
        }
        // A mixed pair is the sum of its parts.
        assert_eq!(deadline_from(now, 1, -2_000_000_000), Deadline::Elapsed);
        assert_eq!(
            deadline_from(now, 1, -500_000_000),
            Deadline::At(now + Duration::from_millis(500))
        );
    }

    #[test]
    fn timer_positive_spans_end_after_now() {
        let now = Instant::now();
        assert_eq!(
            deadline_from(now, 0, 1),
            Deadline::At(now + Duration::from_nanos(1))
        );
        assert_eq!(
            deadline_from(now, 2, 500_000_000),
            Deadline::At(now + Duration::from_millis(2500))
        );
        // Nanoseconds past a second carry into the seconds.
        assert_eq!(
            deadline_from(now, 0, 1_500_000_000),
            Deadline::At(now + Duration::from_millis(1500))
        );
        assert!(matches!(deadline_after(0, 10_000_000), Deadline::At(at) if at > now));
    }

    /// D-891: the cap is the same on every platform; on Windows, `Instant`
    /// itself holds `i64::MAX` seconds from now.
    #[test]
    fn timer_spans_beyond_the_cap_never_end_and_arm_nothing() {
        let now = Instant::now();
        // The longest span that ends: 2⁶³ − 1 nanoseconds.
        assert_eq!(
            deadline_from(now, 9_223_372_036, 854_775_807),
            Deadline::At(now + Duration::new(9_223_372_036, 854_775_807))
        );
        assert_eq!(
            deadline_from(now, 9_223_372_036, 854_775_808),
            Deadline::Never
        );
        assert_eq!(deadline_from(now, i64::MAX, 999_999_999), Deadline::Never);
        assert_eq!(deadline_from(now, i64::MAX, i64::MAX), Deadline::Never);
        assert_eq!(deadline_after(i64::MAX, 0), Deadline::Never);
        // Nothing to arm: the caller arms only `At`.
        let timers = timers();
        assert_eq!(timers.pending(), 0);
        assert_eq!(timers.earliest(), NO_TIMER);
    }

    #[test]
    fn timer_equal_deadlines_fire_in_arming_order() {
        let timers = timers();
        let order = Arc::new(Mutex::new(Vec::new()));
        let at = Instant::now();
        let later = at + Duration::from_millis(1);
        arm(&timers, later, tagged(9, &order));
        for tag in 0..5 {
            arm(&timers, at, tagged(tag, &order));
        }
        while Instant::now() < later {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(timers.fire_due(later), 6);
        assert_eq!(*order.lock(), vec![0, 1, 2, 3, 4, 9]);
        assert_eq!(timers.pending(), 0);
        assert_eq!(timers.earliest(), NO_TIMER);
    }

    #[test]
    fn timer_never_fires_before_its_deadline() {
        let timers = timers();
        let probe = Arc::new(Probe::default());
        let at = Instant::now() + Duration::from_secs(3600);
        let handle = arm(&timers, at, Arc::<Probe>::clone(&probe));
        // A `now` from the future is capped at the real clock.
        assert_eq!(timers.fire_due(at + Duration::from_secs(1)), 0);
        assert_eq!(probe.fired.load(Ordering::SeqCst), 0);
        assert!(!handle.fired());
        assert_eq!(timers.pending(), 1);
        assert!(!timers.is_due(Instant::now()));
    }

    #[test]
    fn timer_cancel_and_fire_race_with_one_winner() {
        let timers = timers();
        let probe = Arc::new(Probe::default());
        let at = Instant::now();
        let handle = arm(&timers, at, Arc::<Probe>::clone(&probe));
        assert_eq!(Arc::strong_count(&probe), 2);
        assert!(handle.cancel());
        // The winning cancel dropped the target and the live count.
        assert_eq!(Arc::strong_count(&probe), 1);
        assert_eq!(timers.pending(), 0);
        assert!(!handle.cancel());
        assert_eq!(timers.fire_due(at), 0);
        assert_eq!(probe.fired.load(Ordering::SeqCst), 0);
        // A fired timer cannot be cancelled.
        let fired = Arc::new(Probe::default());
        let handle = arm(&timers, at, Arc::<Probe>::clone(&fired));
        assert_eq!(timers.fire_due(at), 1);
        assert!(handle.fired());
        assert!(!handle.cancel());
        assert_eq!(Arc::strong_count(&fired), 1);
    }

    #[test]
    fn timer_cancel_races_firing_from_threads() {
        for _ in 0..200 {
            let timers = Arc::new(timers());
            let probe = Arc::new(Probe::default());
            let at = Instant::now();
            let handle = arm(&timers, at, Arc::<Probe>::clone(&probe));
            let firing = {
                let timers = Arc::clone(&timers);
                std::thread::spawn(move || timers.fire_due(at))
            };
            let cancelled = handle.cancel();
            let fired = firing.join().unwrap();
            assert_eq!(usize::from(cancelled) + fired, 1);
            assert_eq!(probe.fired.load(Ordering::SeqCst), fired);
            assert_eq!(timers.pending(), 0);
            assert_eq!(Arc::strong_count(&probe), 1);
        }
    }

    #[test]
    fn timer_live_count_is_not_the_heap_length() {
        let timers = timers();
        let at = Instant::now() + Duration::from_secs(3600);
        let handles: Vec<_> = (0..4)
            .map(|_| arm(&timers, at, Arc::new(Probe::default())))
            .collect();
        assert!(handles[0].cancel());
        // The cancelled entry stays in the heap until popped or rebuilt.
        assert_eq!(timers.pending(), 3);
        assert_eq!(timers.heap_len(), 4);
    }

    #[test]
    fn timer_heap_is_rebuilt_when_over_half_is_dead() {
        let timers = timers();
        let at = Instant::now() + Duration::from_secs(3600);
        let handles: Vec<_> = (0..10)
            .map(|_| arm(&timers, at, Arc::new(Probe::default())))
            .collect();
        for handle in &handles[..6] {
            assert!(handle.cancel());
        }
        // 6 of 10 dead: the next arm rebuilds, leaving 4 live and the new one.
        arm(&timers, at, Arc::new(Probe::default()));
        assert_eq!(timers.heap_len(), 5);
        assert_eq!(timers.pending(), 5);
        // Exactly half dead is not over half.
        for handle in &handles[6..8] {
            assert!(handle.cancel());
        }
        arm(&timers, at, Arc::new(Probe::default()));
        assert_eq!(timers.heap_len(), 6);
        assert_eq!(timers.pending(), 4);
    }

    #[test]
    fn timer_earliest_deadline_is_published_lock_free() {
        let timers = timers();
        let now = Instant::now();
        assert_eq!(timers.earliest(), NO_TIMER);
        assert!(!timers.is_due(now));
        let late = now + Duration::from_secs(10);
        let soon = now + Duration::from_millis(5);
        arm(&timers, late, Arc::new(Probe::default()));
        assert_eq!(timers.earliest(), timers.nanos(late));
        let handle = arm(&timers, soon, Arc::new(Probe::default()));
        assert_eq!(timers.earliest(), timers.nanos(soon));
        assert!(timers.is_due(soon));
        assert!(!timers.is_due(now));
        // A cancelled top stays until popped: the check is conservative.
        assert!(handle.cancel());
        assert_eq!(timers.earliest(), timers.nanos(soon));
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(timers.fire_due(Instant::now()), 0);
        assert_eq!(timers.earliest(), timers.nanos(late));
    }

    #[test]
    fn timer_targets_fire_after_the_heap_lock_is_released() {
        /// Arms another timer from inside `fire`, which deadlocks if the
        /// heap's lock is held while targets fire.
        struct Rearm {
            timers: Arc<Timers>,
            probe: Arc<Probe>,
        }
        impl TimerTarget for Rearm {
            fn fire(&self) {
                assert!(!self.timers.heap.is_locked());
                arm(
                    &self.timers,
                    Instant::now(),
                    Arc::<Probe>::clone(&self.probe),
                );
            }
        }
        let timers = Arc::new(timers());
        let probe = Arc::new(Probe::default());
        let at = Instant::now();
        arm(
            &timers,
            at,
            Arc::new(Rearm {
                timers: Arc::clone(&timers),
                probe: Arc::clone(&probe),
            }),
        );
        assert_eq!(timers.fire_due(at), 1);
        assert_eq!(timers.fire_due(Instant::now()), 1);
        assert_eq!(probe.fired.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn timer_clear_drops_every_entry_unfired() {
        let timers = timers();
        let probe = Arc::new(Probe::default());
        let at = Instant::now();
        let handles: Vec<_> = (0..3)
            .map(|_| arm(&timers, at, Arc::<Probe>::clone(&probe)))
            .collect();
        timers.clear();
        assert_eq!(timers.pending(), 0);
        assert_eq!(timers.heap_len(), 0);
        assert_eq!(timers.earliest(), NO_TIMER);
        assert_eq!(Arc::strong_count(&probe), 1);
        assert_eq!(timers.fire_due(at), 0);
        assert!(
            handles
                .iter()
                .all(|handle| !handle.fired() && !handle.cancel())
        );
    }

    #[test]
    fn timer_a_stopping_runtime_arms_nothing() {
        let timers = timers();
        let probe = Arc::new(Probe::default());
        let at = Instant::now();
        let (handle, armed) = timers.arm(at, Arc::<Probe>::clone(&probe), None, || true);
        assert_eq!(armed, None);
        assert_eq!(Arc::strong_count(&probe), 1);
        assert_eq!(timers.pending(), 0);
        assert_eq!(timers.fire_due(at), 0);
        assert!(!handle.fired());
        assert!(!handle.cancel());
    }

    // The heap's logic alone: no threads, no clock but `Instant`'s
    // arithmetic, so Miri runs them (architecture §10.4).

    #[test]
    fn miri_timer_heap_pops_due_slots_in_deadline_then_seq_order() {
        let live = Arc::new(AtomicUsize::new(0));
        let mut heap = TimerHeap::default();
        let base = Instant::now();
        let entries: Vec<_> = (0..6).map(|_| armed_entry(&live)).collect();
        let deadlines = [3, 1, 2, 1, 5, 2];
        for (entry, ms) in entries.iter().zip(deadlines) {
            heap.push(base + Duration::from_millis(ms), Arc::clone(entry), ());
        }
        let mut due = Vec::new();
        heap.pop_due(base + Duration::from_millis(2), |entry, ()| due.push(entry));
        let popped: Vec<usize> = due
            .iter()
            .map(|entry| entries.iter().position(|e| Arc::ptr_eq(e, entry)).unwrap())
            .collect();
        assert_eq!(popped, vec![1, 3, 2, 5]);
        assert_eq!(heap.earliest(), Some(base + Duration::from_millis(3)));
        assert_eq!(heap.len(), 2);
    }

    #[test]
    fn miri_timer_heap_drops_dead_slots_when_popped_or_rebuilt() {
        let live = Arc::new(AtomicUsize::new(0));
        let mut heap = TimerHeap::default();
        let base = Instant::now();
        let entries: Vec<_> = (0..4).map(|_| armed_entry(&live)).collect();
        for entry in &entries {
            heap.push(base, Arc::clone(entry), ());
        }
        assert!(entries[0].settle(state::CANCELLED).is_some());
        assert!(entries[0].settle(state::FIRED).is_none());
        assert_eq!(live.load(Ordering::SeqCst), 3);
        assert!(!heap.rebuild_if_mostly_dead(3));
        assert!(entries[1].settle(state::CANCELLED).is_some());
        assert!(entries[2].settle(state::CANCELLED).is_some());
        assert!(heap.rebuild_if_mostly_dead(1));
        assert_eq!(heap.len(), 1);
        let mut due = Vec::new();
        heap.pop_due(base, |entry, ()| due.push(entry));
        assert_eq!(due.len(), 1);
        assert!(Arc::ptr_eq(&due[0], &entries[3]));
        assert_eq!(heap.earliest(), None);
    }

    /// A settle that loses returns only after the winner lowered the live
    /// count, so a cancel that races a firing never finds the entry still
    /// counted once it returns. Here the test is the winner, stopped
    /// between its move and its decrement: it holds the entry's lock with
    /// the state word moved, as `settle` does, and the losing cancel must
    /// wait for it.
    #[test]
    fn timer_a_losing_settle_returns_after_the_live_count_fell() {
        let live = Arc::new(AtomicUsize::new(0));
        let entry = armed_entry(&live);
        let winner = entry.target.lock();
        entry.state.store(state::FIRED, Ordering::SeqCst);
        let (sender, receiver) = std::sync::mpsc::channel();
        let loser = {
            let (entry, live) = (Arc::clone(&entry), Arc::clone(&live));
            std::thread::spawn(move || {
                let won = entry.settle(state::CANCELLED).is_some();
                sender.send((won, live.load(Ordering::SeqCst))).unwrap();
            })
        };
        assert!(
            receiver.recv_timeout(Duration::from_millis(100)).is_err(),
            "the loser returned before the winner's decrement"
        );
        live.fetch_sub(1, Ordering::SeqCst);
        drop(winner);
        assert_eq!(receiver.recv().unwrap(), (false, 0));
        loser.join().unwrap();
    }

    #[test]
    fn miri_timer_heap_seq_breaks_ties_after_a_rebuild() {
        let live = Arc::new(AtomicUsize::new(0));
        let mut heap = TimerHeap::default();
        let at = Instant::now();
        let entries: Vec<_> = (0..5).map(|_| armed_entry(&live)).collect();
        for entry in &entries {
            heap.push(at, Arc::clone(entry), ());
        }
        for entry in &entries[..3] {
            assert!(entry.settle(state::CANCELLED).is_some());
        }
        assert!(heap.rebuild_if_mostly_dead(2));
        let mut due = Vec::new();
        heap.pop_due(at, |entry, ()| due.push(entry));
        assert!(Arc::ptr_eq(&due[0], &entries[3]));
        assert!(Arc::ptr_eq(&due[1], &entries[4]));
    }

    // The spans and the heap with virtual keys, and the clock and heap of
    // one case (`case_time`): no clock, and no threads but in the tests
    // whose names do not start with `miri_`, so Miri runs the rest.

    /// The site of a virtual timer armed by `op`.
    fn site(op: WaitOp) -> TimerSite {
        TimerSite { op }
    }

    /// A case's timer at `nanos` from its clock that fires `target`.
    fn arm_case(
        time: &CaseTime,
        nanos: i128,
        target: Arc<dyn TimerTarget>,
        op: WaitOp,
    ) -> TimerHandle {
        time.arm_after(Span::Nanos(nanos), target, site(op))
            .unwrap()
    }

    /// D-652, D-891: one reading of std's pair for both clocks.
    #[test]
    fn miri_timer_spans_are_read_once_for_both_clocks() {
        for (seconds, nanoseconds) in [(0, 0), (0, -1), (-1, 0), (i64::MIN, 0), (1, -2_000_000_000)]
        {
            assert_eq!(
                span_nanos(seconds, nanoseconds),
                Span::Elapsed,
                "({seconds}, {nanoseconds})"
            );
        }
        assert_eq!(span_nanos(0, 1), Span::Nanos(1));
        assert_eq!(span_nanos(1, -500_000_000), Span::Nanos(500_000_000));
        assert_eq!(span_nanos(0, 1_500_000_000), Span::Nanos(1_500_000_000));
        assert_eq!(
            span_nanos(9_223_372_036, 854_775_807),
            Span::Nanos(MAX_SPAN_NANOS)
        );
        assert_eq!(span_nanos(9_223_372_036, 854_775_808), Span::Never);
        assert_eq!(span_nanos(i64::MAX, i64::MAX), Span::Never);
    }

    /// D-682, D-1836: `i128` keys past `u64`'s range pop in
    /// `(deadline, seq)` order with what was kept beside them, and a dead
    /// top is dropped.
    #[test]
    fn miri_timer_heap_virtual_keys_order_and_ties() {
        let live = Arc::new(AtomicUsize::new(0));
        let mut heap: TimerHeap<i128, u32> = TimerHeap::default();
        let twice = MAX_SPAN_NANOS.saturating_mul(2);
        let past = twice.saturating_add(1);
        let keys = [twice, 5, MAX_SPAN_NANOS, 5, past, 5];
        for (tag, key) in (0_u32..).zip(keys) {
            heap.push(key, armed_entry(&live), tag);
        }
        let mut popped = Vec::new();
        heap.pop_due(twice, |entry, tag| {
            assert!(entry.is_armed());
            popped.push(tag);
        });
        assert_eq!(popped, vec![1, 3, 5, 2, 0]);
        assert_eq!(heap.earliest(), Some(past));
        assert_eq!(heap.len(), 1);
        // A cancelled entry at the top hides the armed one until dropped.
        let dead = armed_entry(&live);
        heap.push(1, Arc::clone(&dead), 9);
        assert!(dead.settle(state::CANCELLED).is_some());
        assert_eq!(heap.earliest(), Some(1));
        heap.drop_dead_top();
        assert_eq!(heap.earliest(), Some(past));
        heap.drop_dead_top();
        assert_eq!(heap.len(), 1);
    }

    /// D-1836: a case's clock starts at its origin, `(0, 0)` on the
    /// monotonic reading and 2000-01-01T00:00:00Z on the wall, with nothing
    /// armed.
    #[test]
    fn miri_timer_case_time_starts_at_the_origin() {
        let time = CaseTime::default();
        assert_eq!(time.now(), 0);
        assert_eq!(time.monotonic(), (0, 0));
        assert_eq!(time.wall(), (946_684_800, 0));
        assert_eq!(time.pending(), 0);
        assert_eq!(time.earliest(), None);
        assert!(time.take_earliest().is_none());
        assert_eq!(time.fire_earliest(), None);
        assert_eq!(time.now(), 0);
    }

    /// D-652, D-891, D-1058: a span of zero or less, or past the cap, arms
    /// nothing, and the target goes at once.
    #[test]
    fn miri_timer_case_time_arms_nothing_for_spans_that_end_now_or_never() {
        let time = CaseTime::default();
        let probe = Arc::new(Probe::default());
        for span in [span_nanos(0, 0), span_nanos(i64::MAX, 0)] {
            let target: Arc<dyn TimerTarget> = Arc::<Probe>::clone(&probe);
            assert!(time.arm_after(span, target, site(WaitOp::Sleep)).is_none());
        }
        assert_eq!(Arc::strong_count(&probe), 1);
        assert_eq!(time.pending(), 0);
        assert_eq!(time.fire_earliest(), None);
    }

    /// D-891, D-1836: two spans of 2⁶³ − 1 ns fired in turn put the clock
    /// at twice that, with no overflow, and the readings follow it.
    #[test]
    fn miri_timer_case_time_sums_spans_past_the_cap() {
        let time = CaseTime::default();
        let longest = span_nanos(9_223_372_036, 854_775_807);
        let twice = MAX_SPAN_NANOS.saturating_mul(2);
        for (fired_at, op) in [(MAX_SPAN_NANOS, WaitOp::Sleep), (twice, WaitOp::Timeout)] {
            let handle = time.arm_after(longest, Arc::new(Probe::default()), site(op));
            assert_eq!(time.earliest(), Some(fired_at));
            assert_eq!(
                time.fire_earliest(),
                Some(Fired {
                    at: fired_at,
                    sites: vec![site(op)],
                })
            );
            assert!(handle.is_some_and(|handle| handle.fired()));
            assert_eq!(time.now(), fired_at);
        }
        assert_eq!(time.monotonic(), (18_446_744_073, 709_551_614));
        assert_eq!(
            time.wall(),
            (18_446_744_073_i64.saturating_add(946_684_800), 709_551_614)
        );
        assert_eq!(time.pending(), 0);
    }

    /// D-682, D-1836, D-2045: one firing fires every timer at the earliest
    /// deadline, in the order they were armed, and moves the clock to it
    /// and no further.
    #[test]
    fn miri_timer_case_time_fires_equal_deadlines_in_arming_order() {
        let time = CaseTime::default();
        let order = Arc::new(Mutex::new(Vec::new()));
        let arms = [
            (9, 7, WaitOp::Sleep),
            (1, 5, WaitOp::Timeout),
            (2, 5, WaitOp::Select),
            (3, 5, WaitOp::Sleep),
            (4, 1, WaitOp::Select),
        ];
        for (tag, nanos, op) in arms {
            arm_case(&time, nanos, tagged(tag, &order), op);
        }
        assert_eq!(time.pending(), 5);
        let first = time.fire_earliest().unwrap();
        assert_eq!(first.at, 1);
        assert_eq!(first.sites, vec![site(WaitOp::Select)]);
        assert_eq!(time.monotonic(), (0, 1));
        let second = time.fire_earliest().unwrap();
        assert_eq!(second.at, 5);
        let ops = [WaitOp::Timeout, WaitOp::Select, WaitOp::Sleep];
        assert_eq!(second.sites, ops.map(site).to_vec());
        assert_eq!(*order.lock(), vec![4, 1, 2, 3]);
        assert_eq!(time.now(), 5);
        assert_eq!(time.pending(), 1);
        // A timer armed now counts from the clock's new reading.
        arm_case(&time, 1, tagged(5, &order), WaitOp::Sleep);
        assert_eq!(time.earliest(), Some(6));
        assert_eq!(time.fire_earliest().map(|fired| fired.at), Some(6));
        assert_eq!(time.fire_earliest().map(|fired| fired.at), Some(7));
        assert_eq!(*order.lock(), vec![4, 1, 2, 3, 5, 9]);
        assert_eq!(time.fire_earliest(), None);
        assert_eq!(time.now(), 7);
    }

    /// D-1836: a cancelled timer is skipped, and the clock moves only to
    /// the deadline of a timer that fires.
    #[test]
    fn miri_timer_case_time_skips_cancelled_entries() {
        let time = CaseTime::default();
        let probe = Arc::new(Probe::default());
        let arm = |nanos, op| {
            let target: Arc<dyn TimerTarget> = Arc::<Probe>::clone(&probe);
            arm_case(&time, nanos, target, op)
        };
        let early = arm(1, WaitOp::Sleep);
        let tied = arm(3, WaitOp::Select);
        let kept = arm(3, WaitOp::Timeout);
        let late = arm(4, WaitOp::Sleep);
        assert!(early.cancel());
        assert!(tied.cancel());
        assert!(!early.cancel());
        assert_eq!(time.pending(), 2);
        assert_eq!(time.earliest(), Some(3));
        assert_eq!(
            time.fire_earliest(),
            Some(Fired {
                at: 3,
                sites: vec![site(WaitOp::Timeout)],
            })
        );
        assert!(kept.fired());
        assert!(!kept.cancel());
        // Every timer cancelled: nothing fires and the clock stays.
        assert!(late.cancel());
        assert_eq!(time.pending(), 0);
        assert_eq!(time.fire_earliest(), None);
        assert_eq!(time.now(), 3);
        assert_eq!(probe.fired.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&probe), 1);
    }

    /// D-2051: a clear drops every armed entry unfired and releases its
    /// target; nothing fires after it, and nothing arms.
    #[test]
    fn miri_timer_case_time_fires_nothing_after_clear() {
        let time = CaseTime::default();
        let probe = Arc::new(Probe::default());
        let handles: Vec<_> = (1..=3)
            .map(|nanos| {
                let target: Arc<dyn TimerTarget> = Arc::<Probe>::clone(&probe);
                arm_case(&time, nanos, target, WaitOp::Timeout)
            })
            .collect();
        assert_eq!(Arc::strong_count(&probe), 4);
        time.clear();
        assert_eq!(time.pending(), 0);
        assert_eq!(time.earliest(), None);
        assert_eq!(time.fire_earliest(), None);
        assert_eq!(Arc::strong_count(&probe), 1);
        assert!(
            handles
                .iter()
                .all(|handle| !handle.fired() && !handle.cancel())
        );
        let target: Arc<dyn TimerTarget> = Arc::<Probe>::clone(&probe);
        let after = arm_case(&time, 1, target, WaitOp::Sleep);
        assert_eq!(Arc::strong_count(&probe), 1);
        assert_eq!(time.pending(), 0);
        assert_eq!(time.fire_earliest(), None);
        assert!(!after.fired());
        assert!(!after.cancel());
        assert_eq!(probe.fired.load(Ordering::SeqCst), 0);
        assert_eq!(time.now(), 0);
    }

    /// D-652, D-1836: a timer armed at the case's clock now, a timed scope's
    /// limit that has passed, fires at the next firing with the clock where
    /// it was, before any later deadline; after a clear it never fires.
    #[test]
    fn miri_timer_case_time_arms_at_its_clock_now() {
        let time = CaseTime::default();
        let order = Arc::new(Mutex::new(Vec::new()));
        let _later = arm_case(&time, 5, tagged(2, &order), WaitOp::Sleep);
        assert!(time.fire_earliest().is_some());
        assert_eq!(time.now(), 5);
        let now = time.arm_now(tagged(1, &order), site(WaitOp::Timeout));
        assert_eq!(time.pending(), 1);
        assert_eq!(time.earliest(), Some(5));
        assert_eq!(
            time.fire_earliest(),
            Some(Fired {
                at: 5,
                sites: vec![site(WaitOp::Timeout)],
            })
        );
        assert!(now.fired());
        assert_eq!(time.now(), 5, "the clock stays where it was");
        assert_eq!(*order.lock(), [2, 1]);
        time.clear();
        let after = time.arm_now(tagged(3, &order), site(WaitOp::Timeout));
        assert_eq!((time.pending(), time.fire_earliest()), (0, None));
        assert!(!after.fired());
    }

    /// The targets of a case's timers fire after its lock is released, and
    /// read the clock already moved: a target that reads the clock and arms
    /// again would deadlock under the lock, so the target checks the lock
    /// first and fails instead.
    #[test]
    fn miri_timer_case_time_targets_fire_after_its_lock_is_released() {
        struct Rearm {
            time: Arc<CaseTime>,
            seen: Mutex<Vec<i128>>,
            probe: Arc<Probe>,
        }
        impl TimerTarget for Rearm {
            fn fire(&self) {
                assert!(!self.time.is_locked());
                self.seen.lock().push(self.time.now());
                let target: Arc<dyn TimerTarget> = Arc::<Probe>::clone(&self.probe);
                let again = self
                    .time
                    .arm_after(Span::Nanos(2), target, site(WaitOp::Sleep));
                assert!(again.is_some());
            }
        }
        let time = Arc::new(CaseTime::default());
        let probe = Arc::new(Probe::default());
        let rearm = Arc::new(Rearm {
            time: Arc::clone(&time),
            seen: Mutex::new(Vec::new()),
            probe: Arc::clone(&probe),
        });
        let target: Arc<dyn TimerTarget> = Arc::<Rearm>::clone(&rearm);
        arm_case(&time, 3, target, WaitOp::Sleep);
        assert_eq!(time.fire_earliest().map(|fired| fired.at), Some(3));
        assert_eq!(*rearm.seen.lock(), vec![3]);
        assert_eq!(time.earliest(), Some(5));
        assert_eq!(time.fire_earliest().map(|fired| fired.at), Some(5));
        assert_eq!(probe.fired.load(Ordering::SeqCst), 1);
        assert_eq!(time.pending(), 0);
    }

    /// A target of a case that records the case's pending count when it
    /// fires.
    struct SeesPending {
        time: Arc<CaseTime>,
        seen: Arc<Mutex<Vec<usize>>>,
    }

    impl TimerTarget for SeesPending {
        fn fire(&self) {
            self.seen.lock().push(self.time.pending());
        }
    }

    /// Arms `count` timers at `nanos` on `time` whose targets record the
    /// pending count into the list returned.
    fn arm_seeing_pending(
        time: &Arc<CaseTime>,
        nanos: i128,
        count: usize,
    ) -> Arc<Mutex<Vec<usize>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..count {
            let target = Arc::new(SeesPending {
                time: Arc::clone(time),
                seen: Arc::clone(&seen),
            });
            arm_case(time, nanos, target, WaitOp::Sleep);
        }
        seen
    }

    /// D-857, D-1836, D-2045: the first phase settles the timers and moves
    /// the clock; they stay pending, though no longer armed, until each
    /// target's `fire` has returned, so a firing never looks like a
    /// deadlock. A clear between the phases leaves them to fire, and a
    /// firing dropped unfired stops counting.
    #[test]
    fn miri_timer_case_time_counts_a_firing_as_pending_until_it_returns() {
        let time = Arc::new(CaseTime::default());
        let seen = arm_seeing_pending(&time, 2, 2);
        let late = {
            let target: Arc<dyn TimerTarget> = Arc::new(Probe::default());
            arm_case(&time, 9, target, WaitOp::Timeout)
        };
        let firing = time.take_earliest().unwrap();
        assert_eq!(time.now(), 2);
        assert_eq!(time.earliest(), Some(9));
        assert_eq!(time.pending(), 3);
        // A clear between the phases drops the armed timer, not the firing.
        time.clear();
        assert!(!late.fired() && !late.cancel());
        assert_eq!(time.pending(), 2);
        assert_eq!(time.earliest(), None);
        let fired = firing.fire();
        assert_eq!(fired.at, 2);
        assert_eq!(fired.sites.len(), 2);
        assert_eq!(*seen.lock(), vec![2, 1]);
        assert_eq!(time.pending(), 0);
        // A firing dropped unfired drops its targets and stops counting.
        let time = Arc::new(CaseTime::default());
        let seen = arm_seeing_pending(&time, 1, 2);
        let firing = time.take_earliest().unwrap();
        assert_eq!(time.pending(), 2);
        drop(firing);
        assert_eq!(time.pending(), 0);
        assert!(seen.lock().is_empty());
        assert_eq!(time.now(), 1);
    }

    /// D-857, D-2045: while a firing's first target runs on another thread,
    /// both timers of that deadline are still pending and none is armed,
    /// and the time lock is free; the count falls only as each target
    /// returns.
    #[test]
    fn timer_case_time_counts_a_firing_on_another_thread_until_its_last_target_returns() {
        /// Tells the test it runs, then waits for its leave.
        struct Gate {
            running: std::sync::mpsc::Sender<()>,
            leave: Mutex<std::sync::mpsc::Receiver<()>>,
        }
        impl TimerTarget for Gate {
            fn fire(&self) {
                self.running.send(()).unwrap();
                let bound = crate::sched::testing::scaled(Duration::from_secs(5));
                self.leave.lock().recv_timeout(bound).unwrap();
            }
        }
        let bound = crate::sched::testing::scaled(Duration::from_secs(5));
        for _ in 0..20 {
            let time = Arc::new(CaseTime::default());
            let (running, ran) = std::sync::mpsc::channel();
            let (leave, left) = std::sync::mpsc::channel();
            let gate = Arc::new(Gate {
                running,
                leave: Mutex::new(left),
            });
            arm_case(&time, 4, gate, WaitOp::Sleep);
            let seen = arm_seeing_pending(&time, 4, 1);
            let firing = {
                let time = Arc::clone(&time);
                std::thread::spawn(move || time.fire_earliest())
            };
            ran.recv_timeout(bound).unwrap();
            assert!(!time.is_locked());
            assert_eq!(time.pending(), 2);
            assert_eq!(time.earliest(), None);
            assert_eq!(time.now(), 4);
            leave.send(()).unwrap();
            let fired = firing.join().unwrap().unwrap();
            assert_eq!(fired.at, 4);
            assert_eq!(*seen.lock(), vec![1]);
            assert_eq!(time.pending(), 0);
        }
    }

    /// D-1836: cancels racing a firing on another thread leave every timer
    /// either fired or cancelled, once, and the clock at the deadline of a
    /// timer that fired, or at its origin when none did.
    #[test]
    fn timer_case_time_cancels_race_firing_from_threads() {
        let deadlines = [1_i128, 2, 2, 3];
        for _ in 0..200 {
            let time = Arc::new(CaseTime::default());
            let probe = Arc::new(Probe::default());
            let handles: Vec<_> = deadlines
                .iter()
                .map(|&nanos| {
                    let target: Arc<dyn TimerTarget> = Arc::<Probe>::clone(&probe);
                    arm_case(&time, nanos, target, WaitOp::Sleep)
                })
                .collect();
            let firing = {
                let time = Arc::clone(&time);
                std::thread::spawn(move || {
                    let mut fired = Vec::new();
                    while let Some(firing) = time.fire_earliest() {
                        fired.push(firing);
                    }
                    fired
                })
            };
            let cancelled: Vec<bool> = handles.iter().map(TimerHandle::cancel).collect();
            let firings = firing.join().unwrap();
            let cancels = cancelled.iter().filter(|&&won| won).count();
            let timers_fired: usize = firings.iter().map(|firing| firing.sites.len()).sum();
            assert_eq!(cancels.saturating_add(timers_fired), deadlines.len());
            assert_eq!(probe.fired.load(Ordering::SeqCst), timers_fired);
            assert!(
                handles
                    .iter()
                    .zip(&cancelled)
                    .all(|(handle, &won)| handle.fired() != won)
            );
            let last_fired = deadlines
                .iter()
                .zip(&handles)
                .filter(|(_, handle)| handle.fired())
                .map(|(&nanos, _)| nanos)
                .max()
                .unwrap_or(0);
            assert_eq!(time.now(), last_fired);
            assert_eq!(firings.last().map_or(0, |firing| firing.at), last_fired);
            assert_eq!(time.pending(), 0);
            assert_eq!(Arc::strong_count(&probe), 1);
        }
    }
}
