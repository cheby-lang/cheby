//! A pool thread acting for its parked fiber during a package's
//! `@blocking` foreign call (D-950, §12.7).
//!
//! A package's `@blocking` foreign function runs on the blocking pool
//! through its `cb$blk$` shim (D-683, D-818) while its fiber is parked, and
//! it may call `cheby.h`'s functions there (D-945). For the length of the
//! call the pool thread acts for the fiber through its host slot
//! (`tls.rs`'s `Host::job`, D-686): [`run_as_job`] installs the call's
//! [`FfiJob`] and makes the fiber's accounting domain the host's current
//! one, so every `cheby_ffi_` value the call builds or frees is charged to
//! the fiber's domain (`alloc::set_current_domain`), and restores both
//! once the shim returns.
//!
//! - A failed allocation on the pool thread is recorded in the job
//!   ([`FfiJob::fail`], from `alloc::out_of_memory`) and unwinds to the
//!   `cheby_ffi_` function's guard, which returns NULL; the job's later
//!   allocations return NULL without allocating, as a fiber's do under its
//!   flag (D-946). The fiber raises the `out of memory` panic when it
//!   resumes (`sched::blocking`'s `cheby_rt_blocking_call`).
//! - D-1269: each `cheby_ffi_` call on a pool thread that
//!   changes the runtime's state (an allocation, `cheby_ffi_dup`,
//!   `cheby_ffi_drop`, an output function) first enters its job under the
//!   job's short lock ([`FfiJob::enter`]): the lock covers the test of the
//!   abandoned mark and the count of calls in flight, never the call
//!   itself, so a drop function or a write that blocks never holds it. A
//!   give-up (D-815) or a halt marks every job of the runtime under the
//!   same lock ([`FfiJob::abandon`]); from then on the job's calls return
//!   NULL (allocations), do nothing (`cheby_ffi_drop`, `cheby_ffi_dup`,
//!   which returns its argument uncounted) or return -1 (output). Readers
//!   (`cheby_ffi_string_bytes`, `cheby_ffi_list_get`, …) never enter: the
//!   call's borrowed arguments stay readable.
//! - Teardown never frees a domain that an abandoned job names: the mark
//!   moves a reference to the job, and so to its domain, into a list kept
//!   until the process exits ([`ABANDONED`]), because a call that entered
//!   before the mark may still charge it, and C code may still read the
//!   borrowed arguments the parked fiber holds (D-950). D-1308 takes a
//!   job that ran inline on its own fiber off that list (below).
//! - D-1307: a call that releases the last reference to a value of a user
//!   external type frees the value's block on this thread, charged to the
//!   fiber's domain, but leaves the type's drop function to the fiber: the
//!   job keeps it with its handle ([`FfiJob::defer_drop`], from
//!   `ffi::finalize_external`), and the fiber runs it when the call
//!   returns, before anything else (`ffi::run_deferred_drops`). A job that
//!   a give-up or a halt abandoned on a pool thread never resumes its
//!   fiber, so its handles stay with it, unrun (D-815).
//!
//! A call that runs inline (no runtime, a refused pool thread, a stop that
//! gave up, D-692, D-815, D-2655) runs on its own fiber, since no fiber
//! runs another fiber's job (D-2655). It needs no job: its fiber is current
//! there, and `cheby.h` acts for it directly (D-1268).
//! D-1308: such a job is marked at its
//! registration only during a halt, and a marked job that ran inline
//! leaves the abandoned list once it is unregistered
//! ([`release_if_ran_inline`]), since no pool thread acted for it.
//!
//! The lock, the mark and teardown are modelled in loom in `ffi_models.rs`
//! (`ffi_pool_model_*`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use crate::abi::Word;
use crate::alloc::{self, Domain};
use crate::ctx::ExecCtx;
use crate::layout::ExternalDrop;
use crate::tls;

