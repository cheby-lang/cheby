//! Tests of the decision points and handle checks of `std::fiber`,
//! `std::channel` and `std::selector` inside a case of a property
//! (D-2041, D-2043, D-2044, D-2055, D-2063, D-2067), and of the thread
//! backend's rules for them (D-2036, D-2072): the kernels driven from Rust
//! fibers, in cases opened as std's runner opens them (`property::start`,
//! `begin_case`, a scope whose body calls `sys_case_enter` first), and on
//! an isolated entry. The tests that claim an order of the fibers run at
//! one worker and at eight, with the migration stress mode off and on
//! ([`worker_counts`]), so that a fiber queued by mistake would run; the
//! others run on two workers. Every test checks that its domain holds no
//! object at its end.
//!
//! Each world is given as a lenient prefix of choices (D-2047): the choices
//! of the decisions with two candidates or more, in the order they are
//! taken, 0 past its end. The places in the world lines and the handle
//! panic need frames of generated code; the UI tests pin them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;

use super::cancel::cheby_fiber_sys_cancel;
use super::channel::{cheby_channel_sys_receive_now, cheby_channel_sys_send_now};
use super::detached_tests::{
    close_scope, config, detach, new_channel, open_scope, receive_on, release, send_on, spawn_into,
    unwinding, yield_until,
};
use super::join::cheby_fiber_sys_join;
use super::scope::cheby_rt_scope_open;
use super::select::{
    cheby_selector_sys_add_after, cheby_selector_sys_add_receive, cheby_selector_sys_new,
    cheby_selector_sys_select_now, cheby_selector_sys_wait, cheby_selector_take_selected,
};
use super::spawn::{cheby_fiber_sys_spawn, cheby_fiber_sys_spawn_with_stack};
use super::tests::{ctx_of, drop_word, dup, failure_of, int, result};
use super::yielding::cheby_fiber_sys_yield_now;
use crate::abi::Word;
use crate::alloc::Domain;
use crate::ctx::ExecCtx;
use crate::entry::{EntryConfig, EntryMode, EntryOutcome, run_task};
use crate::generic::tests::closure;
use crate::property::tests::raised_message;
use crate::property::{self, CaseFlags, Mode};
use crate::sched::case::CaseRef;
use crate::sched::{DetachedGroup, Runtime, testing};
use crate::values;

/// The flags of the cases here: output kept, nothing rendered.
const KEPT: CaseFlags = CaseFlags {
    render: false,
    keep_output: true,
    races: false,
    faults: false,
};

/// The rounds of each world that the tests of an order run at each of
/// [`worker_counts`].
const ROUNDS: usize = 4;

/// The worker counts and migration stress modes of the tests that claim
/// an order of the fibers: one worker and eight, each with the stress mode
/// off and on, as `sched::case_tests` runs its own.
fn worker_counts() -> impl Iterator<Item = (usize, bool)> {
    [1, 8]
        .into_iter()
        .flat_map(|threads| [false, true].map(|stress| (threads, stress)))
}

/// Runs `body` as a root of a new group in `runtime`, charging `domain`,
/// and returns the word it returned.
fn root(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    body: impl FnOnce(&ExecCtx) -> u64 + Send + 'static,
) -> u64 {
    let group = DetachedGroup::new();
    let outcome = testing::start_root_in(runtime, &config(domain), &group, body)
        .recv_timeout(testing::hang())
        .expect("the root fiber hung");
    match outcome {
        EntryOutcome::Returned(word) => word,
        other @ (EntryOutcome::Panicked(_)
        | EntryOutcome::Exited(_)
        | EntryOutcome::Deadlocked(_)) => panic!("the root did not return: {other:?}"),
    }
}

/// The case's world record and its count of decisions.
fn walked(me: &ExecCtx) -> (Vec<i64>, u64) {
    case_of(me).walked()
}

/// The case object of `me`'s case.
fn case_of(me: &ExecCtx) -> CaseRef {
    property::case_ref(me).expect("the fiber is in a case")
}

