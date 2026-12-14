//! `loom` models of taking turns in a controlled case (D-2041, D-2044,
//! D-1841; plan wave 2, step TN): exactly one member acts, whichever way a
//! park, a hand-over, a blocking job's wake or a retirement races the
//! fibers' wakers. Models (8) to (12) are waits of the simulated network
//! (D-2222, D-2223): a listener's close against an accept that parks, a
//! close against a write that waits for room, an outside cancellation
//! against the peer's wake of a parked waiter, a read of a dissolved
//! case's connection, which holds the read turn, against a close of its
//! end, and a delayed piece's timer against a close of the end that reads
//! it (D-2220).
//!
//! Each model is the protocol, not the runtime's code: a `loom` mutex
//! stands for the case's lock, an atomic for a fiber's state word, and a
//! list of placed members for the run queues. A member is placed when the
//! protocol makes it run. loom 0.7 needs no `--cfg loom`:
//!
//! ```text
//! cargo nextest run -p cheby_runtime sched::case_models
//! ```
//!
//! Every model is ignored on Windows until M6, like the fiber tests.
//!
//! | Model step                      | Mirrors (path under `crates/cheby_runtime/src/`, function)            |
//! | ------------------------------- | --------------------------------------------------------------------- |
//! | the intercept                   | `sched/case.rs` `held_by_case`, from `sched/mod.rs` `Shared::schedule` |
//! | the park's first phase          | `sched/case.rs` `parking`, from `sched/worker.rs` `Worker::parked`     |
//! | the exchange                    | `sched/worker.rs` `Worker::parked` (`PARKING -> PARKED`)              |
//! | the park's last phase           | `sched/case.rs` `parked`                                              |
//! | a waker                         | `sched/mod.rs` `wake`                                                 |
//! | the hand-over                   | `sched/case.rs` `handed_over`, the worker's `HandOver` arm             |
//! | the in-turn mark                | `sched/case.rs` `InTurnWait`, from `sched/blocking.rs` `wait_for_job` |
//! | the pool's completion           | `sched/blocking.rs` `Completion::complete` (clears the flag, wakes)    |
//! | the retirement                  | `sched/case.rs` `retiring`, before `sched/worker.rs` `drop_in_place`  |
//! | the finish's step 8             | `sched/case.rs` (GT's finish; the words of the members left)          |
//! | the finish's park and its leave | `sched/case.rs` `wait_for_members`, `CaseInner::leave`, `FinishTimer` |
//! | the deadlock and the drain      | `sched/case.rs` `pass_on`, `after_ending`, from `parked` (step WC)    |
//! | an outside cancellation         | `fiber_ops/cancel.rs` `cancel` (marks a scope, wakes, goes inward)    |
//! | a real timer, an outside wake   | `sched/case.rs` `RealTimer::fire`, `held_by_case` (step VT)           |
//! | an accept that parks            | `sched/case/net.rs` `wait`, `SimListener::accept` (D-2223)            |
//! | a listener's close              | `sched/case/net.rs` `CaseNet::close_listener`, `wake_all`             |
//! | a write that waits for room     | `sched/case/net.rs` `SimConnection::write`, `wait`                    |
//! | a connection's close            | `sched/case/net.rs` `Pair::close_end`, `Flow::wake_every`             |
//! | a peer's wake of a waiter       | `sched/case/net.rs` `first_settled` (`Flow::serve_first`)             |
//! | a waiter's cancellation         | `sched/case/net.rs` `wait` (`WaitState::Cancelled`, `unqueue`)        |
//! | a read's look, choice and take  | `sched/case/net.rs` `SimConnection::read`, `read_now` (D-2224)        |
//! | a delayed piece's timer         | `sched/case/net.rs` `DelayTimer::fire`, `Flow::arrive` (D-2220)       |
//!
//! Each model has a `#[should_panic]` twin that breaks one rule, which
//! shows that the model can fail: model (1)'s last phase picks without
//! looking whether the turn moved since its first phase (the plan's twin
//! picks before the exchange, which this protocol's intercept already
//! makes safe, so the twin breaks the rule that does guard it), model (2)
//! hands over in two critical sections, model (3) reads the pool's flag
//! instead of the member's own mark, model (4) drops the control block
//! before it leaves the list, and model (5)'s pick ignores the case's
//! scope, or reads the case's scope alone and not the one around it, so it
//! judges a deadlock for a case being cancelled from outside, and model (6)'s
//! finish reads the list and publishes its header in two critical
//! sections, so the last leave finds no header and the finish waits for
//! ever, model (7)'s real timer fires whatever the turn, so it moves
//! the case's clock while a member acts, and model (8)'s close takes the
//! waiting accepts and marks the listener closed in two critical
//! sections, so an accept that queues between them is never woken, model
//! (9)'s close does the same to a write that waits for room, model (10)'s
//! peer settles the waiter's header without looking whether a
//! cancellation won it, so the waiter is woken twice, model (11)'s
//! read takes what it chose and not what is there when it takes, and model
//! (12)'s delay target carries its piece's bytes instead of looking for the
//! piece by its number, so it lands a piece that the close dropped.

use loom::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread;

/// A fiber's states, as `sched/fiber.rs` names them.
mod state {
    pub(super) const PARKING: u8 = 1;
    pub(super) const PARKING_WOKEN: u8 = 2;
    pub(super) const PARKED: u8 = 3;
    pub(super) const RUNNABLE: u8 = 4;
}

/// A member's phase, as `sched/case.rs`'s `Phase`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Acting,
    Held,
    Waiting,
    InTurn,
}

/// The part of a case under its lock.
struct Inner {
    acting: Option<usize>,
    phases: Vec<Phase>,
    epoch: u64,
}

/// A case of a few members, and the members it placed.
struct Case {
    inner: Mutex<Inner>,
    placed: Mutex<Vec<usize>>,
}

impl Case {
    fn new(acting: Option<usize>, phases: &[Phase]) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                acting,
                phases: phases.to_vec(),
                epoch: 0,
            }),
            placed: Mutex::new(Vec::new()),
        })
    }

    /// A member runs.
    fn place(&self, member: usize) {
        self.placed.lock().unwrap().push(member);
    }

    /// The intercept: the acting member and the member woken in an idle
    /// case are placed, any other is held.
    fn intercept(&self, member: usize) {
        let place = {
            let mut inner = self.inner.lock().unwrap();
            let phase = inner.phases[member];
            match (phase, inner.acting) {
                (Phase::InTurn, _) => true,
                (_, Some(acting)) if acting == member => {
                    inner.phases[member] = Phase::Acting;
                    if phase != Phase::Acting {
                        inner.epoch = inner.epoch.wrapping_add(1);
                    }
                    true
                }
                (_, None) => {
                    inner.phases[member] = Phase::Acting;
                    inner.acting = Some(member);
                    inner.epoch = inner.epoch.wrapping_add(1);
                    true
                }
                (_, Some(_)) => {
                    inner.phases[member] = Phase::Held;
                    false
                }
            }
        };
        if place {
            self.place(member);
        }
    }

    /// The first candidate: the first held member, or an idle case.
    fn pick(inner: &mut Inner) -> Option<usize> {
        inner.epoch = inner.epoch.wrapping_add(1);
        let chosen = inner.phases.iter().position(|phase| *phase == Phase::Held);
        if let Some(member) = chosen {
            inner.phases[member] = Phase::Acting;
        }
        inner.acting = chosen;
        chosen
    }

    fn placed(&self) -> Vec<usize> {
        self.placed.lock().unwrap().clone()
    }
}