/// One package `@blocking` call's hold on its parked fiber's domain, from
/// its submit until its shim returned (module documentation).
#[derive(Debug)]
pub(crate) struct FfiJob {
    /// The per-job lock (D-950): the abandoned mark and the calls in
    /// flight. Nothing else is taken under it but [`ABANDONED`]'s leaf lock
    /// after it is released.
    state: Mutex<JobState>,
    /// The parked fiber's accounting domain, charged by the job's
    /// `cheby_ffi_` calls.
    domain: Arc<Domain>,
    /// The address of the fiber's control block, which only identifies it
    /// ([`run_as_job`]: a fiber runs no job but its own); 0 for none.
    owner: usize,
    /// Set by the pool thread when an allocation of the job failed
    /// (D-946); read by the fiber after its wake.
    failed: AtomicBool,
    /// D-1307: the drop functions, with their handles, of the values of
    /// user external types whose last reference a call of the job released
    /// on a thread acting for the parked fiber ([`FfiJob::defer_drop`]); the
    /// fiber runs them when the call returns (`ffi::run_deferred_drops`). A
    /// leaf lock, never held with another lock or across a call.
    deferred: Mutex<Vec<(ExternalDrop, Word)>>,
    /// D-1308: set by [`run_as_job`] when
    /// the job ran inline on its own fiber, so no pool thread ever acted
    /// for it ([`release_if_ran_inline`]).
    ran_inline: AtomicBool,
}

/// What the per-job lock guards.
#[derive(Debug, Default)]
struct JobState {
    /// Set once by a give-up or a halt (D-815, D-950).
    abandoned: bool,
    /// `cheby_ffi_` calls of the job entered and not left yet.
    in_call: u32,
}

/// The jobs a give-up or a halt abandoned, kept with their domains until
/// the process exits (D-950: teardown never frees a domain that an
/// abandoned job names), but for a job that ran inline on its own fiber,
/// which leaves once it is unregistered (D-1308). A leaf lock.
static ABANDONED: Mutex<Vec<Arc<FfiJob>>> = Mutex::new(Vec::new());

impl FfiJob {
    /// A job of the fiber `owner` (null for none), whose accounting domain
    /// is `domain`.
    pub(crate) fn new(domain: Arc<Domain>, owner: *const ExecCtx) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(JobState::default()),
            domain,
            owner: owner.addr(),
            failed: AtomicBool::new(false),
            deferred: Mutex::new(Vec::new()),
            ran_inline: AtomicBool::new(false),
        })
    }

    /// The parked fiber's accounting domain.
    pub(crate) fn domain(&self) -> &Arc<Domain> {
        &self.domain
    }

    /// Enters one `cheby_ffi_` call of the job under the per-job lock:
    /// false when the job is abandoned, and then the call does nothing.
    /// A call that entered calls [`FfiJob::leave`] when it is done.
    pub(crate) fn enter(&self) -> bool {
        let mut state = self.state.lock();
        if state.abandoned {
            return false;
        }
        state.in_call = state.in_call.saturating_add(1);
        true
    }

    /// Ends a call that [`FfiJob::enter`] let in.
    pub(crate) fn leave(&self) {
        let mut state = self.state.lock();
        state.in_call = state.in_call.saturating_sub(1);
    }

    /// Marks the job abandoned under the per-job lock (a give-up or a halt,
    /// D-815, D-950) and keeps it, with its domain, until the process
    /// exits, unless it ran inline on its own fiber (D-1308). Returns the
    /// number of the job's calls in flight at the mark,
    /// or `None` when it was marked already.
    pub(crate) fn abandon(self: &Arc<Self>) -> Option<u32> {
        let in_flight = {
            let mut state = self.state.lock();
            if state.abandoned {
                return None;
            }
            state.abandoned = true;
            state.in_call
        };
        ABANDONED.lock().push(Arc::clone(self));
        Some(in_flight)
    }

    /// Whether a give-up or a halt abandoned the job.
    pub(crate) fn abandoned(&self) -> bool {
        self.state.lock().abandoned
    }

    /// D-1307: keeps the drop function `drop` of a value of a user
    /// external type whose last reference a call of the job released off
    /// the parked fiber, with the value's non-NULL `handle`, for the fiber
    /// to run when the call returns (D-171, D-949). Under the leaf lock of
    /// the deferral list.
    pub(crate) fn defer_drop(&self, drop: ExternalDrop, handle: Word) {
        self.deferred.lock().push((drop, handle));
    }

    /// D-1307: takes the drop functions the job's calls left
    /// to its fiber, in the order of their releases.
    pub(crate) fn take_deferred(&self) -> Vec<(ExternalDrop, Word)> {
        std::mem::take(&mut *self.deferred.lock())
    }

    /// Records that an allocation of the job failed (D-946).
    pub(crate) fn fail(&self) {
        self.failed.store(true, Ordering::SeqCst);
    }

    /// Whether an allocation of the job failed: its later allocations
    /// return NULL, and the fiber raises `out of memory` when it resumes.
    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