/// Opens a case on `me` that replays the world `world` leniently, inside
/// the case's scope as `run_body` opens it (D-2039); `body` runs in it.
/// The close of the case's own scope decides nothing (D-2043). Returns
/// what `body` returned and the world the case recorded.
fn case_on(me: &ExecCtx, world: Vec<i64>, body: impl FnOnce(&ExecCtx) -> u64) -> (u64, Vec<i64>) {
    property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, KEPT);
    let scope = open_scope(me);
    property::enter_case(me);
    let value = body(me);
    let before = walked(me).1;
    assert!(close_scope(me, scope), "the case's scope failed");
    assert_eq!(walked(me).1, before, "the case's own scope decided");
    property::end_case(me);
    (value, property::last_world(me))
}

/// Runs `body` in one case of a property that replays `world`, on a root
/// of a new group in `runtime` that charges `domain`: what it returned
/// and the world recorded.
fn in_case(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    world: Vec<i64>,
    body: impl FnOnce(&ExecCtx) -> u64 + Send + 'static,
) -> (u64, Vec<i64>) {
    let (sender, receiver) = mpsc::channel();
    root(runtime, domain, move |me| {
        assert!(property::start(me) > 0, "the property did not start");
        let outcome = case_on(me, world, body);
        property::end(me);
        sender.send(outcome).unwrap();
        0
    });
    receiver.recv().unwrap()
}

/// Runs `body` on an isolated entry, the thread backend's (D-2036), with a
/// property started, and checks that its domain holds no object after it.
fn on_thread_backend(body: impl FnOnce(&ExecCtx) + Send + 'static) {
    let domain = Domain::new();
    let config = EntryConfig {
        domain: Arc::clone(&domain),
        ..EntryConfig::new(EntryMode::Test)
    };
    // SAFETY: the task releases every word it makes.
    let outcome = unsafe {
        run_task(&config, move || {
            let me = crate::entry::current_fiber().unwrap();
            assert!(property::start(me) > 0, "the property did not start");
            body(me);
            property::end(me);
            1
        })
    };
    assert_eq!(outcome.unwrap(), EntryOutcome::Returned(1));
    assert_eq!(domain.live_objects(), 0, "the thread backend's domain");
}

/// `fiber::yield_now`'s kernel; false when it raised (a cancellation).
fn yield_now(me: &ExecCtx) -> bool {
    // SAFETY: the running fiber's context.
    unsafe { cheby_fiber_sys_yield_now(ctx_of(me)) };
    !unwinding(me)
}

/// `fiber::join`'s kernel on the borrowed `fiber`: its value, owned.
fn join(me: &ExecCtx, fiber: Word) -> Word {
    // SAFETY: the running fiber's context and a live `Fiber`, borrowed.
    unsafe { cheby_fiber_sys_join(ctx_of(me), fiber) }
}

/// `fiber::cancel`'s kernel on the borrowed `scope`.
fn cancel(me: &ExecCtx, scope: Word) {
    // SAFETY: the running fiber's context and a live `Scope`, borrowed.
    unsafe { cheby_fiber_sys_cancel(ctx_of(me), scope) };
}

/// `channel::sys_send_now` with `value` borrowed.
fn send_now(me: &ExecCtx, tx: Word, value: Word) -> i64 {
    // SAFETY: the running fiber's context, a live `Sender` and value.
    unsafe { cheby_channel_sys_send_now(ctx_of(me), tx, value) }
}

/// `channel::sys_receive_now`: whether it took something, the payload
/// released.
fn receive_now(me: &ExecCtx, rx: Word) -> bool {
    // SAFETY: the running fiber's context and a live `Receiver`.
    let word = unsafe { cheby_channel_sys_receive_now(ctx_of(me), rx) };
    if unwinding(me) {
        return false;
    }
    // SAFETY: an owned, live `Option`.
    let taken = unsafe { values::read_option(word) }.is_some();
    drop_word(word);
    taken
}

/// An empty selector, owned.
fn selector(me: &ExecCtx) -> Word {
    // SAFETY: the running fiber's context.
    unsafe { cheby_selector_sys_new(ctx_of(me)) }
}

