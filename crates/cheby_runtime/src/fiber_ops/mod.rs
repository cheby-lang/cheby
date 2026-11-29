//! The runtime side of `std::fiber`, `std::channel` and `std::selector`
//! (D-646, D-692 to D-695, D-704, D-707): scopes, spawning, the base frame
//! of a spawned fiber, joining, channels and selectors.
//!
//! - [`scope`]: `cheby_rt_scope_open` and `cheby_rt_scope_close`, the two
//!   runtime helpers of the `scope_run` intrinsic (D-693), and the kernel
//!   `take_failure`.
//! - [`spawn`]: the kernel `sys_spawn` (architecture §5.4), and the stubs
//!   of the parts of `std::fiber` that later packages bring.
//! - [`base`]: `fiber_main`, the base frame of a spawned fiber (D-694), and
//!   the join cell its result goes to (D-707).
//! - [`detached`]: the kernel `sys_spawn_detached` and the base frame of a
//!   detached fiber, with its base scope (D-669, D-694).
//! - [`join`]: the kernel `sys_join` (D-668, D-707).
//! - [`raise`]: the kernel `sys_raise` of `fiber::raise` (D-1097).
//! - [`yielding`]: the kernel `sys_yield_now` of `fiber::yield_now`
//!   (D-1102).
//! - [`channel`]: Go's `hchan` (D-704): the kernels `new`, `send` and
//!   `receive`, the kernel `sys_send_for`, the send of `std::log` that a
//!   world line names for the log function (D-2091), the kernel
//!   `sys_receive_for`, the receive of `log::capture` that a world line
//!   names `log::capture` (D-2093), the kernels
//!   `sys_send_now` and `sys_receive_now`, which never wait (D-1099), and
//!   the handles' finalizers (D-672).
//!
//! Every kernel here is `@std_context` (D-692): it gets the running fiber's
//! control block first, runs its whole body in U3's `guarded` and raises
//! only through `raise_panic` (D-697). Arguments are borrowed and results
//! owned (D-187).
//!
//! **Without a runtime** (D-692, architecture §5.1): an isolated entry (the
//! REPL, constant evaluation never gets here, the thread backend on
//! Windows) runs these kernels too. What completes without waiting works:
//! `channel::new`, a `send` with room, a `receive` of a buffered value or
//! of a closed channel, a `scope` whose body spawns nothing. Starting a
//! fiber or waiting ends the program with a fatal runtime error naming the
//! std function ([`needs_scheduler`]): a fatal error, not a panic, because
//! `scope` would catch a panic and mislead.
//!
//! - [`cancel`]: cancellation (D-667, D-706): the subtree walk, the check a
//!   fiber makes before it parks, and the publication of its wait node;
//!   and the kernel `sys_cancel` of `fiber::cancel` (D-1060), which walks
//!   a scope's members but not its body.
//! - [`select`]: the kernels of `std::selector` (D-673, D-695): building
//!   selectors, and the select wait over several channels and a timer.
//!
//! [`FiberConc`] is the structured-concurrency part of a fiber's control
//! block (D-685): the scope it was spawned into, the scopes it has open,
//! why the last one it closed failed, and the fiber lock (architecture
//! §3.1, D-706) over its cancellation target and its wait-node pointer. The
//! innermost of its open scopes is the one a panic of the fiber is recorded
//! in when it starts (D-666, `unwind::record::start_panic`).
//!
//! # Locks
//!
//! The runtime's locks, in the order they may be taken (architecture §7.5,
//! D-706); a lock is never taken while a later one in this list is held,
//! and none is held across a switch (I-5), except the one a parking fiber
//! hands to `park`, which its worker releases after the switch:
//!
//! 1. scope locks ([`scope::ScopeState`]), a parent's before a child's;
//! 2. or a channel lock ([`channel`]) or a join cell's lock
//!    ([`base::JoinCell`]): never held together with a scope lock. A
//!    `select` ([`select`]) holds several channel locks at once: it takes
//!    the channels of its receive arms in address order, each once (two
//!    arms on one channel share its lock), then the fiber lock to publish
//!    its wait, and never a scope lock with them; it parks with all of
//!    them (`AfterSwitch::ParkAll`) and, once woken, takes them again one
//!    at a time to unlink its nodes;
//! 3. the fiber lock ([`FiberConc`]): a leaf. Nothing else is locked while
//!    it is held, it is never held while user code runs, and `sched::wake`
//!    is never called under it (a wake can take a worker's queue lock);
//! 4. the timer heap's lock (`sched::timer`): a leaf. It may be taken
//!    under channel locks (a `select` arms its timer under them) and
//!    nothing is taken inside it; a timer entry's own lock is a leaf too,
//!    never taken under the heap's. A timer fires only after the heap's
//!    lock is released, with no runtime lock held, so a timer's target may
//!    wake a fiber or run the cancellation walk; a winning
//!    `TimerHandle::cancel` drops the target on the canceller's thread, so
//!    a target's `Drop` takes no runtime lock. (The poll driver's lock is
//!    taken only by an idle worker, with `try_lock`, and is out of reach
//!    of this module.)
//! 5. the unwind record's lock (`unwind::record`): a leaf too, taken with
//!    no other lock held;
//! 6. a detached group's lock (`sched::DetachedGroup`): a leaf, taken with
//!    no scope, channel or fiber lock held, and nothing is taken under it
//!    (a teardown cancels after releasing it); the runtime's registries of
//!    groups and of waiting root hosts (`sched`) are leaves too.
//!
//! A teardown, a halt and a termination (`sched::lifecycle`) are entered
//! with no runtime lock held, like `start_panic`, `start_cancel` and
//! [`cancel::cancel`] below.
//!
//! The fiber's own locks of [`FiberConc`] (its spawn scope, open scopes and
//! last failure) are taken only by the fiber itself and never with another
//! lock held. The deadlock report's lock of a root (D-859) is a leaf: the
//! detector's `cancel::cancel_deadlocked_root` takes it under the root's
//! base scope lock, and the root takes it with no lock held.
//!
//! **Roots** (D-859, D-798's form): every root (`main`, a test, a REPL
//! entry) has a parentless base scope of its own while its body runs
//! ([`scope::open_root_base`], [`scope::close_root_base`]), its spawn
//! scope, under which its own scopes nest. It never has members and records
//! no first cause, so a program that does not deadlock sees nothing of it.
//! A deadlock in `cheby test` or the REPL cancels it
//! ([`cancel::cancel_deadlocked_root`]): the root and every scoped fiber
//! unwind, every scope passes the cancellation through (D-667), and the
//! root's catch point takes the report ([`cancel::take_deadlock_report`]).
//!
//! **Inside a case of a property** (D-2041, D-2043, D-2055, D-2063,
//! D-2072): every kernel here that reads a handle's payload checks first
//! that the handle was made in the running case ([`handles::check_in`]),
//! and the decision points among them then decide and check for a
//! cancellation ([`decision_point`]): `send`, `receive`, `send_now`,
//! `receive_now`, `select`, `select_now`, `spawn`, `spawn_with_stack`,
//! `join`, `cancel`, `yield_now` and the close of a scope that the case
//! made, other than the case's own, which checks no handle
//! ([`scope::cheby_rt_scope_close`]). `channel::new`, `selector::new`,
//! `receive`, `after` and `take_selected` decide nothing; `receive` and
//! `after` check the selector's base. Outside every case all of it is one
//! load of the fiber's case word. The thread backend checks handles too,
//! and its decisions change nothing (D-2036, D-2072).
//!
//! **Wait sites** (D-856, D-858): the five waiting kernels (`send`,
//! `receive`, `join`, `select` and a scope's close), and `std::time`'s
//! `sys_sleep` (`crate::time`, D-1058), record the operation
//! and the published wait frame (`ExecCtx::wait_frame`) in the fiber's
//! scheduler block before they park (`FiberSched::note_wait`), copied at
//! the park, and clear them when they resume; the blocking pool's park
//! records nothing (a pending job, D-857).
//!
//! A raise takes a scope lock to record its panic (`start_panic`) and runs
//! the cancellation walk ([`cancel::cancel`]), and `parking_lot`'s mutexes
//! are not reentrant. So `unwind::record::start_panic`,
//! `unwind::record::start_cancel` and [`cancel::cancel`] are entered with
//! no runtime lock held (scope, channel, join cell, fiber, record); every
//! raise site of this module and of `sched` releases its locks first, and
//! [`scope::ScopeState::record_panic`] releases the scope's lock before it
//! calls [`cancel::cancel`]. The walk holds a scope's lock while it takes
//! each member's fiber lock, and never acts on a member after releasing
//! that scope's lock: a member can then leave, retire and have its slot
//! reused.

