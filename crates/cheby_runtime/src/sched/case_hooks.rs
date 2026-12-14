//! The one way into the code of controlled cases from the rest of the
//! runtime (D-2092): a table of functions, [`CaseHooks`], that
//! `CaseSched::begin` installs, and so `sys_case_begin`, and the entries
//! below, which call through it. The scheduler's paths, the kernels of
//! other modules and the run's hooks in `crate::property` reach the case
//! object, its decisions and turns, its time, its endings, deadlock and
//! finish (`sched/case.rs`, `sched/timer/case_time.rs`) only here, so the
//! linker leaves that code out of an executable that never opens a case,
//! one that does not use `std::property`. The simulated network
//! (`sched/case/net.rs`, D-2222) is reached through the entries
//! `net_listen` and `net_connect`, and also through the trait objects they
//! return ([`CaseListener`], [`CaseConnection`]), which the kernels of
//! `std::net` call: their vtables only case code builds.
//!
//! - **Outside a case** every entry costs what it did: one relaxed load of
//!   the fiber's case word (D-2038), or the test of an `Option` that holds
//!   no case object. The table is read only inside a case.
//! - **Inside a case** an entry adds one acquire load of the table and one
//!   indirect call. Most entries also clone the fiber's case object
//!   (`FiberSched::case_ref`) and drop the clone, which goes through the
//!   table too, so they pay two loads and two indirect calls, besides the
//!   count's increment and decrement.
//! - **The table is there when it is read.** It is read only by code that
//!   holds a case object ([`CaseRef`]) or runs on a fiber whose case word
//!   is set, and a case object exists only once `CaseSched::begin` has
//!   installed the table ([`install`]); a word is set only from an object.
//! - **The handles of a case object** ([`CaseRef`], [`WeakCase`]) drop
//!   through the table too, so the control block of a fiber, the slot of a
//!   property and a scope, which may hold one, link no code of the case's
//!   drop.
//! - **The case code calls back directly.** Code that `sched/case.rs` calls,
//!   such as the scheduler's placement or `property`'s accessors, stays a
//!   direct call.
//!
//! The marks of a member's waits ([`InTurnWait`], [`ExternalWait`],
//! [`SwitchSite`]) and what the first phase of a park leaves for its last
//! ([`Parking`]) live here for the same reason: their holders outside the
//! case code drop them.

use std::fmt;
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Weak};

use super::case::{BodyEnd, CaseSched, Order, WorldEnd};
use super::timer::{TimerHandle, TimerTarget};
use super::{FiberRef, Shared, WaitOp};
use crate::ctx::ExecCtx;
use crate::fiber_ops::scope::ScopeName;
use crate::net::{CaseConnection, CaseListener, NetError, Worked};
use crate::panic::{PanicReport, fatal};
use crate::property::Uncontrolled;

/// [`CaseHooks::arm_after`]: a case, a span in seconds and nanoseconds, the
/// target and the operation that arms it.
type ArmAfter = fn(&CaseSched, i64, i64, Arc<dyn TimerTarget>, WaitOp) -> Option<TimerHandle>;

/// [`CaseHooks::arm_nanos`]: a case, a span in nanoseconds, the target and
/// the operation that arms it.
type ArmNanos = fn(&CaseSched, i128, Arc<dyn TimerTarget>, WaitOp) -> Option<TimerHandle>;

/// [`CaseHooks::net_listen`]: the running fiber, its case, the host and
/// the port.
type NetListen = fn(&ExecCtx, &CaseRef, &str, i64) -> Result<Box<dyn CaseListener>, NetError>;

/// [`CaseHooks::net_connect`]: the running fiber, its case, the host and
/// the port.
type NetConnect = fn(&ExecCtx, &CaseRef, &str, i64) -> Worked<Box<dyn CaseConnection>>;

