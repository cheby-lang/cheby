//! The blocking pool (D-690, D-2654): one process-global pool of threads,
//! started on demand, each of which ends after 10 s without a job, running
//! blocking work (standard input, file IO, name lookups, the start of a
//! child and `@blocking` externals) while the fiber that asked for it is
//! parked.
//!
//! The pool has no cap and no queue. A job is handed to an idle thread, or
//! to a thread that starts for it, and never waits for a busy one: a running
//! job may wait for what a later job does, so a job queued behind it could
//! wait for ever (D-1321, D-2654). When the system refuses the new thread,
//! [`Pool::submit`] hands that job alone back, and its own fiber's worker
//! runs it inline with D-786's mark and the hand-off, whatever other threads
//! run (D-2655).
//!
//! Each idle thread waits in a [`Seat`] of its own, and a job goes to the
//! one that became idle last (D-3200). So the threads that a burst started
//! and later calls do not need stay idle and end, also while a few calls a
//! second go on. A condition variable that all of them share wakes the one
//! that waited longest, which would keep every one of them in turn.
//!
//! A job is a Rust closure over Rust data only: its arguments were copied
//! out of Cheby values on the fiber before it was submitted, its result is
//! Rust data, and its completion state lives in an `Arc` on the heap,
//! never on the fiber's stack (D-2654). A pool thread never touches a Cheby
//! object, allocates one, runs Cheby code, flushes standard output or
//! ends the program (D-191, D-709); the fiber side
//! (`sched::blocking`) builds the Cheby values once it runs again, charged
//! to its own domain. A Rust panic inside a job is a broken invariant and
//! ends the process.
//!
//! The pool outlives every runtime: a job may complete after its fiber's
//! runtime has stopped (`sched::blocking` then wakes nothing). Its thread
//! names are `cheby-blocking`, and [`thread`] starts them.
//!
//! The pool's lock and a seat's are leaves (plan §0 'Locks'): no other lock
//! is taken under either, and no job runs under them.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

use crate::panic::fatal;

#[cfg(test)]
mod models;
#[cfg(test)]
mod tests;
mod thread;

/// How long a pool thread waits for a job before it ends (D-2654).
pub(crate) const IDLE_EXIT: Duration = Duration::from_secs(10);

/// The name of every pool thread.
pub(crate) const THREAD_NAME: &str = "cheby-blocking";

#[cfg(test)]
thread_local! {
    /// Whether this thread is one of a pool.
    static ON_POOL_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the caller runs on a pool thread, which `std` knows no name of
/// (D-3251).
#[cfg(test)]
pub(crate) fn on_pool_thread() -> bool {
    ON_POOL_THREAD.get()
}

/// A job: Rust code over Rust data that delivers its own result.
pub(crate) type Job = Box<dyn FnOnce() + Send + 'static>;

/// What [`Pool::submit`] did with a job.
#[must_use = "a job handed back must run inline (D-2655)"]
pub(crate) enum Submitted {
    /// A pool thread has it: an idle one, or one that started for it.
    Taken,
    /// The system refused the thread that the job asked for: the job, for
    /// the caller to run inline (D-2655).
    Refused(Job),
}

impl std::fmt::Debug for Submitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Taken => f.write_str("Taken"),
            Self::Refused(_) => f.write_str("Refused"),
        }
    }
}

/// What the pool's lock guards: the seats of the idle threads and the
/// thread count. It takes no lock and starts no thread itself, so the
/// `loom` models of `pool/models.rs` run these very steps.
///
/// Whoever takes a seat out of `idle` settles what its thread does next: a
/// submitter that takes it ([`Work::offer`]) puts its job there, and the
/// thread itself, once it timed out ([`Work::leave`]), ends. Both take it
/// under the pool's lock, so a job never goes to a thread that ends.
#[derive(Debug)]
struct Work<S> {
    /// The seats of the threads that wait for a job, the newest last.
    idle: VecDeque<S>,
    /// Threads started, or being started, and not ended.
    threads: usize,
}

