//! `loom` models of the blocking pool: a job's way to a thread (D-2654,
//! D-2655, D-3200, `pool/mod.rs`), and the hand-off between the fiber and
//! the pool thread (survey-io §3.2, `sched/blocking.rs`).
//!
//! The hand-off: a fiber stores `PARKING`, marks itself (D-786's
//! mark), submits its job and switches away, and its worker ends the
//! park; a pool thread takes the job, stores the result, clears the mark
//! and wakes the fiber. Whatever the interleaving: the wake is never lost
//! (the fiber is scheduled once the job returned), it happens exactly once,
//! the mark is clear and the result stored when the fiber is scheduled,
//! and a completion that finds the runtime stopping wakes nothing.
//!
//! These models are the protocol, not the runtime's code: `loom` atomics for
//! the fiber's state word and its mark, a `loom` mutex and condition
//! variable for the way to the pool thread (one job slot), and a counter for the
//! fiber's entries into a run queue (`Shared::schedule`). loom 0.7 needs no
//! `--cfg loom`, so the models build with plain `cargo nextest run`:
//!
//! ```text
//! cargo nextest run -p cheby_runtime pool::models
//! ```
//!
//! | Model step                    | Mirrors (path under `crates/cheby_runtime/src/`, function)          |
//! | ----------------------------- | ------------------------------------------------------------------- |
//! | `Fiber::submit_and_park`      | `sched/blocking.rs` `on_pool` (`begin_park`, mark, submit, `park`)  |
//! | `Fiber::end_park`             | `sched/worker.rs` `Worker::parked`                                  |
//! | `Pool::serve`                 | `pool/mod.rs` `Pool::serve`, then `sched/blocking.rs` `complete`    |
//! | `Fiber::wake`                 | `sched/mod.rs` `wake` (`PARKED -> RUNNABLE`, `PARKING -> PARKING_WOKEN`) |
//! | `Fiber::schedule`             | `sched/mod.rs` `Shared::schedule`                                   |
//!
//! Two `#[should_panic]` twins show the models can fail: one whose fiber
//! stores `PARKING` only after it submitted (the job may complete while the
//! fiber still runs, and the wake is lost), and one whose pool thread clears
//! the mark after the wake (a scheduled fiber is still marked, so a
//! teardown would skip it).
//!
//! A third model checks a worker's exit at a stop against a completion
//! (`sched/worker.rs` `Worker::run`, `sched/blocking.rs` `holds_stop` and
//! `leave`, D-815): the worker runs the fiber the
//! completion queues before it ends. Its two twins (a completion that
//! lowers the count before it queues, a worker that ends without looking
//! again) strand the fiber.
//!
//! # A job's way to a thread
//!
//! The last models run the runtime's own steps, `pool/mod.rs`'s [`Work`],
//! under a `loom` mutex, so a change of those steps can fail them. The seats,
//! the threads and the jobs are the model's.
//!
//! | Model step      | Mirrors (`pool/mod.rs`)                                  |
//! | --------------- | ------------------------------------------------------- |
//! | `Hand::submit`  | `Pool::submit`, `Pool::start_thread`, `Seat::fill`      |
//! | `Hand::serve`   | `Pool::serve`, `Seat::job_within`, `Seat::job`          |
//! | `Slot::expired` | the timeout of `Seat::job_within`                       |
//!
//! In the first model one thread is idle, or about to be, and a job comes
//! while the thread's wait runs out, at any moment. In the second a thread
//! submits two jobs to a pool of no thread, and the first waits for what the
//! second does (D-1321). In the third two threads submit those jobs at once,
//! the wait of the one idle thread runs out, and the system refuses every
//! new thread: a job that finds no idle thread runs on its submitter. Whatever the interleaving: every job runs,
//! once; no seat gets two jobs; every thread ends once its time ran out, and
//! the counts end at 0. A lost job or wake shows as threads that all wait
//! (`Hand::wait`).
//!
//! The `#[should_panic]` twins: a thread that timed out ends although a
//! submitter took its seat; a submitter that looks at the newest seat and
//! leaves it there; a submitter that puts the job in the seat and does not
//! tell its thread; and D-817's rule, which leaves a refused job to a busy
//! thread.