/// The functions of the case code that the rest of the runtime calls
/// (D-2092), one table, `sched::case::HOOKS`. Each entry's documentation
/// is that of the entry below that calls it.
#[derive(Debug)]
pub(crate) struct CaseHooks {
    /// Drops a case object's reference ([`CaseRef`]'s drop).
    pub(super) release: fn(Arc<CaseSched>),
    /// Drops a weak reference ([`WeakCase`]'s drop).
    pub(super) release_weak: fn(Weak<CaseSched>),
    /// [`held_by_case`].
    pub(super) held_by_case: fn(FiberRef, &CaseRef) -> bool,
    /// [`handed_over`].
    pub(super) handed_over: fn(&Shared, FiberRef, &CaseRef, u32, usize) -> bool,
    /// [`parking`].
    pub(super) parking: fn(FiberRef, CaseRef) -> Option<Parking>,
    /// [`parked`].
    pub(super) parked: fn(&Shared, Parking, usize),
    /// [`retiring`].
    pub(super) retiring: fn(&Shared, FiberRef, &CaseRef, usize),
    /// [`InTurnWait::begin`].
    pub(super) in_turn_begin: fn(&ExecCtx, CaseRef) -> Option<InTurnWait>,
    /// [`InTurnWait`]'s drop.
    pub(super) in_turn_end: fn(&InTurnWait),
    /// [`CaseRef::external_wait_began`].
    pub(super) external_wait_began: fn(&CaseSched),
    /// [`CaseRef::external_wait_ended`].
    pub(super) external_wait_ended: fn(&CaseSched),
    /// [`SwitchSite::begin`].
    pub(super) switch_site_begin: fn(&ExecCtx, CaseRef) -> Option<SwitchSite>,
    /// [`SwitchSite`]'s drop.
    pub(super) switch_site_end: fn(&SwitchSite),
    /// [`decide_here`] and [`decide_yield`].
    pub(super) decide: fn(&ExecCtx, CaseRef, &'static str, Order) -> bool,
    /// [`decide_arm`].
    pub(super) decide_arm: fn(&ExecCtx, &CaseRef, &[usize], usize) -> usize,
    /// [`detached_panicked`].
    pub(super) detached_panicked: fn(&ExecCtx, &CaseRef, &PanicReport) -> bool,
    /// [`name_scope`].
    pub(super) name_scope: fn(&ExecCtx, &CaseRef, &'static str, Option<String>, bool),
    /// [`join`].
    pub(super) join: fn(&ExecCtx, &CaseRef, FiberRef) -> Option<u32>,
    /// [`member_released`].
    pub(super) member_released: fn(&ExecCtx, &CaseRef),
    /// [`closing`].
    pub(super) closing: fn(&ExecCtx, &CaseRef),
    /// [`CaseRef::arm_after`].
    pub(super) arm_after: ArmAfter,
    /// [`CaseRef::arm_nanos`].
    pub(super) arm_nanos: ArmNanos,
    /// [`CaseRef::arm_now`].
    pub(super) arm_now: fn(&CaseSched, Arc<dyn TimerTarget>, WaitOp) -> TimerHandle,
    /// [`CaseRef::wall`].
    pub(super) wall: fn(&CaseSched) -> (i64, i64),
    /// [`CaseRef::monotonic`].
    pub(super) monotonic: fn(&CaseSched) -> (i64, i64),
    /// [`CaseRef::cancel_detached`].
    pub(super) cancel_detached: fn(&CaseSched),
    /// [`CaseRef::end_by_exit`].
    pub(super) end_by_exit: fn(&CaseSched, i64) -> bool,
    /// [`CaseRef::end_uncontrolled`].
    pub(super) end_uncontrolled: fn(&CaseSched, Uncontrolled) -> bool,
    /// [`CaseRef::cancel_after_ending`].
    pub(super) cancel_after_ending: fn(&CaseSched),
    /// [`CaseRef::ending_keeps_backtrace`].
    pub(super) ending_keeps_backtrace: fn(&CaseSched) -> Option<bool>,
    /// [`CaseRef::world_end`].
    pub(super) world_end: fn(&CaseSched) -> WorldEnd,
    /// [`CaseRef::body_ended`].
    pub(super) body_ended: fn(&CaseSched, BodyEnd),
    /// [`CaseRef::body_unwound_close`].
    pub(super) body_unwound_close: fn(&CaseSched, &ExecCtx) -> bool,
    /// [`CaseRef::net_listen`].
    pub(super) net_listen: NetListen,
    /// [`CaseRef::net_connect`].
    pub(super) net_connect: NetConnect,
}

/// The table, null until the first case begins.
///
/// The static is exported under a name of its own, so code outside the
/// optimizer's view may store to it. With the whole runtime in one
/// link-time unit (the release profile), the optimizer would otherwise see
/// that the only table ever stored is `sched::case`'s and turn every call
/// through it into a direct call, which links the case code into every
/// executable again. A best-effort barrier such as `black_box` around the
/// store was enough in practice but promises nothing; external linkage
/// does.
#[unsafe(export_name = "cheby_rt_case_hooks")]
static HOOKS: AtomicPtr<CaseHooks> = AtomicPtr::new(std::ptr::null_mut());

/// Installs `table` (D-2092): `CaseSched::begin`, before it makes the
/// case object. Every case installs the same table, so a second store
/// changes nothing a reader could see.
pub(super) fn install(table: &'static CaseHooks) {
    HOOKS.store(std::ptr::from_ref(table).cast_mut(), Ordering::Release);
}

/// The table, which a holder of a case object or a fiber whose case word
/// is set always finds installed (module documentation).
#[inline]
fn hooks() -> &'static CaseHooks {
    let table = HOOKS.load(Ordering::Acquire);
    if table.is_null() {
        no_table();
    }
    // SAFETY: a non-null pointer is one `install` stored, from a
    // `&'static CaseHooks`.
    unsafe { &*table }
}

/// A read of the table before any case began: a broken invariant.
#[cold]
#[inline(never)]
fn no_table() -> ! {
    fatal(format_args!(
        "the code of controlled cases ran before any case began"
    ))
}

/// A reference to a case object (D-2038), shared by the run and every
/// fiber of the case, and dropped through the table (D-2092). It reads as
/// the object itself; the methods below shadow the object's own with
/// calls through the table, for the callers outside the case code.
pub(crate) struct CaseRef(ManuallyDrop<Arc<CaseSched>>);

impl CaseRef {
    /// Wraps a new case object: `CaseSched::begin`, once it has installed
    /// the table.
    pub(super) const fn new(case: Arc<CaseSched>) -> Self {
        Self(ManuallyDrop::new(case))
    }