/// `selector` (consumed) with a receive arm on the borrowed `rx`, whose
/// apply closure stands in as the integer `n`.
fn with_receive(me: &ExecCtx, selector: Word, rx: Word, n: i64) -> Word {
    // SAFETY: the running fiber's context and live values, borrowed.
    let next =
        unsafe { cheby_selector_sys_add_receive(ctx_of(me), selector, rx, values::int_word(n)) };
    drop_word(selector);
    next
}

/// `selector` (consumed) with a timer arm of zero, which is ready at once
/// and arms nothing (D-652), applied as the integer `n`.
fn with_zero_timer(me: &ExecCtx, selector: Word, n: i64) -> Word {
    // SAFETY: the running fiber's context and a live selector, borrowed.
    let next =
        unsafe { cheby_selector_sys_add_after(ctx_of(me), selector, 0, 0, values::int_word(n)) };
    drop_word(selector);
    next
}

/// The value that the select's receive arm chose, taken as std's closure
/// takes it, and released; `None` for a timer arm.
fn taken(me: &ExecCtx) -> Option<i64> {
    me.conc.select.holds_value().then(|| {
        // SAFETY: the running fiber's context; the receiver only fixes the
        // type, and `Nil` stands for it.
        let word = unsafe { cheby_selector_take_selected(ctx_of(me), values::nil()) };
        let value = result(word).unwrap();
        let n = int(value);
        drop_word(value);
        n
    })
}

/// `select` on the borrowed `selector`: the stand-in of the chosen arm and
/// the value it took.
fn select(me: &ExecCtx, selector: Word) -> (i64, Option<i64>) {
    // SAFETY: the running fiber's context and a live selector, borrowed.
    let apply = unsafe { cheby_selector_sys_wait(ctx_of(me), selector) };
    assert!(!unwinding(me), "select raised");
    (int(apply), taken(me))
}

/// `select_now` on the borrowed `selector`: as [`select`], or `None`.
fn select_now(me: &ExecCtx, selector: Word) -> Option<(i64, Option<i64>)> {
    // SAFETY: the running fiber's context and a live selector, borrowed.
    let word = unsafe { cheby_selector_sys_select_now(ctx_of(me), selector) };
    assert!(!unwinding(me), "select_now raised");
    // SAFETY: an owned, live `Option`.
    let apply = unsafe { values::read_option(word) };
    let chosen = apply.map(|apply| (int(apply), taken(me)));
    drop_word(word);
    chosen
}

/// The message of the panic that `operation` raised on `me` inside a scope
/// of the case that catches it, as a `fiber::scope` of the body would:
/// an `Explicit` panic at `<unknown location>`, since no generated frame
/// is published here (D-2032); `None` when nothing was raised.
fn caught(me: &ExecCtx, operation: impl FnOnce(&ExecCtx)) -> Option<String> {
    let scope = open_scope(me);
    operation(me);
    let message = raised_message(me);
    assert_eq!(
        close_scope(me, scope),
        message.is_none(),
        "the scope's outcome"
    );
    message
}

/// Ignores what an operation returned: a test that only looks at what it
/// raised.
fn ignore<T>(_: T) {}

/// What a kernel raised, by the name of the kernel.
type Seen = (&'static str, Option<String>);

/// The handle panic's message for `kind` (D-2055).
fn outside(kind: &str) -> Option<String> {
    let message = format!("a {kind} from outside the case was used inside it");
    (!kind.is_empty()).then_some(message)
}

/// D-1834, D-2041, D-2043, D-2044, D-2047: two fibers race to send on one
/// channel, and the body receives both values. The world decides who sends
/// first: with the empty world the first fiber spawned acts first when the
/// body waits (choice 0 at that pick), and with choice 1 there the second.
/// The world recorded holds every decision of two candidates or more. At
/// each of [`worker_counts`], a few rounds each.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_two_senders_race_both_ways_by_their_world() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let race = |world: Vec<i64>| {
            in_case(&runtime, &domain, world, |me| {
                let (tx, rx) = new_channel(me, 2);
                let scope = open_scope(me);
                for n in [1, 2] {
                    let tx = dup(tx);
                    let fiber = spawn_into(me, scope, move |member| {
                        let sent = send_on(member, tx, values::int_word(n));
                        drop_word(tx);
                        assert_eq!(sent.map(|sent| sent.is_ok()), Some(true));
                        values::nil()
                    });
                    release(fiber);
                }
                let first = receive_on(me, rx).unwrap().map(int).unwrap();
                let second = receive_on(me, rx).unwrap().map(int).unwrap();
                assert!(close_scope(me, scope));
                release(tx);
                release(rx);
                u64::try_from(first).unwrap() << 8 | u64::try_from(second).unwrap()
            })
        };
        for round in 0..ROUNDS {
            let at = format!("{threads} workers, stress {stress}, round {round}");
            let (order, world) = race(Vec::new());
            assert_eq!(
                order,
                1 << 8 | 2,
                "{at}: the empty world, the first fiber sends first"
            );
            assert!(world.iter().all(|&choice| choice == 0), "{at}: {world:?}");
            let (order, world) = race(vec![0, 0, 1]);
            assert_eq!(
                order,
                2 << 8 | 1,
                "{at}: choice 1 at the body's park, the second sends first"
            );
            assert_eq!(world.get(2), Some(&1), "{at}: {world:?}");
        }
        runtime.shutdown();
        assert_eq!(
            domain.live_objects(),
            0,
            "{threads} workers, stress {stress}"
        );
    }
}

