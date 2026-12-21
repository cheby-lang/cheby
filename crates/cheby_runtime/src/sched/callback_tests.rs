//! Fibers that park and yield inside kernel callbacks (D-2652, D-2697).
//! Nothing pins such a fiber to its worker, so the kernel's frames below
//! the closure resume on another thread. The tests go through the kernels
//! a Cheby program reaches, `map::upsert` used as a value and the walks of
//! `==` and debug text that call D-342's hooks, with trampolines that park
//! or yield where generated code would.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::testing::{Mailbox, config, hang, scaled, spawn, start_root_with, tuned};
use super::{AfterSwitch, park};
use crate::abi::{self, Word, layout as ids};
use crate::alloc;
use crate::ctx::ExecCtx;
use crate::entry::{Callbacks, EntryConfig, EntryOutcome, MIN_STACK_SIZE};
use crate::generic::tests::{captures, closure};
use crate::hamt::{cheby_map_get, cheby_map_new, cheby_map_upsert};
use crate::layout::{self, FieldKind, LayoutInfo};
use crate::object::{self, read_field, word_to_ptr, write_field};
use crate::{rc, values};

/// How long a test waits for something that should happen soon: 10 s
/// times `CHEBY_HARNESS_SCALE` (D-872).
fn cap() -> Duration {
    scaled(Duration::from_secs(10))
}

/// A closure of one capture, the address of `shared` as an `Int`, through
/// which a test's trampoline reaches what the test shares with it.
/// `shared` must outlive the closure's calls.
fn closure_over<T>(shared: &Arc<T>) -> Word {
    let address = i64::try_from(Arc::as_ptr(shared).expose_provenance()).unwrap();
    closure(&[values::int_word(address)])
}

/// What a closure built by [`closure_over`] names.
///
/// # Safety
///
/// `closure` was built by [`closure_over`] over a `T`, which outlives the
/// reference.
unsafe fn shared_of<'a, T>(closure: Word) -> &'a T {
    // SAFETY: forwarded from the caller: a live closure of one capture.
    let capture = unsafe { captures(closure) }.first().copied().unwrap();
    // SAFETY: the capture is a tagged `Int`.
    let address = usize::try_from(unsafe { values::word_to_i64(capture) }).unwrap();
    // SAFETY: forwarded from the caller: the address of a live `T`.
    unsafe { &*std::ptr::with_exposed_provenance::<T>(address) }
}

/// The `Int` in a borrowed `Option<Int>`, or `None`.
///
/// # Safety
///
/// `option` is a live `Option<Int>`.
unsafe fn option_int(option: Word) -> Option<i64> {
    // SAFETY: forwarded from the caller.
    unsafe { values::read_option(option) }.map(|word| {
        // SAFETY: the payload is an `Int`.
        unsafe { values::word_to_i64(word) }
    })
}

/// What the first test's trampoline shares with it.
#[derive(Default)]
struct Gate {
    /// Where the closure waits.
    mailbox: Mailbox,
    /// The worker the fiber parked on inside the callback, plus one.
    parked_on: AtomicUsize,
    /// The worker it resumed on, plus one.
    resumed_on: AtomicUsize,
}

/// The trampoline of a one-parameter closure over a [`Gate`]: it parks on
/// the gate's mailbox, as a closure that receives on a channel does, and
/// returns the word it got as an `Int`, releasing its argument.
unsafe extern "C" fn parks_on_the_gate(ctx: *mut ExecCtx, closure: u64, argument: u64) -> u64 {
    // SAFETY: the running fiber's control block, and the test's closure,
    // whose gate the test keeps.
    let (me, gate) = unsafe { (&*ctx, shared_of::<Gate>(closure)) };
    gate.parked_on
        .store(me.sched.worker().wrapping_add(1), Ordering::SeqCst);
    let word = gate.mailbox.receive(me);
    gate.resumed_on
        .store(me.sched.worker().wrapping_add(1), Ordering::SeqCst);
    // SAFETY: the trampoline owns its argument.
    unsafe { rc::drop(argument) };
    values::int_word(i64::try_from(word).unwrap_or(-1))
}