pub(crate) mod base;
pub(crate) mod cancel;
pub(crate) mod channel;
pub(crate) mod detached;
pub(crate) mod interrupt;
pub(crate) mod join;
pub(crate) mod raise;
pub(crate) mod scope;
pub(crate) mod select;
pub(crate) mod spawn;
#[cfg(test)]
pub(crate) mod testing;
pub(crate) mod yielding;

use std::sync::Arc;

use parking_lot::Mutex;

use crate::abi::Word;
use crate::ctx::ExecCtx;
use crate::handles::{self, HandleKind};
use crate::panic::fatal;
use crate::rc;
use crate::sched::{DetachedGroup, case_hooks};
use crate::unwind::raise::raise_cancel;

use self::scope::ScopeState;

/// The structured-concurrency fields of a fiber control block (D-685).
///
/// The fiber lock ([`cancel::FiberLock`], architecture §3.1, D-706) guards
/// the only state other fibers touch: the cancellation target and the
/// wait-node pointer, which the cancellation walk writes and reads. Every
/// other field is read and written by the owning fiber only, so its lock
/// is always free when it is taken; those locks make the block `Sync`,
/// which it must be for the scheduler, at the cost of one uncontended
/// atomic each. No guard is held across a switch (I-5).
#[derive(Debug, Default)]
pub(crate) struct FiberConc {
    /// The fiber lock: the cancellation target and the wait node.
    pub(crate) lock: cancel::FiberLock,
    /// The scope the fiber was spawned into: a spawned fiber's scope, a
    /// detached fiber's base scope (D-798), a root's base scope while its
    /// body runs (D-859, `scope::open_root_base`); `None` for an isolated
    /// entry.
    spawn_scope: Mutex<Option<Arc<ScopeState>>>,
    /// The scopes the fiber's frames have open, innermost last
    /// (architecture §7.5).
    open_scopes: Mutex<Vec<Arc<ScopeState>>>,
    /// Why the scope that `scope_run` last closed on this fiber failed, for
    /// `take_failure` (architecture §5.3).
    last_failure: Mutex<Option<Failure>>,
    /// The deadlock report of a root that the detector found deadlocked
    /// (D-724, D-859), stored by `cancel::cancel_deadlocked_root` under the
    /// root's base scope lock and taken once at the root's catch point
    /// (`cancel::take_deadlock_report`). Its lock is a leaf.
    deadlock_report: Mutex<Option<String>>,
    /// The value the last `select` chose and the random state that orders
    /// a select's arms (D-673, D-695).
    pub(crate) select: select::SelectState,
    /// The group the detached fibers it spawns join
    /// (D-799): a root's is given by its host
    /// (`Runtime::run_root_in`, the runtime's default group for
    /// `run_root`), and a spawned fiber inherits its spawner's, as it
    /// inherits its domain (D-691). Set before the fiber is first queued;
    /// `None` for an isolated entry.
    group: Mutex<Option<Arc<DetachedGroup>>>,
    /// The property the fiber runs, and an isolated entry's own counter
    /// and session (D-1964, D-1986, `crate::property`). Its lock is a
    /// leaf, next to the group's.
    pub(crate) property: crate::property::PropertySlot,
}