    /// The object's `Arc`, for the case code.
    pub(super) fn arc(&self) -> &Arc<CaseSched> {
        &self.0
    }

    /// Whether `a` and `b` are the same case.
    pub(crate) fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }

    /// A weak reference to the case.
    pub(crate) fn downgrade(&self) -> WeakCase {
        WeakCase(ManuallyDrop::new(Arc::downgrade(&self.0)))
    }

    /// Arms `target` on the case's heap after the span `(seconds,
    /// nanoseconds)` (`CaseSched::arm_after`, D-1836).
    pub(crate) fn arm_after(
        &self,
        seconds: i64,
        nanoseconds: i64,
        target: Arc<dyn TimerTarget>,
        op: WaitOp,
    ) -> Option<TimerHandle> {
        (hooks().arm_after)(self, seconds, nanoseconds, target, op)
    }

    /// Arms `target` on the case's heap after `nanos` (`CaseSched::arm_nanos`).
    pub(crate) fn arm_nanos(
        &self,
        nanos: i128,
        target: Arc<dyn TimerTarget>,
        op: WaitOp,
    ) -> Option<TimerHandle> {
        (hooks().arm_nanos)(self, nanos, target, op)
    }

    /// Arms `target` on the case's heap at its clock now
    /// (`CaseSched::arm_now`).
    pub(crate) fn arm_now(&self, target: Arc<dyn TimerTarget>, op: WaitOp) -> TimerHandle {
        (hooks().arm_now)(self, target, op)
    }

    /// The case's clock as the wall clock (`CaseSched::wall`, D-1836).
    pub(crate) fn wall(&self) -> (i64, i64) {
        (hooks().wall)(self)
    }

    /// The case's clock as the monotonic clock (`CaseSched::monotonic`).
    pub(crate) fn monotonic(&self) -> (i64, i64) {
        (hooks().monotonic)(self)
    }

    /// Cancels the bases of the case's detached fibers for its drain, once
    /// (`CaseSched::cancel_detached`, D-2050, D-2058).
    pub(crate) fn cancel_detached(&self) {
        (hooks().cancel_detached)(self);
    }

    /// Records `process::exit` with the normalized `status` as the case's
    /// ending (D-2056, D-2049): whether it was the first. The ending is made
    /// in the case code, so its drop stays there.
    pub(crate) fn end_by_exit(&self, status: i64) -> bool {
        (hooks().end_by_exit)(self, status)
    }

