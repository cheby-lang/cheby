//! `loom` models of the monitor's move of the fiber in a busy worker's
//! runnext slot (D-2653, D-2746): its take against the worker's, its gate
//! against the worker's last look at a stop, and its wake against a
//! searcher that gives up.
//!
//! The slot belongs to its worker: the fiber that runs there puts a fiber
//! in it when it wakes or spawns one (`WorkerShared::put_next`, which
//! hands the fiber it held to the local deque), and the worker takes it in
//! its search (`Worker::find_runnable`), before a blocking call
//! (`hand_off_before_blocking`) and when it retires (`Worker::leave`).
//! The monitor takes from it too, from a worker that has run one fiber for
//! 10 ms, and pushes what it took to the global queue. Every change of the
//! slot is a swap, so a fiber put there is taken exactly once: by the
//! worker or by the monitor, never by both and never by neither. Model (1)
//! checks that with the worker putting a second fiber over the first while
//! it takes and the monitor takes; its twin takes with a load and a store,
//! which loses a fiber or places one twice.
//!
//! The monitor makes the move under the worker's gate, with the worker's
//! `looking` flag set, as it asks for the yield. A worker whose fiber
//! switches back clears `running` and then waits for the gate while the
//! flag is set (`WorkerShared::wait_for_monitor`), a Dekker pair of
//! sequentially consistent accesses. So the worker's next look finds the
//! moved fiber, and a stop, which ends a worker after a look that finds
//! nothing, cannot end it between the monitor's swap and its push. Model
//! (2) checks that with the worker's last look at a stop; its twin moves
//! after the gate is released, and the fiber is left in the global queue
//! with no worker.
//!
//! The monitor then wakes a parked worker if nobody searches
//! (`Shared::notify_parked`): it pushes, then reads the idle state, with
//! a sequentially consistent fence between. A searcher that finds nothing
//! and parks lowers the searching count and, as the last searcher, reads
//! the global queue again (`Worker::park`). Model (3) checks that the
//! moved fiber is then taken or a worker is woken for it; its twin reads
//! the idle state before it pushes, and the wake is lost.
//!
//! Each model is the protocol, not the runtime's code: `loom` atomics and
//! mutexes stand for the slot, the queues, the gate, the flags and the idle
//! word. The runtime's accesses to the flags and the idle word are
//! sequentially consistent, which loom does not check (it treats a
//! `SeqCst` store as a release store), so each side of models (2) and (3)
//! has a `SeqCst` fence between its write and its read, as
//! `sched/park_models.rs`' model (4) has. loom 0.7 needs no `--cfg loom`,
//! so the models build with plain `cargo nextest run`:
//!
//! ```text
//! cargo nextest run -p cheby_runtime sched::retake_models
//! ```
//!
//! loom runs each model on generator coroutines that switch stacks, so
//! every model is ignored on Windows, like the fiber tests.
//!
//! | Model step              | Mirrors (path under `crates/cheby_runtime/src/`, function)                        |
//! | ----------------------- | --------------------------------------------------------------------------------- |
//! | `Slot::put`             | `sched/worker.rs` `WorkerShared::put_next`, from `sched/mod.rs` `Shared::place` |
//! | `Slot::take`            | `sched/worker.rs` `WorkerShared::take_next`                                       |
//! | the monitor's take      | `sched/monitor.rs` `retake`                                                       |
//! | model 2: the monitor    | `sched/monitor.rs` `main` (the gate, `looking`, `running`), then `retake`         |
//! | model 2: the worker     | `sched/worker.rs` `Worker::run_fiber` (`wait_for_monitor`), then `Worker::run`    |
//! | `Idle::give_up`         | `sched/idle.rs` `Idle::transition_worker_to_parked`, from `Worker::park`          |
//! | `Idle::notify`          | `sched/mod.rs` `Shared::notify_parked`, `sched/idle.rs` `Idle::worker_to_notify` |

use loom::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};
use loom::sync::{Arc, Mutex};
use loom::thread;

/// An empty slot.
const EMPTY: usize = 0;
/// The fiber the slot holds at the start.
const OLD: usize = 1;
/// The fiber the running fiber wakes into the slot.
const NEW: usize = 2;

/// How the monitor empties the slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Take {
    /// A swap (the runtime's).
    Swap,
    /// A load, then a store of the empty slot: the twin.
    LoadThenStore,
}

/// A worker's runnext slot, and where its fibers can end up.
struct Slot {
    next: AtomicUsize,
    /// The worker's local deque, where a put hands the fiber it replaced.
    local: Mutex<Vec<usize>>,
    /// The fibers the worker took from the slot and ran.
    ran: Mutex<Vec<usize>>,
    /// The global queue.
    global: Mutex<Vec<usize>>,
}