/// Why a scope failed (architecture §5.3), as `take_failure` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    /// 0 for a panic, 1 for an expired limit.
    pub(crate) kind: i64,
    /// The panic's message; empty for an expired limit.
    pub(crate) message: String,
    /// The panic's location; empty for an expired limit.
    pub(crate) location: String,
}

impl Failure {
    /// The failure of a panic, with its message and location.
    pub(crate) fn panic(message: String, location: String) -> Self {
        Self {
            kind: 0,
            message,
            location,
        }
    }
}

impl FiberConc {
    /// The scope the fiber was spawned into.
    pub(crate) fn spawn_scope(&self) -> Option<Arc<ScopeState>> {
        self.spawn_scope.lock().clone()
    }

    /// Records the scope the fiber was spawned into; `fiber_main` does it
    /// before the spawned function runs.
    pub(crate) fn set_spawn_scope(&self, scope: Option<Arc<ScopeState>>) {
        *self.spawn_scope.lock() = scope;
    }

    /// The innermost scope the fiber has open.
    pub(crate) fn innermost_scope(&self) -> Option<Arc<ScopeState>> {
        self.open_scopes.lock().last().cloned()
    }

    /// The scope responsible for the fiber's position (D-666, architecture
    /// §6.6 and §7.5): its innermost open scope, else the scope it was
    /// spawned into; `None` for a root fiber or an isolated entry outside
    /// every scope. A new scope's parent, and where a panic is recorded.
    pub(crate) fn responsible_scope(&self) -> Option<Arc<ScopeState>> {
        self.innermost_scope().or_else(|| self.spawn_scope())
    }