use loom::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use loom::sync::{Arc, Condvar, Mutex};
use loom::thread;

use super::Work;

/// The fiber states the hand-off uses, as `sched/fiber.rs` numbers them.
mod state {
    pub(super) const RUNNABLE: u8 = 0;
    pub(super) const RUNNING: u8 = 1;
    pub(super) const PARKING: u8 = 2;
    pub(super) const PARKING_WOKEN: u8 = 3;
    pub(super) const PARKED: u8 = 4;
}

/// Which variant of the protocol a model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variant {
    /// The runtime's protocol.
    Runtime,
    /// The twin that stores `PARKING` after submitting.
    ParkAfterSubmit,
    /// The twin that clears the mark after the wake.
    ClearAfterWake,
}

/// One fiber waiting on one job.
struct Fiber {
    state: AtomicU8,
    /// D-786's mark.
    blocking: AtomicBool,
    /// The job's result.
    result: Mutex<Option<u32>>,
    /// Entries into a run queue.
    scheduled: AtomicUsize,
    /// The runtime stops or halts (`Shared::stopping`).
    stopping: AtomicBool,
}

impl Fiber {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(state::RUNNING),
            blocking: AtomicBool::new(false),
            result: Mutex::new(None),
            scheduled: AtomicUsize::new(0),
            stopping: AtomicBool::new(false),
        }
    }

    /// `Shared::schedule`: the fiber enters a run queue. It must be
    /// unmarked and its result stored.
    fn schedule(&self) {
        assert!(
            !self.blocking.load(Ordering::SeqCst),
            "a scheduled fiber is still marked as blocked"
        );
        assert!(
            self.result.lock().unwrap().is_some(),
            "a fiber was scheduled before its result"
        );
        self.scheduled.fetch_add(1, Ordering::SeqCst);
    }

    /// `sched::wake`, from the pool thread (no worker: the global queue).
    fn wake(&self) {
        let mut current = self.state.load(Ordering::SeqCst);
        loop {
            let next = match current {
                state::PARKED => state::RUNNABLE,
                state::PARKING => state::PARKING_WOKEN,
                // A fiber that still runs: the wake does nothing (the
                // twin's lost wake).
                _ => return,
            };
            match self
                .state
                .compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(seen) => current = seen,
            }
        }
        if current == state::PARKED {
            self.schedule();
        }
    }

    /// The fiber's side up to the switch: `PARKING`, the mark, the submit.
    fn submit_and_park(&self, pool: &Pool, variant: Variant) {
        if variant != Variant::ParkAfterSubmit {
            self.state.store(state::PARKING, Ordering::SeqCst);
        }
        self.blocking.store(true, Ordering::SeqCst);
        pool.submit();
        if variant == Variant::ParkAfterSubmit {
            // `park`'s own `RUNNING -> PARKING`.
            let _ = self.state.compare_exchange(
                state::RUNNING,
                state::PARKING,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
        }
    }

    /// `Worker::parked`, after the switch.
    fn end_park(&self) {
        match self.state.compare_exchange(
            state::PARKING,
            state::PARKED,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => {}
            Err(state::PARKING_WOKEN) => {
                self.state.store(state::RUNNABLE, Ordering::SeqCst);
                self.schedule();
            }
            Err(other) => panic!("a parking fiber was in the state {other}"),
        }
    }
}

/// The pool's queue with one job slot.
#[derive(Default)]
struct Pool {
    queued: Mutex<bool>,
    work: Condvar,
}

impl Pool {
    fn submit(&self) {
        *self.queued.lock().unwrap() = true;
        self.work.notify_one();
    }

    /// A pool thread: takes the job, runs it, completes it.
    fn serve(&self, fiber: &Fiber, variant: Variant) {
        let mut queued = self.queued.lock().unwrap();
        while !*queued {
            queued = self.work.wait(queued).unwrap();
        }
        *queued = false;
        drop(queued);
        // The job, then its completion.
        *fiber.result.lock().unwrap() = Some(42);
        if variant != Variant::ClearAfterWake {
            fiber.blocking.store(false, Ordering::SeqCst);
        }
        if !fiber.stopping.load(Ordering::SeqCst) {
            fiber.wake();
        }
        if variant == Variant::ClearAfterWake {
            fiber.blocking.store(false, Ordering::SeqCst);
        }
    }
}