impl Slot {
    fn new(held: usize) -> Self {
        Self {
            next: AtomicUsize::new(held),
            local: Mutex::new(Vec::new()),
            ran: Mutex::new(Vec::new()),
            global: Mutex::new(Vec::new()),
        }
    }

    /// `put_next`: the slot takes `fiber`, and the fiber it held goes to
    /// the local deque.
    fn put(&self, fiber: usize) {
        let old = self.next.swap(fiber, Ordering::AcqRel);
        if old != EMPTY {
            self.local.lock().unwrap().push(old);
        }
    }

    /// `take_next`.
    fn take(&self) -> usize {
        self.next.swap(EMPTY, Ordering::AcqRel)
    }

    /// The monitor's move: takes the slot's fiber and pushes it to the
    /// global queue.
    fn retake(&self, take: Take) {
        let fiber = match take {
            Take::Swap => self.take(),
            Take::LoadThenStore => {
                let fiber = self.next.load(Ordering::Acquire);
                self.next.store(EMPTY, Ordering::Release);
                fiber
            }
        };
        if fiber != EMPTY {
            self.global.lock().unwrap().push(fiber);
        }
    }

    /// How many times `fiber` was placed: in the slot, the local deque,
    /// the global queue or run.
    fn count(&self, fiber: usize) -> usize {
        let mut places = vec![self.next.load(Ordering::Acquire)];
        places.extend(self.local.lock().unwrap().iter());
        places.extend(self.ran.lock().unwrap().iter());
        places.extend(self.global.lock().unwrap().iter());
        places.iter().filter(|&&f| f == fiber).count()
    }
}

/// At most three preemptions per execution, the loom documentation's
/// advice; these small models are exhaustive within it.
fn explore(f: impl Fn() + Sync + Send + 'static) {
    let mut builder = loom::model::Builder::new();
    if builder.preemption_bound.is_none() {
        builder.preemption_bound = Some(3);
    }
    builder.check(f);
}