    /// Pushes a scope the fiber opened.
    pub(crate) fn push_scope(&self, scope: Arc<ScopeState>) {
        self.open_scopes.lock().push(scope);
    }

    /// Pops the innermost open scope, which must be `scope`; a mismatch is
    /// a broken invariant of the `scope_run` intrinsic (I-7).
    pub(crate) fn pop_scope(&self, scope: &Arc<ScopeState>) {
        let popped = self.open_scopes.lock().pop();
        if !popped.is_some_and(|popped| Arc::ptr_eq(&popped, scope)) {
            fatal(format_args!(
                "a scope was closed that is not the fiber's innermost open scope"
            ));
        }
    }

    /// The number of scopes the fiber has open.
    #[cfg(test)]
    pub(crate) fn open_scope_count(&self) -> usize {
        self.open_scopes.lock().len()
    }

    /// Stores why the scope just closed failed.
    pub(crate) fn set_last_failure(&self, failure: Failure) {
        *self.last_failure.lock() = Some(failure);
    }

    /// Takes why the last scope closed on this fiber failed.
    pub(crate) fn take_last_failure(&self) -> Option<Failure> {
        self.last_failure.lock().take()
    }

    /// The group the detached fibers the fiber spawns join.
    pub(crate) fn group(&self) -> Option<Arc<DetachedGroup>> {
        self.group.lock().clone()
    }

    /// Records the fiber's group, before it is first queued.
    pub(crate) fn set_group(&self, group: Option<Arc<DetachedGroup>>) {
        *self.group.lock() = group;
    }
}

/// The std modules whose every kernel is registered here (plan §2.5).
pub(crate) const COMPLETE: &[&str] = &["channel", "fiber", "selector"];

/// A kernel: its symbol, its address, its C parameter types after the
/// context pointer, and its C result type.
type Entry = (
    &'static str,
    *const u8,
    &'static [&'static str],
    &'static str,
);