/// At most three preemptions per execution, the loom documentation's
/// advice.
fn explore(f: impl Fn() + Sync + Send + 'static) {
    let mut builder = loom::model::Builder::new();
    if builder.preemption_bound.is_none() {
        builder.preemption_bound = Some(3);
    }
    builder.check(f);
}

/// One fiber, one pool thread: the fiber is scheduled exactly once, after
/// its result and with its mark clear. With `stopping`, a host has begun
/// to stop the runtime first, and nothing is scheduled.
fn hand_off(variant: Variant, stopping: bool) {
    explore(move || {
        let fiber = Arc::new(Fiber::new());
        fiber.stopping.store(stopping, Ordering::SeqCst);
        let pool = Arc::new(Pool::default());
        let server = {
            let (fiber, pool) = (Arc::clone(&fiber), Arc::clone(&pool));
            thread::spawn(move || pool.serve(&fiber, variant))
        };
        fiber.submit_and_park(&pool, variant);
        fiber.end_park();
        server.join().unwrap();
        let expected = usize::from(!stopping);
        assert_eq!(
            fiber.scheduled.load(Ordering::SeqCst),
            expected,
            "the fiber was scheduled a wrong number of times (a lost or double wake)"
        );
        assert!(
            !fiber.blocking.load(Ordering::SeqCst),
            "the mark stayed set"
        );
    });
}

#[test]
fn pool_model_the_completion_wakes_once_after_clearing_the_mark() {
    hand_off(Variant::Runtime, false);
}

#[test]
fn pool_model_a_completion_after_the_stop_wakes_nothing() {
    hand_off(Variant::Runtime, true);
}

#[test]
#[should_panic(expected = "a lost or double wake")]
fn pool_model_twin_parking_after_the_submit_loses_the_wake() {
    hand_off(Variant::ParkAfterSubmit, false);
}

#[test]
#[should_panic(expected = "still marked as blocked")]
fn pool_model_twin_clearing_the_mark_after_the_wake_is_caught() {
    hand_off(Variant::ClearAfterWake, false);
}

/// Which variant of the stop's exit a model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopVariant {
    /// The runtime's protocol.
    Runtime,
    /// The twin whose completion lowers the count before it queues.
    CountFirst,
    /// The twin whose worker ends without looking again.
    NoSecondLook,
}

/// A worker's exit at a stop against one pool completion
/// (`sched/worker.rs` `Worker::run`'s stop exit, `sched/blocking.rs`
/// `holds_stop` and `leave`, D-815): one fiber waits
/// on the pool when the stop flag is already set. The completion queues
/// the fiber and then lowers the count; the worker does not end while the
/// count is above 0, and after it reads 0 it looks once more. Whatever the
/// interleaving, the worker runs the fiber before it ends: no fiber is
/// stranded in a queue that no worker looks at. Each twin can strand it.
fn stop_exit(variant: StopVariant) {
    explore(move || {
        let waiting = Arc::new(AtomicUsize::new(1));
        let queued = Arc::new(AtomicBool::new(false));
        let completion = {
            let (waiting, queued) = (Arc::clone(&waiting), Arc::clone(&queued));
            thread::spawn(move || {
                if variant == StopVariant::CountFirst {
                    waiting.fetch_sub(1, Ordering::SeqCst);
                    queued.store(true, Ordering::SeqCst);
                } else {
                    queued.store(true, Ordering::SeqCst);
                    waiting.fetch_sub(1, Ordering::SeqCst);
                }
            })
        };
        // The worker's loop at the stop: look for a fiber, then the exit.
        // (The look is a load: loom 0.7's `swap` can miss a store that
        // happens before it, which C++'s coherence rules forbid.)
        let mut looked = variant == StopVariant::NoSecondLook;
        let ran = loop {
            if queued.load(Ordering::SeqCst) {
                break true;
            }
            if waiting.load(Ordering::SeqCst) > 0 {
                looked = variant == StopVariant::NoSecondLook;
                thread::yield_now();
                continue;
            }
            if !looked {
                looked = true;
                continue;
            }
            break false;
        };
        completion.join().unwrap();
        assert!(ran, "a fiber queued by a pool completion was stranded");
    });
}