    /// Records the uncontrolled panic of `what` as the case's ending
    /// (D-1997, D-2049): whether it was the first.
    pub(crate) fn end_uncontrolled(&self, what: Uncontrolled) -> bool {
        (hooks().end_uncontrolled)(self, what)
    }

    /// Cancels the case's scope after an ending
    /// (`CaseSched::cancel_after_ending`, D-2050).
    pub(crate) fn cancel_after_ending(&self) {
        (hooks().cancel_after_ending)(self);
    }

    /// Whether the case's ending keeps a backtrace (D-2053), `None` while
    /// it has none (`CaseSched::ending_keeps_backtrace`).
    pub(crate) fn ending_keeps_backtrace(&self) -> Option<bool> {
        (hooks().ending_keeps_backtrace)(self)
    }

    /// What the case leaves for its run's last case (`CaseSched::world_end`,
    /// D-2047).
    pub(crate) fn world_end(&self) -> WorldEnd {
        (hooks().world_end)(self)
    }

    /// Tells the case how its body ended (`CaseSched::body_ended`, D-2090).
    pub(crate) fn body_ended(&self, end: BodyEnd) {
        (hooks().body_ended)(self, end);
    }

    /// The body's fiber `me` closes one of its scopes while it unwinds
    /// (`CaseSched::body_unwound_close`, D-2070): whether an ending was
    /// recorded.
    pub(crate) fn body_unwound_close(&self, me: &ExecCtx) -> bool {
        (hooks().body_unwound_close)(self, me)
    }

    /// A member began to wait on the system (D-2044, D-1971).
    pub(crate) fn external_wait_began(&self) {
        (hooks().external_wait_began)(self);
    }

    /// A member's wait on the system ended.
    pub(crate) fn external_wait_ended(&self) {
        (hooks().external_wait_ended)(self);
    }

    /// `net::listen` in the case (D-1842, D-2222): a listener of the case's
    /// simulated network on `host` and `port`, for `me`, a fiber of the
    /// case (`case::net::listen`).
    ///
    /// # Errors
    ///
    /// The failure of the listen, of a fixed kind (D-2225).
    pub(crate) fn net_listen(
        &self,
        me: &ExecCtx,
        host: &str,
        port: i64,
    ) -> Result<Box<dyn CaseListener>, NetError> {
        (hooks().net_listen)(me, self, host, port)
    }

    /// `net::connect` in the case (D-1842, D-2222): a connection of the
    /// case's simulated network to `host` and `port`, for `me`, a fiber of
    /// the case (`case::net::connect`).
    pub(crate) fn net_connect(
        &self,
        me: &ExecCtx,
        host: &str,
        port: i64,
    ) -> Worked<Box<dyn CaseConnection>> {
        (hooks().net_connect)(me, self, host, port)
    }
}

impl Clone for CaseRef {
    fn clone(&self) -> Self {
        Self(ManuallyDrop::new(Arc::clone(&self.0)))
    }
}

impl Deref for CaseRef {
    type Target = CaseSched;

    fn deref(&self) -> &CaseSched {
        &self.0
    }
}

impl Drop for CaseRef {
    fn drop(&mut self) {
        // The table first: nothing that may unwind comes between the take
        // and the call, or the unwinding would drop the object here, which
        // links its drop into every executable.
        let release = hooks().release;
        // SAFETY: the field is never read again: this is the reference's
        // drop.
        let case = unsafe { ManuallyDrop::take(&mut self.0) };
        release(case);
    }
}

impl fmt::Debug for CaseRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CaseRef").field(&self.id()).finish()
    }
}

/// A weak reference to a case object, dropped through the table: the one
/// a case's scope keeps (`ScopeState::set_case_object`, D-2058).
pub(crate) struct WeakCase(ManuallyDrop<Weak<CaseSched>>);

impl WeakCase {
    /// The case, while it lives.
    pub(crate) fn upgrade(&self) -> Option<CaseRef> {
        self.0.upgrade().map(CaseRef::new)
    }
}

impl Drop for WeakCase {
    fn drop(&mut self) {
        // The table first, as in `CaseRef`'s drop.
        let release = hooks().release_weak;
        // SAFETY: as in `CaseRef`'s drop.
        let case = unsafe { ManuallyDrop::take(&mut self.0) };
        release(case);
    }
}

