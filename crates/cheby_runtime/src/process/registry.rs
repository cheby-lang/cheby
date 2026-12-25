//! The open children and the reaper (D-1917, D-1919, D-1928).
//!
//! - **The registry** ([`REGISTRY`]): every child that started and was not
//!   yet reaped or handed to the reaper, by its process id, with the key of
//!   the runtime that started it (`Shared::child_owner`). At every end of a
//!   run that the runtime controls, [`kill_owned`] marks the run's runtime
//!   ended and sends SIGKILL to each of its children, waiting for none
//!   (D-1917), so another runtime of the same process, such as another REPL
//!   session's, keeps its children. A start of an ended runtime is refused
//!   ([`is_ended`], [`begin_start`]); the end waits for the run's starts
//!   that are in the system call that creates a child ([`Starting`]), and
//!   such a child is not recorded ([`opened`] says so) but killed at once
//!   by its starter, before the end goes on, so none escapes when the
//!   process ends right after. Where the whole process ends (a fatal
//!   runtime error), [`kill_all`] kills every child. A child leaves the
//!   registry before the call that reaps it, so a process id that the system
//!   may already give to a new process is never signalled.
//! - **The reaper** ([`hand_over`]): a thread, started with the first
//!   child ([`start_reaper`]), that reaps the children handed to it and no
//!   other process. It never waits on one child: it checks every one with
//!   `waitpid(WNOHANG)`, and while some are left it sleeps, from 10 ms
//!   doubling to 1 s, or until a new one is handed over (D-1928). A child is
//!   handed over by a `Child`'s finalizer, by a cancellation of the start
//!   or of `finish`'s wait, and by a `finish` whose SIGKILL the system
//!   refused (D-1912, D-1916, D-1928). A finalizer never blocks, so it only
//!   sends the process id (D-703).
//! - **Systems.** `registry/unix.rs` has `kill`, `waitpid` and the reaper.
//!   `registry/windows.rs` keeps the handle of each open child, which keeps
//!   its id from another process, and needs no reaper (D-3152).
//! - **Cases** (D-1971, D-2051): a child that a fiber of a case of a
//!   property starts carries the case's id in its entry. The case's finish
//!   kills its children that are still open and waits for them to leave
//!   the registry, reaped by their `Child` handle or handed to the reaper,
//!   at most 1 s in all ([`end_case`]); those left go on as any other open
//!   child: their handle or the reaper takes them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::ctx::ExecCtx;
use crate::sched::{AfterSwitch, TimerTarget, WaitHeader, WaitState, begin_park, park, wake};

#[cfg(unix)]
#[path = "registry/unix.rs"]
mod sys;
#[cfg(windows)]
#[path = "registry/windows.rs"]
mod sys;

#[cfg(all(test, unix))]
pub(super) use sys::check_sigchld_again;
#[cfg(unix)]
pub(super) use sys::default_ignored_sigchld;
#[cfg(windows)]
pub(super) use sys::{Held, adopt, held};
pub(super) use sys::{Pid, SIGINT, SIGKILL, SIGTERM, hand_over, kill, reap, start_reaper};

/// What the registry's lock guards.
struct Registry {
    /// The open children, each with its runtime's key and the id of the
    /// case that started it, 0 for none.
    open: BTreeMap<Pid, (u64, u64)>,
    /// The keys of the runtimes whose run ended.
    ended: BTreeSet<u64>,
    /// How many starts each runtime has in the system call that creates a
    /// child ([`Starting`]).
    starting: BTreeMap<u64, usize>,
}

/// The open children, the ended runtimes and the starts under way (module
/// documentation). A leaf lock.
static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    open: BTreeMap::new(),
    ended: BTreeSet::new(),
    starting: BTreeMap::new(),
});

/// Signalled when a start under way ends.
static STARTS_ENDED: Condvar = Condvar::new();

/// How long the end of a run waits for its starts under way: each is one
/// `posix_spawn` or `fork`, so this bound is never reached in practice.
const START_WAIT: Duration = Duration::from_secs(1);

/// A start under way of the runtime of key `owner`, from right before the
/// system call that creates the child until the child is recorded, or
/// killed for an ended run (D-1917). The end of the run waits for it, so
/// no child it creates escapes the kill, even when the process ends right
/// after.
#[derive(Debug)]
pub(super) struct Starting(u64);

impl Drop for Starting {
    fn drop(&mut self) {
        let mut registry = REGISTRY.lock();
        if let Some(count) = registry.starting.get_mut(&self.0) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                registry.starting.remove(&self.0);
            }
        }
        drop(registry);
        STARTS_ENDED.notify_all();
    }
}

/// Begins a start of the runtime of key `owner`; `None` when its run
/// ended, and the start is then refused.
pub(super) fn begin_start(owner: u64) -> Option<Starting> {
    let mut registry = REGISTRY.lock();
    if registry.ended.contains(&owner) {
        return None;
    }
    let count = registry.starting.entry(owner).or_insert(0);
    *count = count.saturating_add(1);
    Some(Starting(owner))
}

/// How long a kill tries for the registry's lock: an end of the program
/// never hangs on it.
const KILL_LOCK_WAIT: Duration = Duration::from_millis(100);

/// Records a child that the runtime of key `owner` just started, from a
/// fiber of case `case` (0 for none); false, recording nothing, when that
/// runtime's run ended meanwhile, and the caller then kills the child and
/// hands it over.
#[must_use = "a child of an ended run is killed by its starter"]
pub(super) fn opened(pid: Pid, owner: u64, case: u64) -> bool {
    let mut registry = REGISTRY.lock();
    if registry.ended.contains(&owner) {
        return false;
    }
    registry.open.insert(pid, (owner, case));
    true
}