#[test]
fn pool_model_a_stop_runs_the_fiber_its_completion_queues() {
    stop_exit(StopVariant::Runtime);
}

#[test]
#[should_panic(expected = "was stranded")]
fn pool_model_twin_lowering_the_count_first_strands_the_fiber() {
    stop_exit(StopVariant::CountFirst);
}

#[test]
#[should_panic(expected = "was stranded")]
fn pool_model_twin_ending_without_a_second_look_strands_the_fiber() {
    stop_exit(StopVariant::NoSecondLook);
}

/// Which variant of a job's way to a thread a model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandVariant {
    /// The runtime's protocol.
    Runtime,
    /// The twin whose thread ends once it timed out, whatever `leave` says.
    EndsAnyway,
    /// The twin whose submitter leaves the seat it chose among the idle ones.
    LeavesTheSeat,
    /// The twin whose submitter does not tell the thread of the job.
    Silent,
    /// D-817's rule: a refused job waits for a thread that runs.
    QueuesTheRefused,
}

/// The prefix of every broken rule, since a twin may break more than one.
const BROKEN: &str = "a job's way to a thread broke a rule";

/// A seat (`pool/mod.rs`'s `Seat`), whose job is a number.
#[derive(Default)]
struct Slot {
    job: Option<usize>,
    /// Its thread was told of the job (`Seat::filled`).
    told: bool,
    /// Its thread's waits run out from now on.
    expired: bool,
}

/// The job that waits for [`SIGNALS`], and the job it waits for.
const WAITS: usize = 0;
/// See [`WAITS`].
const SIGNALS: usize = 1;

/// What the threads of a hand-over model share, under one lock. The pool's
/// lock and a seat's are never held together, so each hold of one of them is
/// one hold of this lock.
struct World {
    work: Work<usize>,
    slots: [Slot; 3],
    /// D-817's place behind the busy threads
    /// ([`HandVariant::QueuesTheRefused`]).
    behind: Option<usize>,
    /// [`SIGNALS`] ran.
    signal: bool,
    /// How often each job ran.
    ran: [usize; 2],
    /// The model's threads that have not ended, and those of them that found
    /// nothing to do since the last change.
    alive: usize,
    asleep: usize,
}

/// The pool of the hand-over models. A thread is named by its seat: 0 is
/// the thread that is there from the start, and the one that starts for the
/// job `j` has the seat `j + 1`.
struct Hand {
    world: Mutex<World>,
    changed: Condvar,
    /// The system refuses every new thread.
    refuse: bool,
    variant: HandVariant,
    started: Mutex<Vec<thread::JoinHandle<()>>>,
}

impl Hand {
    /// The pool of `case`, whose thread is about to be idle, and its
    /// submitters.
    fn new(case: Case, variant: HandVariant) -> Arc<Self> {
        let mut work = Work::new();
        work.threads = usize::from(case.idle);
        let submitters: usize = if case.jobs == Jobs::AtOnce { 2 } else { 1 };
        let slot = |expired| Slot {
            expired,
            ..Slot::default()
        };
        Arc::new(Self {
            world: Mutex::new(World {
                work,
                slots: [slot(case.expired), slot(false), slot(false)],
                behind: None,
                signal: false,
                ran: [0, 0],
                alive: submitters.saturating_add(usize::from(case.idle)),
                asleep: 0,
            }),
            changed: Condvar::new(),
            refuse: case.refuse,
            variant,
            started: Mutex::new(Vec::new()),
        })
    }

    /// One hold of a lock that changes nothing a thread waits for.
    fn look<T>(&self, step: impl FnOnce(&mut World) -> T) -> T {
        step(&mut self.world.lock().unwrap())
    }