/// D-2044, D-2067: a `select` with two ready arms takes the case's choice
/// among them, in the order the arms were added: the empty world takes the
/// first arm added, and choice 1 the second. `select_now` chooses the same
/// way. At each of [`worker_counts`].
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_select_with_two_ready_arms_follows_its_world() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let pick = |world: Vec<i64>, now: bool| {
            in_case(&runtime, &domain, world, move |me| {
                let (tx1, rx1) = new_channel(me, 1);
                let (tx2, rx2) = new_channel(me, 1);
                assert_eq!(
                    send_on(me, tx1, values::int_word(10)).map(|r| r.is_ok()),
                    Some(true)
                );
                assert_eq!(
                    send_on(me, tx2, values::int_word(20)).map(|r| r.is_ok()),
                    Some(true)
                );
                let first = with_receive(me, selector(me), rx1, 1);
                let both = with_receive(me, first, rx2, 2);
                let (arm, value) = if now {
                    select_now(me, both).unwrap()
                } else {
                    select(me, both)
                };
                assert_eq!(
                    value,
                    Some(arm.checked_mul(10).unwrap()),
                    "the arm took its own channel's value"
                );
                for word in [both, tx1, rx1, tx2, rx2] {
                    release(word);
                }
                u64::try_from(arm).unwrap()
            })
        };
        for now in [false, true] {
            let at = format!("{threads} workers, stress {stress}, now {now}");
            assert_eq!(pick(Vec::new(), now), (1, vec![0]), "{at}");
            assert_eq!(pick(vec![1], now), (2, vec![1]), "{at}");
        }
        runtime.shutdown();
        assert_eq!(
            domain.live_objects(),
            0,
            "{threads} workers, stress {stress}"
        );
    }
}

/// D-2033, D-2043: at `fiber::yield_now` the yielding fiber is the last
/// candidate, so choice 0 lets the other fiber of the case act before the
/// call returns, and choice 1 keeps the yielding fiber: the other fiber
/// never runs before the call returns. At each of [`worker_counts`], a
/// few rounds each, so that a fiber queued by mistake would run on another
/// worker.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_yield_with_two_fibers_switches_on_choice_0() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let ran_before_the_yield_returned = |world: Vec<i64>| {
            in_case(&runtime, &domain, world, |me| {
                let scope = open_scope(me);
                let ran = Arc::new(AtomicBool::new(false));
                let seen = Arc::clone(&ran);
                let fiber = spawn_into(me, scope, move |_| {
                    seen.store(true, Ordering::SeqCst);
                    values::nil()
                });
                assert!(yield_now(me));
                let early = ran.load(Ordering::SeqCst);
                assert!(close_scope(me, scope));
                release(fiber);
                u64::from(early)
            })
        };
        for round in 0..ROUNDS {
            let at = format!("{threads} workers, stress {stress}, round {round}");
            let (switched, world) = ran_before_the_yield_returned(Vec::new());
            assert_eq!(switched, 1, "{at}: choice 0 yields to the other fiber");
            assert_eq!(world.first(), Some(&0), "{at}");
            let (switched, world) = ran_before_the_yield_returned(vec![1]);
            assert_eq!(switched, 0, "{at}: choice 1 keeps the yielding fiber");
            assert_eq!(world.first(), Some(&1), "{at}");
        }
        runtime.shutdown();
        assert_eq!(
            domain.live_objects(),
            0,
            "{threads} workers, stress {stress}"
        );
    }
}

