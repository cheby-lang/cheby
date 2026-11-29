//! `loom` models of taking turns in a controlled case (D-2041, D-2044,
//! D-1841; plan wave 2, step TN): exactly one member acts, whichever way a
//! park, a hand-over, a blocking job's wake or a retirement races the
//! fibers' wakers.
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
//! ever, and model (7)'s real timer fires whatever the turn, so it moves
//! the case's clock while a member acts.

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