impl fmt::Debug for WeakCase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WeakCase")
    }
}

/// The case object of `me`, the running fiber, if its word is set: one
/// load outside a case.
#[inline]
pub(crate) fn of(me: &ExecCtx) -> Option<CaseRef> {
    if me.sched.case() == 0 {
        return None;
    }
    me.sched.case_ref()
}

/// The case of `me`, the running fiber, whose time is virtual (D-1836):
/// one of a case on a runtime. `None` outside a case, and on the thread
/// backend, where the clock stays the real one and a timer fails the case
/// until M6 (D-2036, D-2072). One load outside a case.
#[inline]
pub(crate) fn timed(me: &ExecCtx) -> Option<CaseRef> {
    if me.sched.case() == 0 {
        return None;
    }
    timed_cold(me)
}

/// [`timed`] in a case.
#[cold]
#[inline(never)]
fn timed_cold(me: &ExecCtx) -> Option<CaseRef> {
    me.sched.runtime()?;
    me.sched.case_ref()
}

/// The intercept of `Shared::schedule` (D-2041, D-2044) for `fiber`, whose
/// case word is set: whether the case holds it, in which case the caller
/// queues it nowhere (`case::held_by_case`).
#[cold]
#[inline(never)]
pub(super) fn held_by_case(fiber: FiberRef) -> bool {
    // SAFETY: a fiber being made runnable is not retired.
    let Some(case) = unsafe { fiber.ctx() }.sched.case_ref() else {
        return false;
    };
    (hooks().held_by_case)(fiber, &case)
}

/// The worker's step for `AfterSwitch::HandOver` (D-2041): whether member
/// `to` acts now, placed on worker `index`, and the case holds `fiber`
/// (`case::handed_over`).
#[cold]
#[inline(never)]
pub(super) fn handed_over(shared: &Shared, fiber: FiberRef, to: u32, index: usize) -> bool {
    // SAFETY: the fiber has just switched away; it is runnable but in no
    // queue and held by nothing yet, so only this worker can place it.
    let Some(case) = unsafe { fiber.ctx() }.sched.case_ref() else {
        return false;
    };
    (hooks().handed_over)(shared, fiber, &case, to, index)
}

/// What the first phase of a park leaves for its last ([`parking`],
/// [`parked`]): the case, the member and the turn's epoch.
#[derive(Debug)]
pub(super) struct Parking {
    pub(super) case: CaseRef,
    pub(super) number: u32,
    pub(super) epoch: u64,
}

/// The first phase of a park (D-2041), on the worker after the switch and
/// before the `PARKING -> PARKED` exchange (`case::parking`).
#[cold]
#[inline(never)]
pub(super) fn parking(fiber: FiberRef) -> Option<Parking> {
    // SAFETY: the fiber has just switched away and is parking: no waker
    // can queue it before this worker's exchange, so it is not retired.
    let case = unsafe { fiber.ctx() }.sched.case_ref()?;
    (hooks().parking)(fiber, case)
}

/// The last phase of a park (D-2041), after the exchange succeeded
/// (`case::parked`).
#[cold]
#[inline(never)]
pub(super) fn parked(shared: &Shared, parking: Parking, index: usize) {
    (hooks().parked)(shared, parking, index);
}

/// The worker's step before it retires `fiber`, whose case word is set
/// (D-2041, `case::retiring`).
#[cold]
#[inline(never)]
pub(super) fn retiring(shared: &Shared, fiber: FiberRef, index: usize) {
    // SAFETY: the fiber switched away for good; this worker is its last
    // user, and drops its control block only after this.
    let Some(case) = unsafe { fiber.ctx() }.sched.case_ref() else {
        return;
    };
    (hooks().retiring)(shared, fiber, &case, index);
}

/// The mark of a member that waits inside its turn (D-1841, D-2065): a
/// blocking-pool job it waits on or runs inline. While it is set the
/// member's park passes nothing; it is cleared when dropped, once the
/// fiber runs again.
#[derive(Debug)]
pub(crate) struct InTurnWait {
    pub(super) case: CaseRef,
    pub(super) fiber: FiberRef,
}