    /// One hold of a lock, which may give a waiting thread its turn.
    fn change<T>(&self, step: impl FnOnce(&mut World) -> T) -> T {
        let mut world = self.world.lock().unwrap();
        let result = step(&mut world);
        // Under the lock: a thread that waits after this change and before
        // the wake would count twice.
        world.asleep = 0;
        self.changed.notify_all();
        result
    }

    /// Waits until `ready` gives something. Once every thread that has not
    /// ended waits and none is ready, a job or a wake was lost.
    fn wait<T>(&self, ready: impl Fn(&mut World) -> Option<T>) -> T {
        let mut world = self.world.lock().unwrap();
        loop {
            if let Some(result) = ready(&mut world) {
                return result;
            }
            world.asleep = world.asleep.saturating_add(1);
            let stuck = world.asleep == world.alive;
            if stuck {
                drop(world);
                panic!("{BROKEN}: every thread waits for ever");
            }
            world = self.changed.wait(world).unwrap();
        }
    }

    fn end(&self) {
        self.change(|world| world.alive = world.alive.saturating_sub(1));
    }

    fn run(&self, job: usize) {
        if job == WAITS {
            self.wait(|world| world.signal.then_some(()));
        }
        self.change(|world| {
            world.signal |= job == SIGNALS;
            world.ran[job] = world.ran[job].saturating_add(1);
        });
    }

    fn submit(pool: &Arc<Self>, job: usize) {
        let seat = pool.look(|world| {
            let seat = world.work.offer();
            if let (Some(seat), HandVariant::LeavesTheSeat) = (seat, pool.variant) {
                world.work.rest(seat);
            }
            seat
        });
        if let Some(seat) = seat {
            let before = pool.change(|world| {
                let slot = &mut world.slots[seat];
                slot.told = pool.variant != HandVariant::Silent;
                slot.job.replace(job)
            });
            assert!(before.is_none(), "{BROKEN}: a seat got two jobs");
            return;
        }
        if !pool.refuse {
            pool.look(|world| world.alive = world.alive.saturating_add(1));
            let started = Arc::clone(pool);
            let thread = thread::spawn(move || {
                started.run(job);
                started.serve(job.saturating_add(1));
                started.end();
            });
            pool.started.lock().unwrap().push(thread);
            return;
        }
        let queued = pool.look(|world| {
            world.work.refused();
            let queued = pool.variant == HandVariant::QueuesTheRefused && world.work.threads > 0;
            if queued {
                world.behind = Some(job);
            }
            queued
        });
        if !queued {
            pool.run(job);
        }
    }

    /// `Pool::serve` after the first job.
    fn serve(&self, seat: usize) {
        loop {
            // D-817's rule: a thread that is done with a job looks there.
            if self.variant == HandVariant::QueuesTheRefused
                && let Some(job) = self.look(|world| world.behind.take())
            {
                self.run(job);
                continue;
            }
            self.look(|world| world.work.rest(seat));
            // `Seat::job_within`: the job, or `None` when the time ran out.
            let job = self.wait(|world| {
                let slot = &mut world.slots[seat];
                (slot.told || slot.expired).then(|| {
                    slot.told = false;
                    slot.job.take()
                })
            });
            let job = if let Some(job) = job {
                job
            } else {
                let ends = self.look(|world| world.work.leave(|idle| *idle == seat));
                if ends || self.variant == HandVariant::EndsAnyway {
                    return;
                }
                // `Seat::job`.
                self.wait(|world| world.slots[seat].job.take())
            };
            self.run(job);
        }
    }
}

/// The jobs of a hand-over model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Jobs {
    /// [`SIGNALS`] alone.
    One,
    /// One thread submits [`WAITS`], then [`SIGNALS`].
    InTurn,
    /// One thread submits [`WAITS`] while another submits [`SIGNALS`].
    AtOnce,
}

/// What a hand-over model starts from.
#[derive(Clone, Copy, Debug)]
struct Case {
    jobs: Jobs,
    /// Whether a thread is idle, or about to be; else the pool has none.
    idle: bool,
    /// Whether the time of the idle thread's wait may run out from the
    /// start: its look at the seat, which comes whenever `loom` runs it, is
    /// then the timeout. Else it runs out once the jobs are done.
    expired: bool,
    /// Whether the system refuses every new thread.
    refuse: bool,
}