/// Every kernel of `std::channel`, `std::fiber` and `std::selector` (plan
/// §2.5, and the stubs of plan §7 UQ-2's answer).
#[expect(
    clippy::as_conversions,
    reason = "taking the address of a function needs an `as` cast"
)]
#[expect(
    clippy::too_many_lines,
    reason = "one entry per kernel, read as a table"
)]
fn all() -> [Entry; 22] {
    [
        (
            "cheby_selector_sys_new",
            select::cheby_selector_sys_new as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_selector_sys_add_receive",
            select::cheby_selector_sys_add_receive as *const u8,
            &["Word", "Word", "Word"],
            "Word",
        ),
        (
            "cheby_selector_sys_add_after",
            select::cheby_selector_sys_add_after as *const u8,
            &["Word", "i64", "i64", "Word"],
            "Word",
        ),
        (
            "cheby_selector_sys_wait",
            select::cheby_selector_sys_wait as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_selector_sys_select_now",
            select::cheby_selector_sys_select_now as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_selector_take_selected",
            select::cheby_selector_take_selected as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_channel_new",
            channel::cheby_channel_new as *const u8,
            &["i64"],
            "Word",
        ),
        (
            "cheby_channel_send",
            channel::cheby_channel_send as *const u8,
            &["Word", "Word"],
            "Word",
        ),
        (
            "cheby_channel_sys_send_for",
            channel::cheby_channel_sys_send_for as *const u8,
            &["Word", "Word", "i64"],
            "Word",
        ),
        (
            "cheby_channel_receive",
            channel::cheby_channel_receive as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_channel_sys_receive_for",
            channel::cheby_channel_sys_receive_for as *const u8,
            &["Word", "i64"],
            "Word",
        ),
        (
            "cheby_channel_sys_send_now",
            channel::cheby_channel_sys_send_now as *const u8,
            &["Word", "Word"],
            "i64",
        ),
        (
            "cheby_channel_sys_receive_now",
            channel::cheby_channel_sys_receive_now as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_fiber_sys_spawn",
            spawn::cheby_fiber_sys_spawn as *const u8,
            &["Word", "Word"],
            "Word",
        ),
        (
            "cheby_fiber_sys_join",
            join::cheby_fiber_sys_join as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_fiber_take_failure",
            scope::cheby_fiber_take_failure as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_fiber_sys_spawn_with_stack",
            spawn::cheby_fiber_sys_spawn_with_stack as *const u8,
            &["Word", "i64", "Word"],
            "Word",
        ),
        (
            "cheby_fiber_sys_spawn_detached",
            detached::cheby_fiber_sys_spawn_detached as *const u8,
            &["Word"],
            "()",
        ),
        (
            "cheby_fiber_sys_cancel",
            cancel::cheby_fiber_sys_cancel as *const u8,
            &["Word"],
            "()",
        ),
        (
            "cheby_fiber_sys_arm_interrupt",
            interrupt::cheby_fiber_sys_arm_interrupt as *const u8,
            &["Word"],
            "()",
        ),
        (
            "cheby_fiber_sys_raise",
            raise::cheby_fiber_sys_raise as *const u8,
            &["Word", "Word"],
            "Word",
        ),
        (
            "cheby_fiber_sys_yield_now",
            yielding::cheby_fiber_sys_yield_now as *const u8,
            &[],
            "()",
        ),
    ]
}