impl<S> Work<S> {
    /// No thread.
    const fn new() -> Self {
        Self {
            idle: VecDeque::new(),
            threads: 0,
        }
    }

    /// A place for one job: the seat of the thread that became idle last,
    /// where the caller puts the job. `None` when no thread is idle, with a
    /// thread counted that the caller starts for the job (D-2654).
    fn offer(&mut self) -> Option<S> {
        let seat = self.idle.pop_back();
        if seat.is_none() {
            self.threads = self.threads.saturating_add(1);
        }
        seat
    }

    /// Takes back the count of a thread that the system refused.
    fn refused(&mut self) {
        self.threads = self.threads.saturating_sub(1);
    }

    /// The thread of `seat` waits for a job there from now on.
    fn rest(&mut self, seat: S) {
        self.idle.push_back(seat);
    }

    /// The thread whose seat `is_mine` finds has waited long enough: true
    /// when it ends. False when a submitter took its seat meanwhile: a job
    /// is on its way there, and the thread waits for it.
    fn leave(&mut self, is_mine: impl Fn(&S) -> bool) -> bool {
        // The threads that time out first are at the front.
        let Some(at) = self.idle.iter().position(is_mine) else {
            return false;
        };
        self.idle.remove(at);
        self.threads = self.threads.saturating_sub(1);
        true
    }
}

/// Where one idle thread waits for a job: room for the job that a submitter
/// hands to it.
#[derive(Default)]
struct Seat {
    /// The job, from the submitter that took the seat until its thread has
    /// it; a leaf lock.
    job: Mutex<Option<Job>>,
    /// Told once `job` is there.
    filled: Condvar,
}

impl Seat {
    /// Hands `job` to the seat's thread. The caller took the seat out of
    /// the idle ones, so no other job comes.
    fn fill(&self, job: Job) {
        *self.job.lock() = Some(job);
        self.filled.notify_one();
    }

    /// Waits for a job, at most `limit`.
    fn job_within(&self, limit: Duration) -> Option<Job> {
        let mut job = self.job.lock();
        self.filled
            .wait_while_for(&mut job, |job| job.is_none(), limit);
        job.take()
    }

    /// Waits for the job of the submitter that took the seat.
    fn job(&self) -> Job {
        let mut slot = self.job.lock();
        loop {
            if let Some(job) = slot.take() {
                return job;
            }
            self.filled.wait(&mut slot);
        }
    }
}

/// A blocking pool: the process-global one ([`Pool::global`]), or a
/// private one in tests.
pub(crate) struct Pool {
    /// The idle threads' seats and the thread count; a leaf lock.
    work: Mutex<Work<Arc<Seat>>>,
    /// How long a thread waits for a job before it ends.
    idle_exit: Duration,
    /// A test hook: the system refuses every new thread.
    #[cfg(test)]
    refuse: AtomicBool,
    /// A test hook: a new thread waits before it runs its first job.
    #[cfg(test)]
    hold: AtomicBool,
}

impl std::fmt::Debug for Pool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let work = self.work.lock();
        f.debug_struct("Pool")
            .field("threads", &work.threads)
            .field("idle", &work.idle.len())
            .finish_non_exhaustive()
    }
}

/// The process-global pool (D-690).
static GLOBAL: Pool = Pool::new(IDLE_EXIT);

impl Pool {
    /// An empty pool whose threads each end after `idle_exit` without a job.
    const fn new(idle_exit: Duration) -> Self {
        Self {
            work: Mutex::new(Work::new()),
            idle_exit,
            #[cfg(test)]
            refuse: AtomicBool::new(false),
            #[cfg(test)]
            hold: AtomicBool::new(false),
        }
    }