impl InTurnWait {
    /// Marks `me`, the running fiber, as waiting inside its turn, if it is
    /// the acting member of a case that takes turns. One load outside a
    /// case.
    #[inline]
    pub(crate) fn begin(me: &ExecCtx) -> Option<Self> {
        if me.sched.case() == 0 {
            return None;
        }
        Self::begin_cold(me)
    }

    #[cold]
    #[inline(never)]
    fn begin_cold(me: &ExecCtx) -> Option<Self> {
        let case = me.sched.case_ref()?;
        (hooks().in_turn_begin)(me, case)
    }
}

impl Drop for InTurnWait {
    fn drop(&mut self) {
        (hooks().in_turn_end)(self);
    }
}

/// A member's wait on the system (D-2044, D-1971, D-2065), counted on its
/// case until dropped, which the waiting fiber does once it runs again.
#[derive(Debug)]
pub(crate) struct ExternalWait(CaseRef);

impl ExternalWait {
    /// Counts a wait of `me`, the running fiber, if it is in a case.
    pub(crate) fn begin(me: &ExecCtx) -> Option<Self> {
        let case = of(me)?;
        case.external_wait_began();
        Some(Self(case))
    }
}

impl Drop for ExternalWait {
    fn drop(&mut self) {
        self.0.external_wait_ended();
    }
}

/// A member's wait that passes the turn on but records no wait site: a
/// wait for a handle's lock (D-2065, D-2074), or a wait on the system, such
/// as a socket's or a child's on the poller (D-1971). While it lasts the
/// member's switch site is the operation of its last decision and the place
/// of the user's call, the frame that the kernel's caller published, so
/// that a pick that passes the turn on from it writes D-2029's line with
/// them, and so does the decision after a firing that wakes it
/// (`CaseInner::after_firing`, D-2079). A deadlock never reads it: such a
/// wait records no wait site, and has no line of its own in a deadlock's
/// report. Cleared when dropped, which the waiting fiber does once it runs
/// again.
#[derive(Debug)]
pub(crate) struct SwitchSite {
    pub(super) case: CaseRef,
    pub(super) fiber: FiberRef,
}

impl SwitchSite {
    /// Publishes the switch site of `me`, the running fiber, which is about
    /// to wait for a handle's lock or on the system, if it is in a case that
    /// takes turns. Taken under the turn's lock for a handle's lock, which
    /// the case's lock comes after, since no code that holds the case's lock
    /// takes a turn's, and with no lock held for a wait on the system
    /// (`sched/io.rs`).
    pub(crate) fn begin(me: &ExecCtx) -> Option<Self> {
        let case = of(me)?;
        (hooks().switch_site_begin)(me, case)
    }
}

impl Drop for SwitchSite {
    fn drop(&mut self) {
        (hooks().switch_site_end)(self);
    }
}

/// The decision at the entry of a kernel (D-2041, D-2043) that `me`, the
/// running fiber, calls after the handle check: one load outside a case.
/// The candidates are `me`, the fiber that acted last, then the members
/// the case holds, in spawn order (D-1834, D-2044); while `me`'s draw is
/// open `me` is the only one (D-2054). Every decision counts toward
/// `case::MAX_DECISIONS` (D-2037), and the one past it ends the case
/// (D-1805). When another member is chosen, `me` parks with
/// `AfterSwitch::HandOver` and runs again once the turn comes back.
/// `op` is the operation, such as `channel::send`, for the world line
/// (D-2029).
///
/// Returns whether `me` handed the turn over and resumed. A kernel that
/// may raise checks for a cancellation after every call in a case,
/// whatever this returns (D-2041): the decision itself may end the case by
/// the limit and cancel `me` with its scope. A kernel that never raises
/// does not check, since waiting for the turn is no cancellation point
/// (D-2042).
#[inline]
pub(crate) fn decide_here(me: &ExecCtx, op: &'static str) -> bool {
    if me.sched.case() == 0 {
        return false;
    }
    decide_cold(me, op, Order::Stay)
}

/// The decision of `fiber::yield_now` (D-2033): as [`decide_here`], with
/// the yielding fiber the last candidate, so choice 0 picks another member
/// when the case holds one. As there, a kernel that may raise checks for a
/// cancellation after every call, whatever this returns.
#[inline]
pub(crate) fn decide_yield(me: &ExecCtx) -> bool {
    if me.sched.case() == 0 {
        return false;
    }
    decide_cold(me, "fiber::yield_now", Order::Yield)
}