/// Appends every `std::channel`, `std::fiber` and `std::selector` kernel
/// symbol and its address to `out`.
pub(crate) fn kernels(out: &mut Vec<(&'static str, *const u8)>) {
    out.extend(all().iter().map(|kernel| (kernel.0, kernel.1)));
}

/// The C signatures of the kernels, without the leading context pointer
/// every one of them takes (`@std_context`, D-692), for the cross-check
/// against `std/` in `symbols.rs`.
#[cfg(test)]
pub(crate) fn signatures() -> Vec<(&'static str, &'static [&'static str], &'static str)> {
    all()
        .iter()
        .map(|kernel| (kernel.0, kernel.2, kernel.3))
        .collect()
}

/// Ends the program because `operation`, a std function's path such as
/// `channel::receive`, would start a fiber or wait in an entry that runs no
/// scheduler (D-692, architecture §5.1). On Windows, where every entry is
/// such an entry until M6, a note says so (D-714).
pub(crate) fn needs_scheduler(operation: &str) -> ! {
    if cfg!(windows) {
        fatal(format_args!(
            "{operation} needs the fiber scheduler, which this entry does not run\n\
             note: fibers on Windows arrive in M6"
        ))
    }
    fatal(format_args!(
        "{operation} needs the fiber scheduler, which this entry does not run"
    ))
}

/// The running fiber's control block, given to a kernel as its context
/// argument.
///
/// # Safety
///
/// `ctx` is null or the running fiber's control block, which lives while
/// the kernel runs.
pub(crate) unsafe fn running<'a>(ctx: *mut ExecCtx) -> &'a ExecCtx {
    // SAFETY: forwarded from the caller.
    match unsafe { ctx.as_ref() } {
        Some(ctx) => ctx,
        None => fatal(format_args!(
            "a fiber or channel kernel ran without an execution context"
        )),
    }
}

/// The entry of a decision point here inside a case of a property (D-2041,
/// D-2043): the check of `handle`, when the kernel reads one (D-2055),
/// then the decision of the operation `op` ([`decide`]). One load of the
/// fiber's case word outside a case. A kernel calls it first inside its
/// guard, before it reads a payload, locks, reserves, allocates or arms
/// anything, so a raise leaves nothing to undo (`handles::payload_in`'s
/// rule), and the payload it then reads is checked.
///
/// # Safety
///
/// `ctx` is `me`, the running fiber's control block, reached through an
/// `@std_context` wrapper, and `handle` a live handle of its kind,
/// borrowed.
#[inline]
pub(crate) unsafe fn decision_point(
    ctx: *mut ExecCtx,
    me: &ExecCtx,
    handle: Option<(Word, HandleKind)>,
    op: &'static str,
) {
    let case = me.sched.case();
    if case != 0 {
        // SAFETY: forwarded from the caller.
        unsafe { decision_point_in(ctx, me, case, handle, op) };
    }
}

/// [`decision_point`] in the case `case`.
///
/// # Safety
///
/// As for [`decision_point`].
#[cold]
#[inline(never)]
unsafe fn decision_point_in(
    ctx: *mut ExecCtx,
    me: &ExecCtx,
    case: u64,
    handle: Option<(Word, HandleKind)>,
    op: &'static str,
) {
    if let Some((word, kind)) = handle {
        // SAFETY: forwarded from the caller.
        unsafe { handles::check_in(me, case, word, kind) };
    }
    decide(ctx, me, op);
}

/// The decision of the operation `op` at a kernel's entry inside a case
/// (`case_hooks::decide_here`, D-2041), then the check for a cancellation that
/// every kernel here makes after it, since all of them may raise: the
/// decision may end the case by its limit and cancel the fiber with the
/// case's scope (D-2037), and a fiber that handed its turn over may have
/// been cancelled while it waited for the turn back (D-2042). Nothing
/// outside a case.
pub(crate) fn decide(ctx: *mut ExecCtx, me: &ExecCtx, op: &'static str) {
    case_hooks::decide_here(me, op);
    if cancel::check(me).is_err() {
        raise_cancel(Some(ctx));
    }
}

/// One owned reference to a Cheby value, released when the guard is
/// dropped, also when a raise unwinds the kernel's Rust frames (D-697,
/// I-4).
#[derive(Debug)]
pub(crate) struct Owned(Word);

impl Owned {
    /// Takes ownership of one reference to `word`.
    ///
    /// # Safety
    ///
    /// `word` is a tagged integer, 0, or a live value of which the caller
    /// gives up one reference it owns.
    pub(crate) unsafe fn new(word: Word) -> Self {
        Self(word)
    }

    /// The word, still owned by the guard.
    pub(crate) fn word(&self) -> Word {
        self.0
    }

    /// Gives the reference up to the caller.
    pub(crate) fn into_word(self) -> Word {
        let word = self.0;
        std::mem::forget(self);
        word
    }

    /// Releases the reference as dropping the guard does, through `ctx`,
    /// the running fiber's control block, so that a free finds the block
    /// cache and the domain with no lookup of the running fiber.
    ///
    /// # Safety
    ///
    /// `ctx` is the control block of the fiber running on this thread.
    pub(crate) unsafe fn release_in(self, ctx: *mut ExecCtx) {
        // SAFETY: the guard's one reference, given up here; `ctx` is
        // forwarded from the caller.
        unsafe { rc::cheby_rt_drop(ctx, self.into_word()) };
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the guard owns one reference to a live value (the
        // contract of `new`), released once, here.
        unsafe { rc::drop(self.0) };
    }
}

#[cfg(test)]
mod cancel_models;
#[cfg(test)]
mod cancel_races;
#[cfg(test)]
mod cancel_tests;
#[cfg(test)]
mod case_tests;
#[cfg(test)]
pub(crate) mod detached_tests;
#[cfg(test)]
mod interrupt_tests;
#[cfg(test)]
mod models;
#[cfg(test)]
mod now_tests;
#[cfg(test)]
mod root_scope_tests;
#[cfg(test)]
mod select_models;
#[cfg(test)]
mod select_tests;
#[cfg(test)]
mod sleep_models;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod timeout_tests;
#[cfg(test)]
mod wait_site_tests;