/// One or two jobs, and a pool of at most one thread.
fn hand_over(case: Case, variant: HandVariant) {
    explore(move || {
        let pool = Hand::new(case, variant);
        let idle = case.idle.then(|| {
            let pool = Arc::clone(&pool);
            thread::spawn(move || {
                pool.serve(0);
                pool.end();
            })
        });
        let other = (case.jobs == Jobs::AtOnce).then(|| {
            let pool = Arc::clone(&pool);
            thread::spawn(move || {
                Hand::submit(&pool, SIGNALS);
                pool.end();
            })
        });
        if case.jobs != Jobs::One {
            Hand::submit(&pool, WAITS);
        }
        if case.jobs != Jobs::AtOnce {
            Hand::submit(&pool, SIGNALS);
        }
        let expected = [usize::from(case.jobs != Jobs::One), 1];
        // The jobs run before any other wait runs out, which would have a
        // thread look for a job that nobody told it of.
        pool.wait(|world| {
            let done = world
                .ran
                .iter()
                .zip(expected)
                .all(|(ran, jobs)| *ran >= jobs);
            done.then_some(())
        });
        pool.change(|world| {
            for slot in &mut world.slots {
                slot.expired = true;
            }
        });
        pool.wait(|world| (world.alive == 1).then_some(()));
        let started = std::mem::take(&mut *pool.started.lock().unwrap());
        for thread in idle.into_iter().chain(other).chain(started) {
            thread.join().unwrap();
        }
        let (ran, threads, idle) = pool.look(|world| {
            let work = &world.work;
            (world.ran, work.threads, work.idle.len())
        });
        assert_eq!(ran, expected, "{BROKEN}: a job did not run once");
        assert_eq!((threads, idle), (0, 0), "{BROKEN}: a count was left");
    });
}

/// One job against the idle thread's exit.
const EXIT: Case = Case {
    jobs: Jobs::One,
    idle: true,
    expired: true,
    refuse: false,
};

/// One job for the idle thread, whose time runs out only afterwards.
const REST: Case = Case {
    jobs: Jobs::One,
    idle: true,
    expired: false,
    refuse: false,
};

/// Two jobs in turn, the first waiting for the second, and no thread yet.
const PAIR: Case = Case {
    jobs: Jobs::InTurn,
    idle: false,
    expired: false,
    refuse: false,
};

/// The two jobs at once against the idle thread's exit, with every new
/// thread refused.
const REFUSED: Case = Case {
    jobs: Jobs::AtOnce,
    idle: true,
    expired: true,
    refuse: true,
};

#[test]
fn pool_model_a_hand_over_races_with_an_idle_exit() {
    hand_over(EXIT, HandVariant::Runtime);
}

#[test]
fn pool_model_a_job_never_waits_behind_the_one_that_waits_for_it() {
    hand_over(PAIR, HandVariant::Runtime);
}

#[test]
fn pool_model_a_refusal_races_with_an_idle_exit() {
    hand_over(REFUSED, HandVariant::Runtime);
}

#[test]
#[should_panic(expected = "every thread waits for ever")]
fn pool_model_twin_a_thread_that_ends_anyway_loses_the_job() {
    hand_over(EXIT, HandVariant::EndsAnyway);
}

#[test]
#[should_panic(expected = "a count was left")]
fn pool_model_twin_a_seat_left_among_the_idle_ones_is_there_twice() {
    hand_over(REST, HandVariant::LeavesTheSeat);
}

#[test]
#[should_panic(expected = "every thread waits for ever")]
fn pool_model_twin_a_job_nobody_is_told_of_waits() {
    hand_over(REST, HandVariant::Silent);
}

#[test]
#[should_panic(expected = "every thread waits for ever")]
fn pool_model_twin_a_refused_job_behind_a_busy_thread_waits_for_ever() {
    hand_over(REFUSED, HandVariant::QueuesTheRefused);
}