/// [`decide_here`] and [`decide_yield`] in a case.
#[cold]
#[inline(never)]
fn decide_cold(me: &ExecCtx, op: &'static str, order: Order) -> bool {
    let Some(case) = me.sched.case_ref() else {
        return false;
    };
    (hooks().decide)(me, case, op, order)
}

/// The choice among the ready arms of a select (D-2044, D-2067), which
/// `selector::select` and `select_now` take after [`decide_here`]:
/// `ready` holds the indices of the ready arms among the selector's
/// `arms`, in the order they were added, or those of its timer arms that
/// share the earliest deadline (D-2045). Returns an index into `ready`:
/// 0 outside a case, while the case drains and for a single arm. The
/// choice is recorded in the world but counts no decision: the select's
/// entry counted its one (D-2075), so it never ends the case by the limit.
/// The world line names the arm by its place among all arms, counted from
/// 1 (D-2067).
pub(crate) fn decide_arm(me: &ExecCtx, ready: &[usize], arms: usize) -> usize {
    if me.sched.case() == 0 {
        return 0;
    }
    let Some(case) = me.sched.case_ref() else {
        return 0;
    };
    (hooks().decide_arm)(me, &case, ready, arms)
}

/// A detached fiber of a case panicked (D-2028, `case::detached_panicked`):
/// whether the case took the panic, which is then not printed as D-669
/// prints it outside a case. False outside a case.
pub(crate) fn detached_panicked(me: &ExecCtx, report: &PanicReport) -> bool {
    let Some(case) = of(me) else {
        return false;
    };
    (hooks().detached_panicked)(me, &case, report)
}

/// `sys_name_scope` of `std::process` (D-2085) and `sys_case_name_scope`
/// of `std::property` (D-2198, `case::name_scope`): names the innermost
/// open scope of `me` by `op`, at `place`, or at the place of the call
/// whose frame the kernel's caller published when `place` is `None`.
/// Without `opener_only` the name is that of the decisions of every fiber
/// the scope is responsible for, set in a rendered case only; with it, the
/// name is `me`'s alone ([`ScopeName::opener_only`]), set in every case.
/// Nothing outside a case.
pub(crate) fn name_scope(me: &ExecCtx, op: &'static str, place: Option<String>, opener_only: bool) {
    let Some(case) = of(me) else {
        return;
    };
    (hooks().name_scope)(me, &case, op, place, opener_only);
}

/// The name that a function of std gave the decisions of `ctx`, a fiber of
/// a case, through its responsible scope (D-2085,
/// `ScopeState::set_name`): the operation and the place that every line
/// about one of its decisions writes instead of its own. A name that is the
/// opener's only (D-2198) is given only when the named scope is `ctx`'s own
/// innermost open scope, never when it is the scope `ctx` was spawned
/// into. Read only for a line: a world line, which only a rendered case
/// writes, or a deadlock's line (`deadlock::case_line`). The fiber's scope
/// lists are leaf locks, which the case's lock may be held around.
pub(crate) fn scope_name(ctx: &ExecCtx) -> Option<ScopeName> {
    match ctx.conc.innermost_scope() {
        Some(scope) => scope.name().cloned(),
        None => ctx
            .conc
            .spawn_scope()?
            .name()
            .filter(|name| !name.opener_only)
            .cloned(),
    }
}

/// Adds `child`, which `spawner`, a fiber of `case`, made and has not
/// queued yet, as the next member of `case` (the table's `join`,
/// `case::join_spawned`, which calls `CaseRef::join`, D-2040): its
/// number, or `None` when the case has closed.
pub(crate) fn join(spawner: &ExecCtx, case: &CaseRef, child: FiberRef) -> Option<u32> {
    (hooks().join)(spawner, case, child)
}

/// The hook of a member's end (D-2040, `case::member_released`).
pub(crate) fn member_released(me: &ExecCtx, case: &CaseRef) {
    (hooks().member_released)(me, case);
}

/// The hook of a case that closes on `me`, its body's fiber, and the
/// case's finish (D-2051, `case::closing`).
pub(crate) fn closing(me: &ExecCtx, case: &CaseRef) {
    (hooks().closing)(me, case);
}