/// D-1840, D-2055, D-2063, D-2032: inside a case, every kernel here that
/// reads a handle made outside the case panics with the handle's bare type
/// name, before it does anything: `send`, `receive`, `send_now`,
/// `receive_now`, `select`, `select_now`, `join`, `cancel` and a spawn
/// into a `Scope` from outside. A selector whose base was made outside
/// panics already where an arm is added inside, and a selector made inside
/// with an arm on a `Receiver` from outside panics at `select` and
/// `select_now`. Handles made inside pass, and a scope from outside is
/// closed with no check.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_handle_from_outside_panics_where_it_is_used() {
    let runtime = testing::tuned(2, false, true);
    let domain = Domain::new();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let kept = Arc::clone(&seen);
    root(&runtime, &domain, move |me| {
        let held = open_scope(me);
        let (tx, rx) = new_channel(me, 4);
        let fiber = spawn_into(me, held, |_| values::nil());
        let foreign = with_receive(me, selector(me), rx, 1);
        let base = selector(me);
        assert!(property::start(me) > 0);
        case_on(me, Vec::new(), |me| {
            let value = values::int_word(7);
            let mut seen = kept.lock();
            seen.push(("send", caught(me, |me| ignore(send_on(me, tx, value)))));
            seen.push(("receive", caught(me, |me| ignore(receive_on(me, rx)))));
            seen.push(("send_now", caught(me, |me| ignore(send_now(me, tx, value)))));
            seen.push(("receive_now", caught(me, |me| ignore(receive_now(me, rx)))));
            seen.push(("join", caught(me, |me| ignore(join(me, fiber)))));
            seen.push(("cancel", caught(me, |me| cancel(me, held))));
            seen.push((
                "spawn",
                caught(me, |me| ignore(spawn_into(me, held, |_| values::nil()))),
            ));
            seen.push((
                "select of a selector from outside",
                caught(me, |me| {
                    // SAFETY: the running fiber's context and a live selector.
                    ignore(unsafe { cheby_selector_sys_wait(ctx_of(me), foreign) });
                }),
            ));
            seen.push((
                "select_now of a selector from outside",
                caught(me, |me| {
                    // SAFETY: as above.
                    ignore(unsafe { cheby_selector_sys_select_now(ctx_of(me), foreign) });
                }),
            ));
            seen.push((
                "an arm added to a base from outside",
                caught(me, |me| {
                    let (inner_tx, inner_rx) = new_channel(me, 1);
                    // SAFETY: the running fiber's context and live values.
                    ignore(unsafe {
                        cheby_selector_sys_add_receive(ctx_of(me), base, inner_rx, 0)
                    });
                    release(inner_tx);
                    release(inner_rx);
                }),
            ));
            let (own_tx, own_rx) = new_channel(me, 1);
            let mixed = with_receive(me, with_receive(me, selector(me), own_rx, 1), rx, 2);
            seen.push((
                "select of an arm from outside",
                caught(me, |me| {
                    // SAFETY: the running fiber's context and a live selector.
                    ignore(unsafe { cheby_selector_sys_wait(ctx_of(me), mixed) });
                }),
            ));
            seen.push((
                "select_now of an arm from outside",
                caught(me, |me| {
                    // SAFETY: as above.
                    ignore(unsafe { cheby_selector_sys_select_now(ctx_of(me), mixed) });
                }),
            ));
            seen.push((
                "a handle made inside",
                caught(me, |me| {
                    assert_eq!(send_now(me, own_tx, value), super::channel::SENT);
                    assert!(receive_now(me, own_rx));
                }),
            ));
            for word in [mixed, own_tx, own_rx] {
                release(word);
            }
            0
        });
        property::end(me);
        assert!(close_scope(me, held), "a scope from outside closes");
        for word in [tx, rx, fiber, foreign, base] {
            release(word);
        }
        0
    });
    let expected = [
        ("send", outside("Sender")),
        ("receive", outside("Receiver")),
        ("send_now", outside("Sender")),
        ("receive_now", outside("Receiver")),
        ("join", outside("Fiber")),
        ("cancel", outside("Scope")),
        ("spawn", outside("Scope")),
        ("select of a selector from outside", outside("Selector")),
        ("select_now of a selector from outside", outside("Selector")),
        ("an arm added to a base from outside", outside("Selector")),
        ("select of an arm from outside", outside("Receiver")),
        ("select_now of an arm from outside", outside("Receiver")),
        ("a handle made inside", None),
    ];
    assert_eq!(*seen.lock(), expected);
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// The decisions that each operation of
/// [`case_each_decision_point_counts_one_decision`] counts, in its order.
const DECISIONS: [(&str, u64); 21] = [
    ("channel::new", 0),
    ("channel::send", 1),
    ("channel::receive", 1),
    ("channel::send_now", 1),
    ("channel::receive_now", 1),
    ("selector::new", 0),
    ("selector::receive", 0),
    ("selector::after", 0),
    ("selector::select_now", 1),
    ("selector::select", 1),
    ("selector::select and take_selected", 1),
    ("selector::receive and after", 0),
    ("selector::select of two ready arms", 1),
    ("selector::select_now of two ready arms", 1),
    ("fiber::scope's open", 0),
    ("fiber::spawn", 1),
    ("fiber::join", 1),
    ("fiber::cancel", 1),
    ("fiber::yield_now", 1),
    ("fiber::spawn_with_stack", 1),
    ("fiber::scope's close", 1),
];