/// A wake of `member`, whose state word is `state`: `PARKED` becomes
/// `RUNNABLE` and goes through the intercept, `PARKING` becomes
/// `PARKING_WOKEN` and is left to the parking worker.
fn wake(case: &Case, state: &AtomicU8, member: usize) {
    let mut current = state.load(Ordering::SeqCst);
    loop {
        let next = match current {
            state::PARKED => state::RUNNABLE,
            state::PARKING => state::PARKING_WOKEN,
            _ => return,
        };
        match state.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(seen) => current = seen,
        }
    }
    if current == state::PARKED {
        case.intercept(member);
    }
}

/// What the park's first phase reads to know that the member waits inside
/// its turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    /// The member's own phase (the runtime's).
    Phase,
    /// The pool's blocking flag: the twin of model (3).
    PoolFlag,
}

/// How the park's last phase decides that it may pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    /// Only when the epoch did not move since the first phase (the
    /// runtime's).
    Epoch,
    /// Whenever the parker is still the acting member: the twin of model (1).
    Unchecked,
}

/// The worker's park of member 0, in three phases.
fn park(case: &Case, state: &AtomicU8, blocking: &AtomicBool, mark: Mark, last: Last) {
    let token = {
        let mut inner = case.inner.lock().unwrap();
        let in_turn = match mark {
            Mark::Phase => inner.phases[0] == Phase::InTurn,
            Mark::PoolFlag => blocking.load(Ordering::SeqCst),
        };
        if in_turn || inner.acting != Some(0) {
            None
        } else {
            inner.phases[0] = Phase::Waiting;
            inner.epoch = inner.epoch.wrapping_add(1);
            Some(inner.epoch)
        }
    };
    match state.compare_exchange(
        state::PARKING,
        state::PARKED,
        Ordering::SeqCst,
        Ordering::SeqCst,
    ) {
        Ok(_) => {
            let Some(token) = token else {
                return;
            };
            let chosen = {
                let mut inner = case.inner.lock().unwrap();
                let moved = match last {
                    Last::Epoch => inner.epoch != token,
                    Last::Unchecked => false,
                };
                if moved || inner.acting != Some(0) {
                    return;
                }
                Case::pick(&mut inner)
            };
            if let Some(chosen) = chosen {
                case.place(chosen);
            }
        }
        Err(state::PARKING_WOKEN) => {
            state.store(state::RUNNABLE, Ordering::SeqCst);
            case.intercept(0);
        }
        Err(other) => panic!("a parking fiber was in the state {other}"),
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

/// Model (1): member 0 acts and parks while a waker wakes it, finding it
/// `PARKING` (it sets `PARKING_WOKEN`) or `PARKED` (it goes through the
/// intercept). With member 1 held, the last phase picks member 1 only when
/// nothing made member 0 act again; with member 1 waiting, the case goes
/// idle and the woken member 0 acts. Either way exactly one member runs.
fn park_against_a_waker(other: Phase, last: Last) {
    explore(move || {
        let case = Case::new(Some(0), &[Phase::Acting, other]);
        let state = Arc::new(AtomicU8::new(state::PARKING));
        let blocking = Arc::new(AtomicBool::new(false));
        let waker = {
            let (case, state) = (Arc::clone(&case), Arc::clone(&state));
            thread::spawn(move || wake(&case, &state, 0))
        };
        park(&case, &state, &blocking, Mark::Phase, last);
        waker.join().unwrap();
        let placed = case.placed();
        assert_eq!(placed.len(), 1, "two members act: {placed:?}");
        if other == Phase::Waiting {
            assert_eq!(placed, [0], "the woken member acts in an idle case");
        }
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_1_a_park_against_a_waker_leaves_one_member_acting() {
    park_against_a_waker(Phase::Held, Last::Epoch);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_1_a_park_in_an_idle_case_lets_the_woken_member_act() {
    park_against_a_waker(Phase::Waiting, Last::Epoch);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "two members act")]
fn case_model_1_twin_picking_after_the_turn_moved_lets_two_act() {
    park_against_a_waker(Phase::Held, Last::Unchecked);
}

/// How a hand-over moves the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandOver {
    /// In one critical section (the runtime's).
    Once,
    /// The yielder lets the turn go, then the target takes it: the twin.
    Twice,
}

/// Model (2): member 0 hands the turn to member 1, which the case holds,
/// while member 2 is woken from outside. Member 2 is held whatever the
/// order, and only member 1 runs.
fn hand_over_against_a_wake(how: HandOver) {
    explore(move || {
        let case = Case::new(Some(0), &[Phase::Acting, Phase::Held, Phase::Waiting]);
        let state = Arc::new(AtomicU8::new(state::PARKED));
        let waker = {
            let (case, state) = (Arc::clone(&case), Arc::clone(&state));
            thread::spawn(move || wake(&case, &state, 2))
        };
        match how {
            HandOver::Once => {
                let mut inner = case.inner.lock().unwrap();
                assert_eq!(inner.phases[1], Phase::Held);
                inner.phases[0] = Phase::Held;
                inner.phases[1] = Phase::Acting;
                inner.acting = Some(1);
                inner.epoch = inner.epoch.wrapping_add(1);
            }
            HandOver::Twice => {
                {
                    let mut inner = case.inner.lock().unwrap();
                    inner.phases[0] = Phase::Held;
                    inner.acting = None;
                }
                let mut inner = case.inner.lock().unwrap();
                inner.phases[1] = Phase::Acting;
                inner.acting = Some(1);
            }
        }
        case.place(1);
        waker.join().unwrap();
        let placed = case.placed();
        assert_eq!(placed.len(), 1, "two members act: {placed:?}");
        assert_eq!(case.inner.lock().unwrap().phases[2], Phase::Held);
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_2_a_hand_over_holds_a_member_woken_from_outside() {
    hand_over_against_a_wake(HandOver::Once);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "two members act")]
fn case_model_2_twin_handing_over_in_two_steps_lets_two_act() {
    hand_over_against_a_wake(HandOver::Twice);
}

/// Model (3): member 0 waits on a blocking job inside its turn while
/// member 1 is held; the pool clears its flag and wakes member 0, also
/// before the worker's hook ran. Member 1 never acts, and member 0 runs
/// once.
fn blocking_job_against_the_hook(mark: Mark) {
    explore(move || {
        let case = Case::new(Some(0), &[Phase::InTurn, Phase::Held]);
        let state = Arc::new(AtomicU8::new(state::PARKING));
        let blocking = Arc::new(AtomicBool::new(true));
        let pool = {
            let (case, state, blocking) =
                (Arc::clone(&case), Arc::clone(&state), Arc::clone(&blocking));
            thread::spawn(move || {
                blocking.store(false, Ordering::SeqCst);
                wake(&case, &state, 0);
            })
        };
        park(&case, &state, &blocking, mark, Last::Epoch);
        pool.join().unwrap();
        let placed = case.placed();
        assert!(
            !placed.contains(&1),
            "the held member acted during the blocking job: {placed:?}"
        );
        assert_eq!(placed, [0]);
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_3_a_blocking_member_keeps_its_turn_when_its_job_ends_first() {
    blocking_job_against_the_hook(Mark::Phase);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "the held member acted during the blocking job")]
fn case_model_3_twin_reading_the_pool_flag_loses_the_turn() {
    blocking_job_against_the_hook(Mark::PoolFlag);
}

/// How a retiring member leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retire {
    /// Out of the list under the case's lock, then the control block goes
    /// (the runtime's).
    LeaveFirst,
    /// The control block goes first: the twin.
    DropFirst,
}

/// Model (4): member 2 retires while the finish clears the words of the
/// members left, both under the case's lock: the finish never writes the
/// word of a retired member.
fn retire_against_the_finish(how: Retire) {
    explore(move || {
        let members = Arc::new(Mutex::new(vec![1_usize, 2]));
        let words = Arc::new([AtomicU64::new(7), AtomicU64::new(7), AtomicU64::new(7)]);
        let retired = Arc::new([
            AtomicBool::new(false),
            AtomicBool::new(false),
            AtomicBool::new(false),
        ]);
        let worker = {
            let (members, retired) = (Arc::clone(&members), Arc::clone(&retired));
            thread::spawn(move || {
                if how == Retire::DropFirst {
                    retired[2].store(true, Ordering::SeqCst);
                }
                members.lock().unwrap().retain(|&member| member != 2);
                if how == Retire::LeaveFirst {
                    retired[2].store(true, Ordering::SeqCst);
                }
            })
        };
        {
            let left = members.lock().unwrap();
            for &member in left.iter() {
                assert!(
                    !retired[member].load(Ordering::SeqCst),
                    "the finish wrote the word of a retired member"
                );
                words[member].store(0, Ordering::SeqCst);
            }
        }
        worker.join().unwrap();
        assert_eq!(words[1].load(Ordering::SeqCst), 0);
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_4_a_retired_member_leaves_before_the_finish_reads_the_list() {
    retire_against_the_finish(Retire::LeaveFirst);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "the finish wrote the word of a retired member")]
fn case_model_4_twin_dropping_before_leaving_writes_a_retired_word() {
    retire_against_the_finish(Retire::DropFirst);
}

/// Model (5)'s case: the part under its lock, the members it placed, and
/// the cancellation flags of the scope around the case and of the case's
/// scope, which the pick reads with no lock held (`sched/case.rs`,
/// `CaseSched::scope_failing`).
struct Judged {
    inner: Mutex<Judging>,
    placed: Mutex<Vec<usize>>,
    /// The scope around the case, which the walk marks first.
    outer: AtomicBool,
    /// The case's scope, which the walk marks after it woke the fibers of
    /// the scope around it, the body's fiber, member 0, among them.
    cancelled: AtomicBool,
    /// Whether the worker found the cancellation begun, the scope around
    /// the case marked, at either of its reads.
    saw: AtomicBool,
}

/// The acting member of model (5)'s case while a deadlock's cancellation
/// runs: no member's (`sched/case.rs`, `RESERVED`).
const RESERVED: usize = usize::MAX;

/// The part of model (5)'s case under its lock.
struct Judging {
    acting: Option<usize>,
    phases: [Phase; 2],
    epoch: u64,
    deadlock: bool,
    draining: bool,
}

/// What the pick does with the scopes' flags in model (5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flag {
    /// The chain, the case's scope and the one around it, read before the
    /// lock and again after a deadlock it judged, which it then takes back
    /// (the runtime's).
    Chain,
    /// The case's scope alone: a twin, which misses a walk that has marked
    /// the scope around the case and not yet the case's own.
    CaseOnly,
    /// Read, and ignored: a twin, which judges a deadlock for a case being
    /// cancelled.
    Ignored,
}

impl Judged {
    /// The intercept: the acting member's own wake, or the woken member of
    /// an idle case, is placed; any other is held.
    fn intercept(&self, member: usize) {
        let place = {
            let mut inner = self.inner.lock().unwrap();
            match inner.acting {
                Some(acting) if acting == member => {
                    inner.phases[member] = Phase::Acting;
                    inner.epoch = inner.epoch.wrapping_add(1);
                    true
                }
                None => {
                    inner.phases[member] = Phase::Acting;
                    inner.acting = Some(member);
                    inner.epoch = inner.epoch.wrapping_add(1);
                    true
                }
                Some(_) => {
                    inner.phases[member] = Phase::Held;
                    false
                }
            }
        };
        if place {
            self.placed.lock().unwrap().push(member);
        }
    }

    /// A wake of `member`, parked: `PARKED` becomes `RUNNABLE` once,
    /// then the intercept.
    fn wake(&self, states: &[AtomicU8; 2], member: usize) {
        if states[member]
            .compare_exchange(
                state::PARKED,
                state::RUNNABLE,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
        {
            self.intercept(member);
        }
    }

    /// The flags, as the pick reads them with `flag`: whether the case is
    /// being cancelled.
    fn read_flag(&self, flag: Flag) -> bool {
        let outer = self.outer.load(Ordering::SeqCst);
        let own = self.cancelled.load(Ordering::SeqCst);
        if outer {
            self.saw.store(true, Ordering::SeqCst);
        }
        match flag {
            Flag::Chain => outer || own,
            Flag::CaseOnly => own,
            Flag::Ignored => false,
        }
    }

    /// The last phase of member 0's park (`parked`, `pass_on`,
    /// `after_ending`, `CaseInner::resume`): the flags first, then under
    /// the lock the pick, or, with nobody held and every member waiting,
    /// the deadlock, which keeps the turn reserved while its cancellation of
    /// the case's scope wakes both members after the lock, and then gives
    /// the turn to the first member held.
    fn pick(&self, states: &[AtomicU8; 2], flag: Flag, token: u64) {
        let failing = self.read_flag(flag);
        let (chosen, ended) = {
            let mut inner = self.inner.lock().unwrap();
            if inner.epoch != token || inner.acting != Some(0) {
                return;
            }
            inner.epoch = inner.epoch.wrapping_add(1);
            if failing {
                inner.draining = true;
            }
            if let Some(held) = inner.phases.iter().position(|phase| *phase == Phase::Held) {
                inner.phases[held] = Phase::Acting;
                inner.acting = Some(held);
                (Some(held), false)
            } else {
                let all_wait = inner.phases.iter().all(|phase| *phase == Phase::Waiting);
                let ended = !inner.draining && all_wait;
                if ended {
                    inner.deadlock = true;
                    inner.draining = true;
                }
                inner.acting = ended.then_some(RESERVED);
                (None, ended)
            }
        };
        if let Some(chosen) = chosen {
            self.placed.lock().unwrap().push(chosen);
        }
        if ended {
            if self.read_flag(flag) {
                self.inner.lock().unwrap().deadlock = false;
            } else {
                self.wake(states, 0);
                self.wake(states, 1);
            }
            let chosen = {
                let mut inner = self.inner.lock().unwrap();
                if inner.acting == Some(RESERVED) {
                    inner.epoch = inner.epoch.wrapping_add(1);
                    let held = inner.phases.iter().position(|phase| *phase == Phase::Held);
                    if let Some(member) = held {
                        inner.phases[member] = Phase::Acting;
                    }
                    inner.acting = held;
                    held
                } else {
                    None
                }
            };
            if let Some(chosen) = chosen {
                self.placed.lock().unwrap().push(chosen);
            }
        }
    }
}

/// Model (5) (D-2049, D-2050, D-2058): every member of the case waits, and
/// the worker's last phase for member 0 judges, while a cancellation from
/// outside the case walks as `cancel::cancel` does: it marks the scope
/// around the case, wakes the body's fiber, member 0, as a fiber of that
/// scope, then marks the case's scope and wakes member 1. The case keeps no
/// deadlock ending once the worker could see the walk begun, and exactly
/// one member acts, whichever comes first.
fn deadlock_against_an_outside_cancellation(flag: Flag) {
    explore(move || {
        let case = Arc::new(Judged {
            inner: Mutex::new(Judging {
                acting: Some(0),
                phases: [Phase::Waiting, Phase::Waiting],
                epoch: 1,
                deadlock: false,
                draining: false,
            }),
            placed: Mutex::new(Vec::new()),
            outer: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            saw: AtomicBool::new(false),
        });
        let states = Arc::new([AtomicU8::new(state::PARKED), AtomicU8::new(state::PARKED)]);
        let canceller = {
            let (case, states) = (Arc::clone(&case), Arc::clone(&states));
            thread::spawn(move || {
                case.outer.store(true, Ordering::SeqCst);
                case.wake(&states, 0);
                case.cancelled.store(true, Ordering::SeqCst);
                case.wake(&states, 1);
            })
        };
        case.pick(&states, flag, 1);
        canceller.join().unwrap();
        let inner = case.inner.lock().unwrap();
        assert!(
            !(inner.deadlock && case.saw.load(Ordering::SeqCst)),
            "a deadlock was judged for a case being cancelled"
        );
        let placed = case.placed.lock().unwrap().clone();
        assert_eq!(placed.len(), 1, "members acting: {placed:?}");
        assert_eq!(inner.acting, placed.first().copied());
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_5_an_outside_cancellation_takes_a_deadlock_back() {
    deadlock_against_an_outside_cancellation(Flag::Chain);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "a deadlock was judged for a case being cancelled")]
fn case_model_5_twin_a_pick_that_ignores_the_scope_judges_a_cancelled_case() {
    deadlock_against_an_outside_cancellation(Flag::Ignored);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "a deadlock was judged for a case being cancelled")]
fn case_model_5_twin_a_pick_that_reads_only_the_cases_scope_judges_a_cancelled_case() {
    deadlock_against_an_outside_cancellation(Flag::CaseOnly);
}

/// A wait header's states, as `sched/wait.rs`'s `WaitState`: the
/// finish's header is settled once, by the last leave (arm 0) or by the
/// fallback timer (arm 1).
mod header {
    pub(super) const WAITING: u8 = 0;
    pub(super) const BY_LEAVE: u8 = 1;
    pub(super) const BY_FALLBACK: u8 = 2;
}

/// The part of a finishing case under its lock: the members left in its
/// list, the body's fiber out of it, and the finish's published header.
struct Finishing {
    members: usize,
    finisher: Option<Arc<AtomicU8>>,
}

/// How the finish publishes its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Publish {
    /// It reads the members and publishes in one critical section (the
    /// runtime's `wait_for_members`).
    Once,
    /// It reads the members, lets the lock go, and publishes after: the
    /// twin, which loses the last leave's wake.
    Twice,
}

/// The body's fiber after a winner settled its header: `PARKED` becomes
/// `RUNNABLE` and the wake is counted, `PARKING` becomes
/// `PARKING_WOKEN`, which the parking worker counts.
fn wake_finisher(state: &AtomicU8, woken: &AtomicU8) {
    let mut current = state.load(Ordering::SeqCst);
    loop {
        let next = match current {
            state::PARKED => state::RUNNABLE,
            state::PARKING => state::PARKING_WOKEN,
            other => panic!("the finisher was woken in the state {other}"),
        };
        match state.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(seen) => current = seen,
        }
    }
    if current == state::PARKED {
        woken.fetch_add(1, Ordering::SeqCst);
    }
}

/// Settles the finish's `header` as `by` says, and wakes the body's fiber
/// when that won the header.
fn settle_and_wake(header: &AtomicU8, by: u8, state: &AtomicU8, woken: &AtomicU8) {
    if header
        .compare_exchange(header::WAITING, by, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        wake_finisher(state, woken);
    }
}

/// Model (6), D-2051: the body's fiber parks in the finish until the last
/// member leaves the list, while that member leaves and, with `fallback`,
/// the 5 ms timer fires. The finish publishes its header under the case's
/// lock after it found members left, and the member that leaves last takes
/// it under that lock; whoever settles the header first wakes the fiber.
/// The fiber is woken exactly once, or it found the list empty and did not
/// park; without the fallback, the leave alone wakes it.
fn finish_against_the_last_leave(publish: Publish, fallback: bool) {
    explore(move || {
        let case = Arc::new(Mutex::new(Finishing {
            members: 1,
            finisher: None,
        }));
        let state = Arc::new(AtomicU8::new(state::PARKING));
        let woken = Arc::new(AtomicU8::new(0));
        let leaver = {
            let (case, state, woken) = (Arc::clone(&case), Arc::clone(&state), Arc::clone(&woken));
            thread::spawn(move || {
                let finisher = {
                    let mut inner = case.lock().unwrap();
                    inner.members = inner.members.saturating_sub(1);
                    if inner.members == 0 {
                        inner.finisher.take()
                    } else {
                        None
                    }
                };
                if let Some(header) = finisher {
                    settle_and_wake(&header, header::BY_LEAVE, &state, &woken);
                }
            })
        };
        // The finish's round: `begin_park` came first (the state is
        // `PARKING`).
        let published = Arc::new(AtomicU8::new(header::WAITING));
        let empty = match publish {
            Publish::Once => {
                let mut inner = case.lock().unwrap();
                let empty = inner.members == 0;
                if !empty {
                    inner.finisher = Some(Arc::clone(&published));
                }
                empty
            }
            Publish::Twice => {
                let empty = case.lock().unwrap().members == 0;
                if !empty {
                    case.lock().unwrap().finisher = Some(Arc::clone(&published));
                }
                empty
            }
        };
        let timer = (fallback && !empty).then(|| {
            let (header, state, woken) = (
                Arc::clone(&published),
                Arc::clone(&state),
                Arc::clone(&woken),
            );
            thread::spawn(move || settle_and_wake(&header, header::BY_FALLBACK, &state, &woken))
        });
        if empty {
            // `cancel_park`: the list was empty, nothing was published.
            state.store(state::RUNNABLE, Ordering::SeqCst);
        } else {
            match state.compare_exchange(
                state::PARKING,
                state::PARKED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {}
                Err(state::PARKING_WOKEN) => {
                    woken.fetch_add(1, Ordering::SeqCst);
                }
                Err(other) => panic!("a parking finisher was in the state {other}"),
            }
        }
        leaver.join().unwrap();
        if let Some(timer) = timer {
            timer.join().unwrap();
        }
        let woken = woken.load(Ordering::SeqCst);
        if empty {
            assert_eq!(woken, 0, "a finish that did not park was woken");
        } else {
            assert_eq!(
                woken, 1,
                "the finish lost the last leave's wake: woken {woken} times"
            );
        }
        assert_eq!(case.lock().unwrap().members, 0);
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_6_the_last_leave_wakes_the_finish() {
    finish_against_the_last_leave(Publish::Once, false);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_6_the_last_leave_and_the_fallback_wake_the_finish_once() {
    finish_against_the_last_leave(Publish::Once, true);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "the finish lost the last leave's wake")]
fn case_model_6_twin_a_finish_that_publishes_late_loses_the_wake() {
    finish_against_the_last_leave(Publish::Twice, false);
}

/// How the finish's next round publishes its header after a fallback woke
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Republish {
    /// The woken finish lets its own header go and publishes a fresh one
    /// (the runtime's `wait_for_members`).
    Fresh,
    /// It keeps the header of its first round, which the fallback settled:
    /// the twin, which loses the last leave's wake.
    Stale,
}

/// Model (6), its second round (D-2051): the fallback timer races the last
/// leave for the finish's first header. When the fallback wins and a
/// member is left, the woken finish publishes a fresh header under the
/// case's lock and parks again; the last leave then takes that header,
/// or the first one if it came before the new round, whose settle fails,
/// and the finish's next look finds the list empty without parking. The
/// finish is woken exactly once for each park, and returns only when the
/// list is empty.
fn finish_rounds_after_a_fallback(republish: Republish) {
    explore(move || {
        let case = Arc::new(Mutex::new(Finishing {
            members: 1,
            finisher: None,
        }));
        let state = Arc::new(AtomicU8::new(state::PARKING));
        let woken = Arc::new(AtomicU8::new(0));
        let mut leaver = Some({
            let (case, state, woken) = (Arc::clone(&case), Arc::clone(&state), Arc::clone(&woken));
            thread::spawn(move || {
                let finisher = {
                    let mut inner = case.lock().unwrap();
                    inner.members = inner.members.saturating_sub(1);
                    if inner.members == 0 {
                        inner.finisher.take()
                    } else {
                        None
                    }
                };
                if let Some(header) = finisher {
                    settle_and_wake(&header, header::BY_LEAVE, &state, &woken);
                }
            })
        });
        let mut parks = 0_u8;
        let mut first = true;
        loop {
            // `begin_park`, then the look and the publication.
            state.store(state::PARKING, Ordering::SeqCst);
            let header = Arc::new(AtomicU8::new(header::WAITING));
            let empty = {
                let mut inner = case.lock().unwrap();
                let empty = inner.members == 0;
                if !empty {
                    match republish {
                        Republish::Fresh => inner.finisher = Some(Arc::clone(&header)),
                        Republish::Stale => {
                            inner.finisher.get_or_insert_with(|| Arc::clone(&header));
                        }
                    }
                }
                empty
            };
            if empty {
                state.store(state::RUNNABLE, Ordering::SeqCst);
                break;
            }
            parks = parks.saturating_add(1);
            let timer = first.then(|| {
                let (header, state, woken) =
                    (Arc::clone(&header), Arc::clone(&state), Arc::clone(&woken));
                thread::spawn(move || settle_and_wake(&header, header::BY_FALLBACK, &state, &woken))
            });
            first = false;
            match state.compare_exchange(
                state::PARKING,
                state::PARKED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {}
                Err(state::PARKING_WOKEN) => {
                    woken.fetch_add(1, Ordering::SeqCst);
                }
                Err(other) => panic!("a parking finisher was in the state {other}"),
            }
            // The park lasts until the header's winner woke the fiber: the
            // timer, which is joined, or the leave, which then is.
            if let Some(timer) = timer {
                timer.join().unwrap();
            }
            if header.load(Ordering::SeqCst) != header::BY_FALLBACK
                && let Some(leaver) = leaver.take()
            {
                leaver.join().unwrap();
            }
            assert_eq!(
                woken.load(Ordering::SeqCst),
                parks,
                "the finish lost the last leave's wake after a fallback"
            );
            // The woken finish lets its header go.
            let mut inner = case.lock().unwrap();
            if republish == Republish::Fresh
                && inner
                    .finisher
                    .as_ref()
                    .is_some_and(|published| Arc::ptr_eq(published, &header))
            {
                inner.finisher = None;
            }
        }
        if let Some(leaver) = leaver.take() {
            leaver.join().unwrap();
        }
        assert_eq!(
            woken.load(Ordering::SeqCst),
            parks,
            "a park was woken twice"
        );
        assert_eq!(case.lock().unwrap().members, 0);
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_6_after_a_fallback_the_last_leave_wakes_the_next_round() {
    finish_rounds_after_a_fallback(Republish::Fresh);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "the finish lost the last leave's wake after a fallback")]
fn case_model_6_twin_a_finish_that_keeps_its_first_header_loses_the_wake() {
    finish_rounds_after_a_fallback(Republish::Stale);
}

/// Model (7)'s case (D-2031, D-2069): the turn, its epoch and the case's
/// clock, under the case's lock.
struct Timed {
    acting: Option<usize>,
    epoch: u64,
    clock: u64,
}

/// How D-2031's real timer decides that it may fire the case's timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RealCheck {
    /// Only in the idle it was armed for: no member acts and the epoch did
    /// not move (the runtime's `RealTimer::fire`).
    Epoch,
    /// Whenever it fires: the twin, which moves the clock while a member
    /// acts.
    Unchecked,
}

/// The member number that no member has, which the turn takes while a
/// firing runs (`case.rs`'s `RESERVED`).
const FIRING: usize = usize::MAX;

/// Model (7), D-2031, D-2069: a case idles while member 0 waits on the
/// system and member 1 sleeps on the case's clock, and the real timer
/// armed for that idle fires while the system wakes member 0. The wake
/// makes member 0 act when it comes first, with the epoch moved; the timer
/// fires the case's timer only in the idle it was armed for, so the clock
/// never moves while member 0 acts, and once it fired, member 0's wake is
/// held. Exactly one of them goes on.
fn real_timer_against_an_external_wake(check: RealCheck) {
    explore(move || {
        let case = Arc::new(Mutex::new(Timed {
            acting: None,
            epoch: 7,
            clock: 0,
        }));
        let armed = 7;
        let timer = {
            let case = Arc::clone(&case);
            thread::spawn(move || {
                let mut inner = case.lock().unwrap();
                let idle = inner.acting.is_none() && inner.epoch == armed;
                if check == RealCheck::Epoch && !idle {
                    return false;
                }
                inner.clock = 50;
                if inner.acting.is_none() {
                    inner.acting = Some(FIRING);
                }
                inner.epoch = inner.epoch.wrapping_add(1);
                true
            })
        };
        // The wake from outside, then member 0 acts: it reads the clock
        // twice, and goes idle again with the clock unchanged.
        let acted = {
            let mut inner = case.lock().unwrap();
            if inner.acting.is_none() {
                inner.acting = Some(0);
                inner.epoch = inner.epoch.wrapping_add(1);
                true
            } else {
                false
            }
        };
        if acted {
            let first = case.lock().unwrap().clock;
            let second = case.lock().unwrap().clock;
            assert_eq!(first, second, "the clock moved while a member acted");
            let mut inner = case.lock().unwrap();
            inner.acting = None;
            inner.epoch = inner.epoch.wrapping_add(1);
        }
        let fired = timer.join().unwrap();
        let inner = case.lock().unwrap();
        assert!(
            fired != acted || check == RealCheck::Unchecked,
            "both went on"
        );
        assert_eq!(inner.clock, if fired { 50 } else { 0 });
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_7_a_real_timer_fires_only_in_its_idle() {
    real_timer_against_an_external_wake(RealCheck::Epoch);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "the clock moved while a member acted")]
fn case_model_7_twin_a_real_timer_that_ignores_the_turn_moves_the_clock() {
    real_timer_against_an_external_wake(RealCheck::Unchecked);
}

/// A wait header's states for model (8), as `sched/wait.rs`'s `WaitState`.
mod accept_header {
    pub(super) const WAITING: u8 = 0;
    pub(super) const CLOSED: u8 = 2;
}

/// Model (8)'s listener (D-2223, D-2225): whether it is open, and the
/// headers of the accepts that wait on it, under the network's lock.
struct Listening {
    open: bool,
    accepts: Vec<Arc<AtomicU8>>,
}

/// How model (8)'s close settles the waiting accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseSteps {
    /// It marks the listener closed and takes the FIFO of accepts in one
    /// critical section (the runtime's `CaseNet::close_listener`).
    One,
    /// It takes the FIFO, lets the lock go, and marks the listener closed
    /// after: the twin, which leaves an accept parked for ever.
    Two,
}

/// Model (8), D-2223, D-2225: a fiber accepts on an empty listener while
/// another closes it. The accept looks at the listener, queues its header
/// and parks under the network's lock, which its worker releases after
/// the switch; the close settles every queued header as closed and wakes
/// its fiber after releasing the lock. The accept either finds the
/// listener closed and does not park, or is woken exactly once, as closed.
fn close_against_a_parked_accept(steps: CloseSteps) {
    explore(move || {
        let net = Arc::new(Mutex::new(Listening {
            open: true,
            accepts: Vec::new(),
        }));
        let state = Arc::new(AtomicU8::new(state::RUNNABLE));
        let woken = Arc::new(AtomicU8::new(0));
        let closer = {
            let (net, state, woken) = (Arc::clone(&net), Arc::clone(&state), Arc::clone(&woken));
            thread::spawn(move || {
                let taken = match steps {
                    CloseSteps::One => {
                        let mut listening = net.lock().unwrap();
                        listening.open = false;
                        std::mem::take(&mut listening.accepts)
                    }
                    CloseSteps::Two => {
                        let taken = std::mem::take(&mut net.lock().unwrap().accepts);
                        net.lock().unwrap().open = false;
                        taken
                    }
                };
                for header in taken {
                    let settled = header
                        .compare_exchange(
                            accept_header::WAITING,
                            accept_header::CLOSED,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        )
                        .is_ok();
                    if settled {
                        wake_finisher(&state, &woken);
                    }
                }
            })
        };
        // The accept: `begin_park`, the look and the queueing under the
        // lock, then the worker's exchange once the lock is released.
        let header = Arc::new(AtomicU8::new(accept_header::WAITING));
        let parked = {
            let mut listening = net.lock().unwrap();
            if listening.open {
                state.store(state::PARKING, Ordering::SeqCst);
                listening.accepts.push(Arc::clone(&header));
                true
            } else {
                false
            }
        };
        if parked {
            match state.compare_exchange(
                state::PARKING,
                state::PARKED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {}
                Err(state::PARKING_WOKEN) => {
                    woken.fetch_add(1, Ordering::SeqCst);
                }
                Err(other) => panic!("a parking accept was in the state {other}"),
            }
        }
        closer.join().unwrap();
        if parked {
            assert_eq!(
                woken.load(Ordering::SeqCst),
                1,
                "a parked accept was never woken"
            );
            assert_eq!(header.load(Ordering::SeqCst), accept_header::CLOSED);
        } else {
            assert_eq!(
                woken.load(Ordering::SeqCst),
                0,
                "an accept that did not park was woken"
            );
        }
        assert!(!net.lock().unwrap().open);
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_8_a_close_wakes_a_parked_accept_once() {
    close_against_a_parked_accept(CloseSteps::One);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "a parked accept was never woken")]
fn case_model_8_twin_a_close_in_two_steps_leaves_an_accept_parked() {
    close_against_a_parked_accept(CloseSteps::Two);
}

/// Model (9)'s direction of a connection (D-2219, D-2225): the unread
/// bytes, whether the reading end closed, and the header of the write that
/// waits for room, under the network's lock.
struct Direction {
    unread: usize,
    closed: bool,
    room: Vec<Arc<AtomicU8>>,
}

/// The most a direction holds unread, as `net.rs`'s `BLOCK` is.
const FULL: usize = 2;

/// How model (9)'s close settles the write that waits for room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseRoom {
    /// It marks the end closed, drops the unread bytes and takes the waiter
    /// in one critical section (the runtime's `Pair::close_end`).
    One,
    /// It takes the waiter, lets the lock go, and marks the end closed
    /// after: the twin, which leaves the write parked for ever.
    Two,
}

/// Model (9), D-2219, D-2223, D-2225: a write finds its direction full and
/// waits for room, while the reading end closes. The write looks at the
/// direction, queues its header and parks under the network's lock, which
/// its worker releases after the switch; the close settles the header as
/// closed and wakes the fiber after releasing the lock, and the write then
/// looks again and fails with the reset. The write either finds the end
/// closed and does not park, or is woken exactly once.
fn close_against_a_write_waiting_for_room(steps: CloseRoom) {
    explore(move || {
        let net = Arc::new(Mutex::new(Direction {
            unread: FULL,
            closed: false,
            room: Vec::new(),
        }));
        let state = Arc::new(AtomicU8::new(state::RUNNABLE));
        let woken = Arc::new(AtomicU8::new(0));
        let closer = {
            let (net, state, woken) = (Arc::clone(&net), Arc::clone(&state), Arc::clone(&woken));
            thread::spawn(move || {
                let taken = match steps {
                    CloseRoom::One => {
                        let mut direction = net.lock().unwrap();
                        direction.closed = true;
                        direction.unread = 0;
                        std::mem::take(&mut direction.room)
                    }
                    CloseRoom::Two => {
                        let taken = std::mem::take(&mut net.lock().unwrap().room);
                        let mut direction = net.lock().unwrap();
                        direction.closed = true;
                        direction.unread = 0;
                        taken
                    }
                };
                for header in taken {
                    let settled = header
                        .compare_exchange(
                            accept_header::WAITING,
                            accept_header::CLOSED,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        )
                        .is_ok();
                    if settled {
                        wake_finisher(&state, &woken);
                    }
                }
            })
        };
        // The write: the look and the queueing under the lock, then the
        // worker's exchange once the lock is released.
        let header = Arc::new(AtomicU8::new(accept_header::WAITING));
        let parked = {
            let mut direction = net.lock().unwrap();
            if direction.closed || direction.unread < FULL {
                false
            } else {
                state.store(state::PARKING, Ordering::SeqCst);
                direction.room.push(Arc::clone(&header));
                true
            }
        };
        if parked {
            match state.compare_exchange(
                state::PARKING,
                state::PARKED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {}
                Err(state::PARKING_WOKEN) => {
                    woken.fetch_add(1, Ordering::SeqCst);
                }
                Err(other) => panic!("a parking write was in the state {other}"),
            }
        }
        closer.join().unwrap();
        if parked {
            assert_eq!(
                woken.load(Ordering::SeqCst),
                1,
                "a write that waits for room was never woken"
            );
            assert_eq!(header.load(Ordering::SeqCst), accept_header::CLOSED);
        } else {
            assert_eq!(
                woken.load(Ordering::SeqCst),
                0,
                "a write that did not park was woken"
            );
        }
        // The write looks again: the end is closed, so it fails.
        assert!(
            net.lock().unwrap().closed,
            "the write would put in data after the close"
        );
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_9_a_close_wakes_a_write_waiting_for_room_once() {
    close_against_a_write_waiting_for_room(CloseRoom::One);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "a write that waits for room was never woken")]
fn case_model_9_twin_a_close_in_two_steps_leaves_a_write_parked() {
    close_against_a_write_waiting_for_room(CloseRoom::Two);
}

/// A wait header's states for models (10) and (12), as `sched/wait.rs`'s
/// `WaitState`.
mod wait_header {
    pub(super) const WAITING: u8 = 0;
    pub(super) const CLAIMED: u8 = 1;
    pub(super) const CLOSED: u8 = 2;
    pub(super) const CANCELLED: u8 = 3;
}

/// Model (10)'s direction of a connection: the unread bytes and the
/// headers of the reads that wait on it, under the network's lock.
struct Waiting {
    unread: usize,
    readers: Vec<Arc<AtomicU8>>,
}

/// How model (10)'s peer settles the first waiter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Serve {
    /// Only when it wins the header from `WAITING`; a waiter that a
    /// cancellation won is skipped (the runtime's `first_settled`).
    Checked,
    /// Whatever the header holds: the twin, which wakes a waiter that the
    /// cancellation woke already.
    Blind,
}

/// The waiter's fiber after a winner settled its header: `PARKED` becomes
/// `RUNNABLE`; a second wake finds it `RUNNABLE`.
fn wake_waiter(state: &AtomicU8) {
    if state
        .compare_exchange(
            state::PARKED,
            state::RUNNABLE,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_err()
    {
        panic!("a parked waiter was woken twice");
    }
}

/// Model (10), D-1000, D-2223: a read waits in its direction's FIFO, parked,
/// when the peer writes a byte and serves the first waiter while a
/// cancellation from outside reaches the read. The peer and the
/// cancellation walk each try to settle its header; exactly one wins and
/// wakes the fiber. The read then looks at its header: served, it takes
/// the byte; cancelled, it takes itself out of the FIFO, if the peer has
/// not popped it, and takes nothing. Either way the FIFO is empty
/// afterwards. The same header race ends a parked accept, connect and write
/// (`sched/case/net.rs` `wait`).
fn cancellation_against_a_wake(serve: Serve) {
    explore(move || {
        let header = Arc::new(AtomicU8::new(wait_header::WAITING));
        let net = Arc::new(Mutex::new(Waiting {
            unread: 0,
            readers: vec![Arc::clone(&header)],
        }));
        let state = Arc::new(AtomicU8::new(state::PARKED));
        let peer = {
            let (net, state) = (Arc::clone(&net), Arc::clone(&state));
            thread::spawn(move || {
                let served = {
                    let mut direction = net.lock().unwrap();
                    direction.unread = direction.unread.saturating_add(1);
                    let mut served = None;
                    while !direction.readers.is_empty() {
                        let waiter = direction.readers.remove(0);
                        let won = match serve {
                            Serve::Checked => waiter
                                .compare_exchange(
                                    wait_header::WAITING,
                                    wait_header::CLAIMED,
                                    Ordering::SeqCst,
                                    Ordering::SeqCst,
                                )
                                .is_ok(),
                            Serve::Blind => {
                                waiter.store(wait_header::CLAIMED, Ordering::SeqCst);
                                true
                            }
                        };
                        if won {
                            served = Some(waiter);
                            break;
                        }
                    }
                    served
                };
                if served.is_some() {
                    wake_waiter(&state);
                }
            })
        };
        let canceller = {
            let (header, state) = (Arc::clone(&header), Arc::clone(&state));
            thread::spawn(move || {
                let won = header
                    .compare_exchange(
                        wait_header::WAITING,
                        wait_header::CANCELLED,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok();
                if won {
                    wake_waiter(&state);
                }
            })
        };
        peer.join().unwrap();
        canceller.join().unwrap();
        assert_eq!(
            state.load(Ordering::SeqCst),
            state::RUNNABLE,
            "nobody woke the read"
        );
        // The read runs again and looks at its header.
        let took = {
            let mut direction = net.lock().unwrap();
            match header.load(Ordering::SeqCst) {
                wait_header::CLAIMED => {
                    direction.unread = direction.unread.saturating_sub(1);
                    true
                }
                wait_header::CANCELLED => {
                    direction
                        .readers
                        .retain(|queued| !Arc::ptr_eq(queued, &header));
                    false
                }
                other => panic!("the read was woken with its header {other}"),
            }
        };
        let direction = net.lock().unwrap();
        assert!(direction.readers.is_empty(), "the read stayed in its FIFO");
        assert_eq!(
            direction.unread,
            usize::from(!took),
            "a cancelled read took something"
        );
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_10_a_cancellation_or_the_peer_takes_a_waiter_once() {
    cancellation_against_a_wake(Serve::Checked);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "a parked waiter was woken twice")]
fn case_model_10_twin_a_blind_serve_wakes_a_cancelled_waiter_again() {
    cancellation_against_a_wake(Serve::Blind);
}

/// How model (11)'s read takes what it chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Take {
    /// At most what is there when it takes (the runtime's
    /// `SimConnection::read`, D-2222).
    Clamped,
    /// What it chose: the twin.
    Chosen,
}

/// Model (11), D-2051, D-2222, D-2224: after the fallback dissolved a case,
/// its fibers run in parallel with nothing but the network's lock between
/// them. A read holds its direction's read turn, so no other read takes
/// from the direction meanwhile, but a fiber that closes the reading end
/// drops the unread bytes. The read sees what is there under the lock,
/// chooses how much to take with the lock released, as the case's choice
/// of a read's size does under the case's lock (D-2224), and takes under
/// the lock again: at most what is there then, and when nothing is there it
/// looks again. No read takes a byte that the close dropped, and every byte
/// is taken once or dropped.
fn a_read_against_a_close(take: Take) {
    explore(move || {
        let unread = Arc::new(Mutex::new(2_usize));
        let dropped = Arc::new(Mutex::new(0_usize));
        let read = move |unread: &Mutex<usize>| -> usize {
            let seen = *unread.lock().unwrap();
            if seen == 0 {
                return 0;
            }
            // Choice 0 of the read's size: all it saw.
            let chosen = seen;
            let mut there = unread.lock().unwrap();
            let took = match take {
                Take::Clamped => chosen.min(*there),
                Take::Chosen => chosen,
            };
            *there = there
                .checked_sub(took)
                .expect("a read took more than was there");
            took
        };
        let closer = {
            let (unread, dropped) = (Arc::clone(&unread), Arc::clone(&dropped));
            thread::spawn(move || {
                let mut there = unread.lock().unwrap();
                *dropped.lock().unwrap() = std::mem::take(&mut *there);
            })
        };
        let took = read(&unread);
        closer.join().unwrap();
        let left = *unread.lock().unwrap();
        let gone = *dropped.lock().unwrap();
        let total = took.saturating_add(gone).saturating_add(left);
        assert_eq!(total, 2, "a byte was taken twice or lost");
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_11_a_read_of_a_dissolved_case_takes_what_a_close_left() {
    a_read_against_a_close(Take::Clamped);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "a read took more than was there")]
fn case_model_11_twin_a_read_that_takes_what_it_chose_takes_dropped_bytes() {
    a_read_against_a_close(Take::Chosen);
}

/// Model (12)'s direction of a connection (D-2220): the unread bytes, the
/// pieces in flight by number with their bytes, whether the reading end
/// closed, and the header of the read that waits for data, under the
/// network's lock.
struct Flight {
    unread: usize,
    flying: Vec<(u64, usize)>,
    closed: bool,
    starved: Vec<Arc<AtomicU8>>,
}

/// How model (12)'s delay target moves its piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Land {
    /// By its number, under the lock: a piece that a close dropped is gone
    /// and moves nothing (the runtime's `DelayTimer::fire`, `Flow::arrive`).
    ByNumber,
    /// With bytes of its own that it carries: the twin, which lands a piece
    /// that the close dropped.
    Carried,
}

/// Model (12), D-2220, D-2222, D-2223: a write put a piece of two bytes in
/// flight, and the read waits for data, parked, while the piece's delay
/// target fires and the reading end closes, which drops what is in flight
/// to it. The target looks for its piece under the network's lock, moves
/// it into the unread bytes and serves the read; the close drops the unread
/// bytes and the pieces in flight and wakes the read as closed. Each
/// settles the read's header from `WAITING` and wakes it after releasing
/// the lock, so the read is woken exactly once, and no byte is unread after
/// the close: what the close dropped never lands.
fn delay_against_a_close(land: Land) {
    explore(move || {
        let header = Arc::new(AtomicU8::new(wait_header::WAITING));
        let net = Arc::new(Mutex::new(Flight {
            unread: 0,
            flying: vec![(7, 2)],
            closed: false,
            starved: vec![Arc::clone(&header)],
        }));
        let state = Arc::new(AtomicU8::new(state::PARKED));
        let woken = Arc::new(AtomicU8::new(0));
        let settle = |header: &AtomicU8, to: u8| {
            header
                .compare_exchange(wait_header::WAITING, to, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        };
        let target = {
            let (net, state, woken) = (Arc::clone(&net), Arc::clone(&state), Arc::clone(&woken));
            thread::spawn(move || {
                let served = {
                    let mut flight = net.lock().unwrap();
                    let landed = match land {
                        Land::ByNumber => {
                            let at = flight.flying.iter().position(|&(number, _)| number == 7);
                            at.map(|at| flight.flying.remove(at).1)
                        }
                        Land::Carried => {
                            flight.flying.retain(|&(number, _)| number != 7);
                            Some(2)
                        }
                    };
                    match landed {
                        Some(bytes) => {
                            flight.unread = flight.unread.saturating_add(bytes);
                            let first =
                                (!flight.starved.is_empty()).then(|| flight.starved.remove(0));
                            first.filter(|header| settle(header, wait_header::CLAIMED))
                        }
                        None => None,
                    }
                };
                if served.is_some() {
                    wake_finisher(&state, &woken);
                }
            })
        };
        let closer = {
            let (net, state, woken) = (Arc::clone(&net), Arc::clone(&state), Arc::clone(&woken));
            thread::spawn(move || {
                let taken = {
                    let mut flight = net.lock().unwrap();
                    flight.closed = true;
                    flight.unread = 0;
                    flight.flying.clear();
                    std::mem::take(&mut flight.starved)
                };
                for header in taken {
                    if settle(&header, wait_header::CLOSED) {
                        wake_finisher(&state, &woken);
                    }
                }
            })
        };
        target.join().unwrap();
        closer.join().unwrap();
        assert_eq!(
            woken.load(Ordering::SeqCst),
            1,
            "the read was not woken once"
        );
        let flight = net.lock().unwrap();
        assert!(flight.closed);
        assert_eq!(flight.flying, Vec::new(), "a piece stayed in flight");
        assert_eq!(
            flight.unread, 0,
            "a delayed piece landed after the close dropped it"
        );
    });
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
fn case_model_12_a_delay_and_a_close_drop_or_land_a_piece_once() {
    delay_against_a_close(Land::ByNumber);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "loom models switch stacks; fibers on Windows are M6 (D-545, D-714)"
)]
#[should_panic(expected = "a delayed piece landed after the close dropped it")]
fn case_model_12_twin_a_target_that_carries_its_bytes_lands_a_dropped_piece() {
    delay_against_a_close(Land::Carried);
}