    /// The process-global pool, shared by every runtime (D-690).
    pub(crate) fn global() -> &'static Self {
        &GLOBAL
    }

    /// A private pool for a test, with its own idle timeout, so that its
    /// threads are not shared with the tests that run beside it. It lives
    /// for the rest of the process.
    #[cfg(test)]
    pub(crate) fn private(idle_exit: Duration) -> &'static Self {
        Box::leak(Box::new(Self::new(idle_exit)))
    }

    /// A test hook: while on, the system refuses every new thread, since
    /// each asks for a stack that no address space holds.
    #[cfg(test)]
    pub(crate) fn refuse_threads(&self, refuse: bool) {
        self.refuse.store(refuse, Ordering::SeqCst);
    }

    /// A test hook: while on, a thread that starts waits before it runs the
    /// job it was handed, as one that the system is slow to run does; at
    /// most `testing::hang`.
    #[cfg(test)]
    pub(crate) fn hold_new_threads(&self, hold: bool) {
        self.hold.store(hold, Ordering::SeqCst);
    }

    /// The threads started and not ended.
    #[cfg(test)]
    pub(crate) fn threads(&self) -> usize {
        self.work.lock().threads
    }

    /// The threads that wait for a job.
    #[cfg(test)]
    pub(crate) fn idle(&self) -> usize {
        self.work.lock().idle.len()
    }

    /// Hands `job` to an idle thread, or to a thread that starts for it
    /// (D-2654). When the system refuses that thread, the job comes back,
    /// alone (D-2655).
    pub(crate) fn submit(&'static self, job: Job) -> Submitted {
        let seat = self.work.lock().offer();
        if let Some(seat) = seat {
            seat.fill(job);
            return Submitted::Taken;
        }
        match self.start_thread(job) {
            Ok(()) => Submitted::Taken,
            Err(job) => {
                self.work.lock().refused();
                Submitted::Refused(job)
            }
        }
    }

    /// Starts a pool thread, already counted, that runs `job` first; gives
    /// the job back when the system refuses the thread.
    fn start_thread(&'static self, job: Job) -> Result<(), Job> {
        // `thread::start` drops its closure when the system refuses the
        // thread, so the job waits in a cell of its own: the new thread takes
        // it, or this one does when there is none.
        let cell = Arc::new(Mutex::new(Some(job)));
        let handed = Arc::clone(&cell);
        let take = |cell: &Mutex<Option<Job>>| {
            let Some(job) = cell.lock().take() else {
                fatal(format_args!("a blocking-pool job was taken twice"));
            };
            job
        };
        let stack = thread::STACK;
        #[cfg(test)]
        let stack = if self.refuse.load(Ordering::SeqCst) {
            // More than any address space, so the system itself refuses.
            1 << 50
        } else {
            stack
        };
        let started = thread::start(
            stack,
            Box::new(move || {
                #[cfg(test)]
                ON_POOL_THREAD.set(true);
                #[cfg(test)]
                self.held();
                let job = take(&handed);
                drop(handed);
                self.serve(job);
            }),
        );
        started.map_err(|_| take(&cell))
    }

    /// The new thread's side of [`Pool::hold_new_threads`].
    #[cfg(test)]
    fn held(&self) {
        let started = std::time::Instant::now();
        while self.hold.load(Ordering::SeqCst) && started.elapsed() < crate::sched::testing::hang()
        {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A pool thread: runs the job it started with, then those that come
    /// while it is idle, and ends once it waited [`Pool::idle_exit`] with
    /// none.
    fn serve(&self, first: Job) {
        run_job(first);
        let seat = Arc::new(Seat::default());
        loop {
            self.work.lock().rest(Arc::clone(&seat));
            let job = if let Some(job) = seat.job_within(self.idle_exit) {
                job
            } else {
                if self.work.lock().leave(|idle| Arc::ptr_eq(idle, &seat)) {
                    return;
                }
                // A submitter took the seat as the wait ran out.
                seat.job()
            };
            run_job(job);
        }
    }
}

/// Runs one job. A Rust panic in it is a broken invariant (no job raises
/// or runs Cheby code), so it ends the process rather than losing the
/// wake of the fiber that waits for it.
pub(crate) fn run_job(job: Job) {
    if catch_unwind(AssertUnwindSafe(job)).is_err() {
        fatal(format_args!("a blocking-pool job panicked"));
    }
}