/// D-2043, D-2037, D-2075: each decision point here counts one decision of
/// a case in which the body's fiber acts alone (one candidate, nothing
/// recorded), and `channel::new`, `selector::new`, `receive`, `after`,
/// `take_selected` and a scope's open count none, nor does the close of
/// the case's own scope ([`case_on`]). A `select` or `select_now` with two
/// ready arms counts one decision too: its choice of an arm is recorded
/// and counts nothing of its own.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_each_decision_point_counts_one_decision() {
    let runtime = testing::tuned(2, false, true);
    let domain = Domain::new();
    let counts: Arc<Mutex<Vec<(&str, u64)>>> = Arc::default();
    let kept = Arc::clone(&counts);
    let (_, world) = in_case(&runtime, &domain, Vec::new(), move |me| {
        let mut counts = kept.lock();
        let mut count = |name, operation: &mut dyn FnMut()| {
            let before = walked(me).1;
            operation();
            assert!(!unwinding(me), "{name} raised");
            counts.push((name, walked(me).1.checked_sub(before).unwrap()));
        };
        let (mut tx, mut rx) = (0, 0);
        count("channel::new", &mut || (tx, rx) = new_channel(me, 4));
        count("channel::send", &mut || {
            ignore(send_on(me, tx, values::int_word(1)));
        });
        count("channel::receive", &mut || ignore(receive_on(me, rx)));
        count("channel::send_now", &mut || {
            ignore(send_now(me, tx, values::int_word(2)));
        });
        count("channel::receive_now", &mut || ignore(receive_now(me, rx)));
        let mut armed = 0;
        count("selector::new", &mut || armed = selector(me));
        count("selector::receive", &mut || {
            armed = with_receive(me, armed, rx, 1);
        });
        let mut zero = 0;
        count("selector::after", &mut || {
            zero = with_zero_timer(me, selector(me), 2);
        });
        count("selector::select_now", &mut || {
            assert_eq!(select_now(me, armed), None);
        });
        count("selector::select", &mut || {
            assert_eq!(select(me, zero), (2, None));
        });
        assert_eq!(send_now(me, tx, values::int_word(3)), super::channel::SENT);
        count("selector::select and take_selected", &mut || {
            assert_eq!(select(me, armed), (1, Some(3)));
        });
        // D-2075: two ready arms, a receive and a timer of zero: the choice
        // among them is recorded and counts no decision of its own.
        let mut both = 0;
        count("selector::receive and after", &mut || {
            let receive = with_receive(me, selector(me), rx, 1);
            both = with_zero_timer(me, receive, 2);
        });
        assert_eq!(send_now(me, tx, values::int_word(4)), super::channel::SENT);
        count("selector::select of two ready arms", &mut || {
            assert_eq!(select(me, both), (1, Some(4)));
        });
        assert_eq!(send_now(me, tx, values::int_word(5)), super::channel::SENT);
        count("selector::select_now of two ready arms", &mut || {
            assert_eq!(select_now(me, both), Some((1, Some(5))));
        });
        let mut scope = 0;
        count("fiber::scope's open", &mut || scope = open_scope(me));
        let mut fiber = 0;
        count("fiber::spawn", &mut || {
            fiber = spawn_into(me, scope, |_| values::int_word(5));
        });
        assert!(yield_now(me), "the fiber acts and ends");
        count("fiber::join", &mut || assert_eq!(int(join(me, fiber)), 5));
        count("fiber::cancel", &mut || cancel(me, scope));
        count("fiber::yield_now", &mut || assert!(yield_now(me)));
        count("fiber::spawn_with_stack", &mut || {
            let function = closure(&[values::int_word(0)]);
            // SAFETY: the running fiber's context, a live scope and closure;
            // the closure's `[0]` is no test action, so the fiber returns
            // `Nil` at once.
            let spawned =
                unsafe { cheby_fiber_sys_spawn_with_stack(ctx_of(me), scope, 1 << 20, function) };
            drop_word(function);
            release(spawned);
        });
        assert!(yield_now(me), "the second fiber ends");
        count("fiber::scope's close", &mut || {
            assert!(close_scope(me, scope));
        });
        for word in [tx, rx, armed, zero, both, fiber] {
            release(word);
        }
        0
    });
    assert_eq!(*counts.lock(), DECISIONS);
    assert_eq!(
        world,
        [0, 0, 0, 0],
        "the two arm choices, then the two yields to a fiber that waited"
    );
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// One member's scope, opened and closed: the decisions its close counted.
fn decisions_of_a_close(member: &ExecCtx) -> u64 {
    let scope = open_scope(member);
    let before = walked(member).1;
    assert!(close_scope(member, scope), "the member's scope failed");
    walked(member).1.checked_sub(before).unwrap()
}