/// Runs `call`, a package `@blocking` call's shim, with this thread acting
/// for the job's parked fiber (module documentation): `job` in the host
/// slot and its domain as the host's current domain, both restored after,
/// also if `call` unwinds. Where a fiber is current, the call runs inline,
/// and that fiber is the job's own (D-692, D-815, D-2655): `call` runs as
/// it is, and `cheby.h` finds the fiber itself.
pub(crate) fn run_as_job<R>(job: &Arc<FfiJob>, call: impl FnOnce() -> R) -> R {
    /// Restores the host slot's job and domain.
    struct Restore {
        job: Option<Arc<FfiJob>>,
        domain: Option<Arc<Domain>>,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            let job = self.job.take();
            replace_job(job);
            if let Some(domain) = self.domain.take() {
                alloc::set_current_domain(domain);
            }
        }
    }
    let current = tls::current_fiber();
    if !current.is_null() {
        debug_assert_eq!(
            current.addr(),
            job.owner,
            "a fiber ran another fiber's job (D-2655)"
        );
        // D-1308: no pool thread acts for this job.
        job.ran_inline.store(true, Ordering::SeqCst);
        return call();
    }
    let previous = replace_job(Some(Arc::clone(job)));
    let domain = alloc::set_current_domain(Arc::clone(job.domain()));
    let restore = Restore {
        job: previous,
        domain: Some(domain),
    };
    let result = call();
    drop(restore);
    result
}

/// The job this thread acts for, if it is a pool thread running a
/// package's `@blocking` call ([`run_as_job`]).
pub(crate) fn current_job() -> Option<Arc<FfiJob>> {
    tls::with_host(|host| host.job.try_borrow().ok().and_then(|job| job.clone())).flatten()
}

/// Puts `job` in this thread's host slot and returns the one it held. The
/// slot's cell is borrowed only for the moment of a read or this swap, never
/// across a call, so the swap always finds it free.
fn replace_job(job: Option<Arc<FfiJob>>) -> Option<Arc<FfiJob>> {
    tls::with_host(|host| {
        host.job
            .try_borrow_mut()
            .map(|mut slot| std::mem::replace(&mut *slot, job))
            .ok()
            .flatten()
    })
    .flatten()
}

/// D-1308: takes
/// `job` off the abandoned list when a give-up or a halt marked it and it
/// ran inline on its own fiber ([`run_as_job`]). D-1269 keeps an abandoned
/// job's domain because a pool thread's call may still charge it and C code
/// may still read the parked fiber's arguments; neither holds for a job
/// that no pool thread acted for, whose fiber goes on running. Called on
/// that fiber once the job is unregistered (`sched::blocking`'s
/// `unregister_ffi_job`): a mark that held the registry's lock has pushed
/// the job by then, and a later one no longer finds it. Takes the job's
/// lock, releases it, then the leaf `ABANDONED` lock (D-1269's order).
pub(crate) fn release_if_ran_inline(job: &Arc<FfiJob>) {
    if !job.ran_inline.load(Ordering::SeqCst) || !job.abandoned() {
        return;
    }
    ABANDONED.lock().retain(|known| !Arc::ptr_eq(known, job));
}

/// Whether an abandoned job keeps `domain` for the rest of the process
/// (tests only).
#[cfg(test)]
pub(crate) fn keeps_domain(domain: &Arc<Domain>) -> bool {
    ABANDONED
        .lock()
        .iter()
        .any(|job| Arc::ptr_eq(job.domain(), domain))
}

/// How many jobs of the fiber whose control block is at `owner` the
/// abandoned list keeps (tests only).
#[cfg(test)]
pub(crate) fn abandoned_by(owner: usize) -> usize {
    ABANDONED
        .lock()
        .iter()
        .filter(|job| job.owner == owner)
        .count()
}

#[cfg(test)]
#[path = "ffi_pool_tests.rs"]
mod tests;