/// D-2652, H3.1's done-when: a fiber parked inside a kernel callback
/// resumes on another worker. The root calls `map::upsert` as a value,
/// and its closure parks. A second fiber, on the runtime's one worker,
/// then starts a second worker, wakes the root into its own worker's
/// deque, and keeps that worker busy, with no entry check, until the root
/// has resumed. Only the new worker can resume it, by stealing it, and the
/// kernel's frames finish the upsert there. Under D-687's pin the root
/// waited in its worker's targeted queue, which no other worker reads,
/// until the busy fiber gave up: D-1321's first limit.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_fiber_parked_inside_a_callback_resumes_on_another_worker() {
    let runtime = tuned(1, false, true);
    let gate = Arc::new(Gate::default());
    let gave_up = Arc::new(AtomicBool::new(false));
    let entry = EntryConfig {
        callbacks: Callbacks {
            t1: Some(parks_on_the_gate),
            ..Callbacks::default()
        },
        ..config(MIN_STACK_SIZE)
    };
    let domain = Arc::clone(&entry.domain);
    let outcome = {
        let (gate, gave_up) = (Arc::clone(&gate), Arc::clone(&gave_up));
        start_root_with(&runtime, &entry, move |me| {
            {
                let (gate, gave_up) = (Arc::clone(&gate), Arc::clone(&gave_up));
                spawn(me, false, move |fiber| {
                    // One worker: the root runs until it parks.
                    while !gate.mailbox.parked() {
                        park(fiber, AfterSwitch::Requeue);
                    }
                    let Some(shared) = fiber.sched.runtime() else {
                        gave_up.store(true, Ordering::SeqCst);
                        return;
                    };
                    shared.set_thread_count(2);
                    // Woken by a running fiber, the root goes to this
                    // worker's deque, which the new worker steals from.
                    gate.mailbox.send(7, false);
                    let begun = Instant::now();
                    while gate.resumed_on.load(Ordering::SeqCst) == 0 {
                        if begun.elapsed() > cap() {
                            gave_up.store(true, Ordering::SeqCst);
                            break;
                        }
                        std::hint::spin_loop();
                    }
                });
            }
            let update = closure_over(&gate);
            let key = values::int_word(1);
            // SAFETY: the static empty map, a tagged key and a closure of
            // one parameter whose trampoline the entry has, all borrowed.
            let map = unsafe { cheby_map_upsert(cheby_map_new(), key, update) };
            // SAFETY: a live map and key, borrowed; the result is owned.
            let found = unsafe { cheby_map_get(map, key) };
            // SAFETY: an `Option<Int>`.
            let value = unsafe { option_int(found) };
            // SAFETY: the references this fiber owns.
            unsafe {
                rc::drop(found);
                rc::drop(map);
                rc::drop(update);
            }
            value
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or(u64::MAX)
        })
    };
    let word = match outcome.recv_timeout(hang()) {
        Ok(EntryOutcome::Returned(word)) => word,
        other => panic!("the root fiber did not return: {other:?}"),
    };
    runtime.shutdown();
    assert!(
        !gave_up.load(Ordering::SeqCst),
        "the root waited for the worker it parked on"
    );
    assert_eq!(word, 7, "the upsert stored the closure's result");
    let parked_on = gate.parked_on.load(Ordering::SeqCst);
    let resumed_on = gate.resumed_on.load(Ordering::SeqCst);
    assert!(parked_on != 0 && resumed_on != 0);
    assert_ne!(
        parked_on, resumed_on,
        "the fiber resumed on the worker it parked on"
    );
    assert_eq!(domain.live_objects(), 0);
}

/// How many times a callback of the tests below resumed on another worker
/// than the one it yielded on.
#[derive(Default)]
struct Moves(AtomicU64);