/// D-2043, D-2063: the close of a user scope that a member of the case
/// opened counts one decision, as the body's does, for a member spawned
/// into a scope of the body and for a detached member. A detached member's
/// base scope carries the case's word (`ScopeState::new_base`), so a scope
/// it opens is a scope of the case, not the case's own. The empty world
/// keeps the closing member acting, so nothing else counts meanwhile.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_scope_closed_by_a_member_counts_one_decision() {
    let runtime = testing::tuned(2, false, true);
    let domain = Domain::new();
    let counts: Arc<Mutex<Vec<(&str, u64)>>> = Arc::default();
    let kept = Arc::clone(&counts);
    in_case(&runtime, &domain, Vec::new(), move |me| {
        let scope = open_scope(me);
        let scoped = Arc::clone(&kept);
        let fiber = spawn_into(me, scope, move |member| {
            let counted = decisions_of_a_close(member);
            scoped.lock().push(("a scoped member", counted));
            values::nil()
        });
        let detached = Arc::clone(&kept);
        detach(me, move |member| {
            let counted = decisions_of_a_close(member);
            detached.lock().push(("a detached member", counted));
            values::nil()
        });
        yield_until(me, || kept.lock().len() == 2);
        assert!(close_scope(me, scope));
        release(fiber);
        0
    });
    let mut counts = counts.lock().clone();
    counts.sort_unstable();
    assert_eq!(counts, [("a detached member", 1), ("a scoped member", 1)]);
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// G5 (D-2063), D-2058: a `fiber::timeout` opened outside a property
/// fires while two fibers of a case and the body pass decision points. The
/// cancellation drains the case: no choice is recorded once the body sees
/// it, the body's fiber closes the case's scopes and then, with its case
/// word still set, the timeout's scope from outside, with no handle panic,
/// and the timeout ends as an expired limit. Whether that close would
/// decide cannot be seen here, since nothing counts while a case drains
/// (D-2037), and a scope from outside is closed inside a case only while
/// it drains (D-2063); what is pinned is that it raises nothing and
/// records nothing.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_outer_timeout_unwinds_through_scopes_from_outside() {
    let runtime = testing::tuned(2, false, true);
    let domain = Domain::new();
    let frozen = root(&runtime, &domain, |me| {
        let limit = i64::try_from(testing::scaled(Duration::from_millis(100)).as_nanos()).unwrap();
        // SAFETY: the running fiber's context.
        let timeout = unsafe { cheby_rt_scope_open(ctx_of(me), true, 0, limit) };
        assert!(property::start(me) > 0);
        property::begin_case(me, Mode::Generate, Vec::new(), Vec::new(), 7, KEPT);
        let own = open_scope(me);
        property::enter_case(me);
        let case = case_of(me);
        let scope = open_scope(me);
        for _ in 0..2 {
            let fiber = spawn_into(me, scope, |member| {
                while yield_now(member) {
                    thread::sleep(Duration::from_millis(1));
                }
                0
            });
            release(fiber);
        }
        while yield_now(me) {
            thread::sleep(Duration::from_millis(1));
        }
        let (record, decisions) = case.walked();
        assert!(decisions > 0);
        assert!(!close_scope(me, scope), "the cancellation passes through");
        assert!(!close_scope(me, own), "and through the case's scope");
        assert!(unwinding(me));
        assert_eq!(me.sched.case(), case.id(), "the case word is still set");
        assert!(
            !close_scope(me, timeout),
            "the timeout's scope ends the run"
        );
        assert_eq!(failure_of(me).0, 1, "an expired limit");
        assert_eq!(me.sched.case(), 0, "the run's end closed the case");
        assert_eq!(
            case.walked().0,
            record,
            "nothing recorded after the cancellation"
        );
        u64::try_from(record.len()).unwrap()
    });
    assert!(frozen < 100_000);
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-2036, D-2071, D-2072: on the thread backend, which has no controlled
/// cases until M6, `fiber::spawn` and `spawn_with_stack` in a case fail it
/// with wave 1's panic, and a handle from outside the case panics as on
/// native.
// @decisions: D-2036, D-2072
#[test]
fn case_the_thread_backend_refuses_spawns_and_checks_handles() {
    on_thread_backend(|me| {
        let (tx, rx) = new_channel(me, 1);
        case_on(me, Vec::new(), |me| {
            let message = caught(me, |me| ignore(send_on(me, tx, values::int_word(1))));
            assert_eq!(message, outside("Sender"));
            let (own_tx, own_rx) = new_channel(me, 1);
            assert_eq!(
                caught(me, |me| ignore(send_now(me, own_tx, values::nil()))),
                None
            );
            release(own_tx);
            release(own_rx);
            0
        });
        let spawned = "a case spawned a fiber, and controlled cases are not built yet";
        for with_stack in [false, true] {
            property::begin_case(me, Mode::Lenient, Vec::new(), Vec::new(), 0, KEPT);
            let message = caught(me, |me| {
                let scope = open_scope(me);
                let function = closure(&[values::int_word(0)]);
                // SAFETY: the running fiber's context, a live scope and
                // closure.
                let fiber = unsafe {
                    if with_stack {
                        cheby_fiber_sys_spawn_with_stack(ctx_of(me), scope, 1 << 20, function)
                    } else {
                        cheby_fiber_sys_spawn(ctx_of(me), scope, function)
                    }
                };
                drop_word(function);
                assert_eq!(fiber, 0, "the spawn raised");
                let message = raised_message(me);
                assert!(!close_scope(me, scope), "the panic is the scope's cause");
                assert_eq!(
                    message.as_deref(),
                    Some(spawned),
                    "with_stack: {with_stack}"
                );
            });
            assert_eq!(message, None, "the inner scope caught it");
            assert_eq!(
                property::end_case(me) & property::status::ENDED,
                property::status::ENDED,
                "the panic ends the case"
            );
        }
        release(tx);
        release(rx);
    });
}