/// Whether the run of the runtime of key `owner` ended: its starts are
/// refused.
pub(super) fn is_ended(owner: u64) -> bool {
    REGISTRY.lock().ended.contains(&owner)
}

/// Forgets a child that is about to be reaped or handed over.
pub(super) fn closed(pid: Pid) {
    REGISTRY.lock().open.remove(&pid);
}

/// Whether `pid` is an open child (for tests).
#[cfg(test)]
pub(super) fn is_open(pid: Pid) -> bool {
    REGISTRY.lock().open.contains_key(&pid)
}

/// Sends SIGKILL to every open child of the runtime of key `owner`, or to
/// every one for `None`, without waiting (D-1917); `owner` is marked
/// ended first, under the same lock. The children stay in the registry:
/// their `Child` handles reap them, or hand them over, if the program goes
/// on.
fn kill_where(owner: Option<u64>) {
    let Some(mut registry) = REGISTRY.try_lock_for(KILL_LOCK_WAIT) else {
        return;
    };
    if let Some(owner) = owner {
        registry.ended.insert(owner);
        // The run's starts under way record their children first.
        let _ = STARTS_ENDED.wait_while_for(
            &mut registry,
            |registry| registry.starting.contains_key(&owner),
            START_WAIT,
        );
    }
    // A `BTreeMap`: the order is the process ids'.
    for (&pid, &(of, _)) in &registry.open {
        if owner.is_none_or(|owner| owner == of) {
            // `pid` is a child that was not reaped (it leaves the registry
            // before), so it names that child. A refused kill leaves it.
            let _ = kill(pid, SIGKILL);
        }
    }
}

/// Kills every open child of the process: where the whole process ends.
pub(crate) fn kill_all() {
    kill_where(None);
}

/// Ends the run of the runtime of key `owner` and kills its open children.
pub(crate) fn kill_owned(owner: u64) {
    kill_where(Some(owner));
}

/// How long a case's finish waits for its children, in all (D-2051).
const CASE_CHILDREN_WAIT: Duration = Duration::from_secs(1);

/// How often the finish looks again whether its children have left: the
/// finish's own poll (`sched/case.rs`, D-786).
const CASE_CHILDREN_POLL: Duration = Duration::from_millis(5);

/// The open children of case `case`, in the order of their process ids.
fn open_of_case(case: u64) -> Vec<Pid> {
    REGISTRY
        .lock()
        .open
        .iter()
        .filter(|&(_, &(_, of))| of == case)
        .map(|(&pid, _)| pid)
        .collect()
}

/// Step 5 of a case's finish (D-2051, D-1971): sends SIGKILL to every open
/// child that the fibers of case `case` started, then waits until each
/// has left the registry, reaped by its `Child` handle or handed to the
/// reaper, at most [`CASE_CHILDREN_WAIT`] in all; those left are their
/// handles' or the reaper's, as any open child is. Runs on `me`, the
/// body's fiber, whose case word is still set: it parks between looks on a
/// timer of the runtime's own heap (`Shared::arm_timer_internal`, G3), in
/// a park that a pending cancellation cannot break, as the finish's other
/// waits do. Nothing for a case that started no child, the usual one. The
/// kills are sent while the registry's lock is held, so a child reaped
/// meanwhile is never signalled (module documentation). Says how the wait
/// ended; the finish needs nothing of it, its tests do.
pub(crate) fn end_case(me: &ExecCtx, case: u64) -> CaseChildren {
    if !kill_of_case(case) {
        return CaseChildren::None;
    }
    let Some(shared) = me.sched.runtime() else {
        return CaseChildren::OutOfTime;
    };
    let until = Instant::now().checked_add(CASE_CHILDREN_WAIT);
    loop {
        if open_of_case(case).is_empty() {
            return CaseChildren::Left;
        }
        if until.is_none_or(|until| Instant::now() >= until) {
            return CaseChildren::OutOfTime;
        }
        begin_park(me);
        let header = Arc::new(WaitHeader::new(me));
        let at = Instant::now()
            .checked_add(CASE_CHILDREN_POLL)
            .unwrap_or_else(Instant::now);
        let timer = shared.arm_timer_internal(
            at,
            Arc::new(Poll {
                header: Arc::clone(&header),
            }),
        );
        park(me, AfterSwitch::Park(None));
        let _: bool = timer.cancel();
    }
}

/// How [`end_case`]'s wait ended (D-2051).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CaseChildren {
    /// The case had no open child: nothing was killed or waited for.
    None,
    /// Every killed child left the registry within the bound.
    Left,
    /// The bound ran out with some still open (or the fiber has no
    /// runtime to park on); those are their handles' or the reaper's.
    OutOfTime,
}

/// Sends SIGKILL to every open child of case `case`, under the registry's
/// lock, as [`kill_where`] does; whether there was any.
fn kill_of_case(case: u64) -> bool {
    let registry = REGISTRY.lock();
    let mut any = false;
    // A `BTreeMap`: the order is the process ids'.
    for (&pid, &(_, of)) in &registry.open {
        if of == case {
            any = true;
            // As in [`kill_where`]: `pid` names a child not yet reaped.
            let _ = kill(pid, SIGKILL);
        }
    }
    any
}

/// The timer of [`end_case`]'s wait: wakes the finish's fiber for its next
/// look.
#[derive(Debug)]
struct Poll {
    header: Arc<WaitHeader>,
}

impl TimerTarget for Poll {
    fn fire(&self) {
        if self.header.try_settle_arm(WaitState::Claimed, 0) {
            // SAFETY: the timer won the header, which only this timer
            // settles, and the fiber parked on it after `begin_park`, so it
            // is parking or parked and nothing else wakes it.
            unsafe { wake(self.header.fiber(), false) };
        }
    }
}