/// Model (1): the slot holds `OLD`. On the worker, the running fiber wakes
/// `NEW` into the slot and parks, and the worker takes the slot's fiber and
/// runs it; meanwhile the monitor moves the slot's fiber. Whatever the
/// interleaving, each fiber is in exactly one place at the end.
fn take_against_take(take: Take) {
    explore(move || {
        let slot = Arc::new(Slot::new(OLD));
        let monitor = {
            let slot = Arc::clone(&slot);
            thread::spawn(move || slot.retake(take))
        };
        slot.put(NEW);
        let fiber = slot.take();
        if fiber != EMPTY {
            slot.ran.lock().unwrap().push(fiber);
        }
        monitor.join().unwrap();
        for fiber in [OLD, NEW] {
            assert_eq!(slot.count(fiber), 1, "fiber {fiber} lost or placed twice");
        }
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn retake_model_1_the_monitor_and_the_worker_take_each_fiber_once() {
    take_against_take(Take::Swap);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "lost or placed twice")]
fn retake_model_1_twin_a_load_and_a_store_lose_or_double_a_fiber() {
    take_against_take(Take::LoadThenStore);
}

/// The idle word of two workers: how many search, and whether the other
/// worker is in the parked list, under the list's lock.
struct Idle {
    searching: AtomicUsize,
    parked: Mutex<bool>,
    /// Set when a notify takes the parked worker out of the list.
    woken: AtomicBool,
}

impl Idle {
    /// `transition_worker_to_parked` for the last searcher: lowers the
    /// count and registers the worker as parked; returns whether it was the
    /// last searcher.
    fn give_up(&self) -> bool {
        let mut parked = self.parked.lock().unwrap();
        let previous = self.searching.fetch_sub(1, Ordering::SeqCst);
        *parked = true;
        previous == 1
    }

    /// `worker_to_notify` and the unpark: wakes the parked worker if
    /// nobody searches.
    fn notify(&self) {
        if self.searching.load(Ordering::SeqCst) != 0 {
            return;
        }
        let mut parked = self.parked.lock().unwrap();
        if self.searching.load(Ordering::SeqCst) == 0 && *parked {
            *parked = false;
            self.woken.store(true, Ordering::SeqCst);
        }
    }
}

/// Where the monitor reads the idle word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    /// After it pushed the fiber (the runtime's).
    PushThenNotify,
    /// Before: the twin.
    NotifyThenPush,
}

/// Model (3): the monitor moves a fiber to the global queue and notifies,
/// while the other worker, the last searcher, finds the global queue
/// empty and parks. At the end the fiber was taken by the searcher's
/// second look, or the parked worker was woken for it.
fn move_against_give_up(order: Order) {
    explore(move || {
        let global = Arc::new(Mutex::new(Vec::<usize>::new()));
        let idle = Arc::new(Idle {
            searching: AtomicUsize::new(1),
            parked: Mutex::new(false),
            woken: AtomicBool::new(false),
        });
        let monitor = {
            let (global, idle) = (Arc::clone(&global), Arc::clone(&idle));
            thread::spawn(move || {
                if order == Order::NotifyThenPush {
                    fence(Ordering::SeqCst);
                    idle.notify();
                }
                global.lock().unwrap().push(NEW);
                if order == Order::PushThenNotify {
                    fence(Ordering::SeqCst);
                    idle.notify();
                }
            })
        };
        // The searcher's first look found the global queue empty, or took
        // the fiber, which ends its search.
        let first = global.lock().unwrap().pop();
        let taken = first.is_some() || {
            let last = idle.give_up();
            fence(Ordering::SeqCst);
            // As the last searcher, it looks again and takes what it finds
            // itself.
            last && global.lock().unwrap().pop().is_some()
        };
        monitor.join().unwrap();
        let queued = !global.lock().unwrap().is_empty();
        assert!(
            taken || !queued || idle.woken.load(Ordering::SeqCst),
            "lost wake"
        );
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn retake_model_3_a_moved_fiber_is_taken_or_wakes_a_worker() {
    move_against_give_up(Order::PushThenNotify);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "lost wake")]
fn retake_model_3_twin_a_notify_before_the_push_loses_the_wake() {
    move_against_give_up(Order::NotifyThenPush);
}

/// Where the monitor makes the move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// Under the worker's gate, with `looking` set (the runtime's).
    Under,
    /// After it released the gate: the twin.
    After,
}

/// The worker's side of model (2): the fiber it ran switches back, it
/// clears `running` and waits for a look in progress, then makes its last
/// look, in the slot and then the global queue, as at a stop, where it
/// ends when the look finds nothing.
struct Worker {
    running: AtomicBool,
    looking: AtomicBool,
    gate: Mutex<()>,
    slot: Slot,
}

impl Worker {
    /// `run_fiber` after the switch back: `running` cleared, then
    /// `wait_for_monitor`.
    fn fiber_switched_back(&self) {
        self.running.store(false, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        if self.looking.load(Ordering::SeqCst) {
            drop(self.gate.lock().unwrap());
        }
    }

    /// The worker's last look: what it finds in its slot or the global
    /// queue.
    fn last_look(&self) -> Option<usize> {
        let fiber = self.slot.take();
        if fiber != EMPTY {
            return Some(fiber);
        }
        self.slot.global.lock().unwrap().pop()
    }

    /// The monitor's look: under the gate, `looking` set, then `running`
    /// read; a running fiber is asked to yield and, at `Gate::Under`, the
    /// slot's fiber moves before the gate is released.
    fn look(&self, gate: Gate) {
        let guard = self.gate.lock().unwrap();
        self.looking.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let running = self.running.load(Ordering::SeqCst);
        if running && gate == Gate::Under {
            self.slot.retake(Take::Swap);
        }
        self.looking.store(false, Ordering::SeqCst);
        drop(guard);
        if running && gate == Gate::After {
            self.slot.retake(Take::Swap);
        }
    }
}

/// Model (2): the worker's fiber has run 10 ms with `NEW` in the slot, and
/// a stop has begun. The fiber switches back while the monitor looks and
/// moves: the worker's last look finds `NEW`, whatever the interleaving.
fn move_against_last_look(gate: Gate) {
    explore(move || {
        let worker = Arc::new(Worker {
            running: AtomicBool::new(true),
            looking: AtomicBool::new(false),
            gate: Mutex::new(()),
            slot: Slot::new(NEW),
        });
        let monitor = {
            let worker = Arc::clone(&worker);
            thread::spawn(move || worker.look(gate))
        };
        worker.fiber_switched_back();
        let found = worker.last_look();
        monitor.join().unwrap();
        assert_eq!(found, Some(NEW), "a moved fiber was left at the stop");
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn retake_model_2_the_last_look_at_a_stop_finds_a_moved_fiber() {
    move_against_last_look(Gate::Under);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "left at the stop")]
fn retake_model_2_twin_a_move_after_the_gate_leaves_the_fiber() {
    move_against_last_look(Gate::After);
}