impl Moves {
    /// Yields `me` as a preemption at an entry check does, and counts a
    /// move when it resumes on another worker.
    fn yield_once(&self, me: &ExecCtx) {
        let before = me.sched.worker();
        park(me, AfterSwitch::Requeue);
        if me.sched.worker() != before {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// The trampoline of a one-parameter closure over [`Moves`], an update of
/// `map::upsert`: it yields twice and returns one more than the value it
/// got, or 1 for `None`, releasing its argument.
unsafe extern "C" fn yields_and_counts(ctx: *mut ExecCtx, closure: u64, previous: u64) -> u64 {
    // SAFETY: the running fiber's control block, and the test's closure,
    // whose counter the test keeps.
    let (me, moves) = unsafe { (&*ctx, shared_of::<Moves>(closure)) };
    moves.yield_once(me);
    moves.yield_once(me);
    // SAFETY: an owned `Option<Int>`, released once read.
    let count = unsafe { option_int(previous) }.unwrap_or(0);
    // SAFETY: as above.
    unsafe { rc::drop(previous) };
    values::int_word(count.wrapping_add(1))
}

/// D-2652, D-1320: the migration stress mode moves fibers inside kernel
/// callbacks too, and the kernel's frames resume wherever they land.
/// Three fibers each update a map of their own 100 times with
/// `map::upsert` as a value, whose closure yields twice. Every update
/// lands, the domain frees everything, and callbacks moved. Under
/// `runtime-stress` both sanitizers watch the kernel's frames move
/// between threads.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_stress_mode_moves_fibers_inside_kernel_callbacks() {
    const FIBERS: u64 = 3;
    const UPDATES: i64 = 100;
    let runtime = tuned(4, true, true);
    let moves = Arc::new(Moves::default());
    let entry = EntryConfig {
        callbacks: Callbacks {
            t1: Some(yields_and_counts),
            ..Callbacks::default()
        },
        ..config(MIN_STACK_SIZE)
    };
    let domain = Arc::clone(&entry.domain);
    let outcome = {
        let moves = Arc::clone(&moves);
        start_root_with(&runtime, &entry, move |me| {
            let done = Arc::new(AtomicU64::new(0));
            let right = Arc::new(AtomicU64::new(0));
            for _ in 0..FIBERS {
                let (moves, done, right) =
                    (Arc::clone(&moves), Arc::clone(&done), Arc::clone(&right));
                spawn(me, false, move |fiber| {
                    let update = closure_over(&moves);
                    let key = values::int_word(5);
                    let mut map = cheby_map_new();
                    for _ in 0..UPDATES {
                        // SAFETY: a live map, a tagged key and a closure of
                        // one parameter whose trampoline the entry has.
                        let next = unsafe { cheby_map_upsert(map, key, update) };
                        // SAFETY: the reference this fiber owns.
                        unsafe { rc::drop(map) };
                        map = next;
                    }
                    // SAFETY: a live map and key, borrowed.
                    let found = unsafe { cheby_map_get(map, key) };
                    // SAFETY: an `Option<Int>`.
                    if unsafe { option_int(found) } == Some(UPDATES) {
                        right.fetch_add(1, Ordering::SeqCst);
                    }
                    // SAFETY: the references this fiber owns.
                    unsafe {
                        rc::drop(found);
                        rc::drop(map);
                        rc::drop(update);
                    }
                    let _ = fiber;
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            let begun = Instant::now();
            while done.load(Ordering::SeqCst) < FIBERS && begun.elapsed() < cap() {
                park(me, AfterSwitch::Requeue);
            }
            right.load(Ordering::SeqCst)
        })
    };
    let right = match outcome.recv_timeout(hang()) {
        Ok(EntryOutcome::Returned(word)) => word,
        other => panic!("the root fiber did not return: {other:?}"),
    };
    runtime.shutdown();
    assert_eq!(right, FIBERS, "a fiber's map lost an update");
    assert!(
        moves.0.load(Ordering::SeqCst) > 0,
        "no callback moved to another worker"
    );
    assert_eq!(domain.live_objects(), 0);
}

/// The code word of the hook closures.
const HOOK: u64 = 0x40;

/// A hook closure, which the layout table keeps for ever.
fn hook() -> Word {
    let obj = alloc::alloc_object(16, abi::header(1, 1, ids::CLOSURE));
    // SAFETY: initializing a fresh closure with no captures.
    unsafe { write_field(obj, 8, HOOK | 1) };
    let word = object::ptr_to_word(obj);
    // SAFETY: the layout table keeps it for ever.
    unsafe { alloc::forget(word) };
    word
}

/// The moves of the hooks below: hook closures capture nothing.
static HOOK_MOVES: Moves = Moves(AtomicU64::new(0));

/// The raw field of a value of the hooked type.
///
/// # Safety
///
/// `word` is a live value of the hooked type.
unsafe fn field(word: Word) -> u64 {
    // SAFETY: forwarded from the caller: one raw field at offset 8.
    unsafe { read_field(word_to_ptr(word), 8) }
}

/// The `equal` hook's trampoline: yields, then compares the raw fields,
/// releasing both arguments.
unsafe extern "C" fn yielding_equal(ctx: *mut ExecCtx, _: u64, a: u64, b: u64) -> u64 {
    // SAFETY: the running fiber's control block.
    HOOK_MOVES.yield_once(unsafe { &*ctx });
    // SAFETY: two live values of the hooked type, owned.
    unsafe {
        let same = field(a) == field(b);
        rc::drop(a);
        rc::drop(b);
        values::bool_word(same)
    }
}

/// The `debug` hook's trampoline: yields, then returns `"h"` and its
/// field, releasing its argument.
unsafe extern "C" fn yielding_debug(ctx: *mut ExecCtx, _: u64, value: u64) -> u64 {
    // SAFETY: the running fiber's control block.
    HOOK_MOVES.yield_once(unsafe { &*ctx });
    // SAFETY: a live value of the hooked type, owned.
    unsafe {
        let text = values::string(&format!("h{}", field(value)));
        rc::drop(value);
        text
    }
}

/// D-2652, D-342: the walks of `==` and of debug text, whose worklists
/// are scratch buffers charged to the fiber (`alloc::scratch`), resume on
/// another worker when a hook they call yields and moves, and finish
/// right. A tuple of 16 values of a hooked type is compared with an equal
/// one and with one that differs last, and printed, on a lone fiber in the
/// migration stress mode, which moves it at every yield.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn walks_that_call_hooks_resume_on_another_worker() {
    const LEN: u64 = 16;
    let runtime = tuned(4, true, true);
    let entry = EntryConfig {
        callbacks: Callbacks {
            t1: Some(yielding_debug),
            t2: Some(yielding_equal),
            ..Callbacks::default()
        },
        ..config(MIN_STACK_SIZE)
    };
    let domain = Arc::clone(&entry.domain);
    let key = layout::type_key("callback_tests", "Hooked");
    let id = layout::register_consecutive(vec![
        LayoutInfo::ctor("callback_tests.Hooked.Hooked", 0, &[(FieldKind::Int, None)])
            .named("Hooked", "Hooked", false, key),
    ])
    .unwrap();
    layout::set_hooks(id, [hook(), hook(), hook()]).unwrap();
    let outcome = start_root_with(&runtime, &entry, move |me| {
        let make = |last: u64| {
            let items: Vec<Word> = (0..LEN)
                .map(|index| {
                    let obj = alloc::alloc_object(16, abi::header(1, 0, id));
                    let raw = if index + 1 == LEN { last } else { index };
                    // SAFETY: a fresh object with one raw field.
                    unsafe { write_field(obj, 8, raw) };
                    object::ptr_to_word(obj)
                })
                .collect();
            values::tuple(&items)
        };
        let (a, same, other) = (make(LEN - 1), make(LEN - 1), make(99));
        let ctx = std::ptr::from_ref(me).cast_mut();
        // SAFETY: live values of one type, borrowed, on the running fiber.
        let (equal, differs, text) = unsafe {
            (
                crate::helpers::cheby_rt_equal(ctx, a, same, 0),
                crate::helpers::cheby_rt_equal(ctx, a, other, 0),
                crate::generic::debug_string(a),
            )
        };
        let expected: Vec<String> = (0..LEN).map(|index| format!("h{index}")).collect();
        let printed = text == format!("({})", expected.join(", "));
        // SAFETY: the references this fiber owns.
        unsafe {
            rc::drop(a);
            rc::drop(same);
            rc::drop(other);
        }
        u64::from(equal) | u64::from(!differs) << 1 | u64::from(printed) << 2
    });
    let word = match outcome.recv_timeout(hang()) {
        Ok(EntryOutcome::Returned(word)) => word,
        other => panic!("the root fiber did not return: {other:?}"),
    };
    runtime.shutdown();
    assert_eq!(word, 0b111, "equal | differs << 1 | printed << 2");
    assert!(
        HOOK_MOVES.0.load(Ordering::SeqCst) > 0,
        "no hook moved to another worker"
    );
    assert_eq!(domain.live_objects(), 0);
}
