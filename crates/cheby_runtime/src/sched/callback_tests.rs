//! Fibers that park and yield inside kernel callbacks (D-2652, D-2697).
//! Nothing pins such a fiber to its worker, so the kernel's frames below
//! the closure resume on another thread. The tests go through the kernels
//! a Cheby program reaches, the walks of `==` and debug text that call
//! D-342's hooks, the only ones that call closures (D-3117), with
//! trampolines that park or yield where generated code would.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use super::testing::{Mailbox, config, hang, scaled, spawn, start_root_with, tuned};
use super::{AfterSwitch, park};
use crate::abi::{self, Word, layout as ids};
use crate::alloc;
use crate::ctx::ExecCtx;
use crate::entry::{Callbacks, EntryConfig, EntryOutcome, MIN_STACK_SIZE};
use crate::layout::{self, FieldKind, LayoutInfo};
use crate::object::{self, read_field, word_to_ptr, write_field};
use crate::{rc, values};

/// How long a test waits for something that should happen soon: 10 s
/// times `CHEBY_HARNESS_SCALE` (D-872).
fn cap() -> Duration {
    scaled(Duration::from_secs(10))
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

/// The gate of the hook below: hook closures capture nothing.
static GATE: LazyLock<Gate> = LazyLock::new(Gate::default);

/// The `equal` hook's trampoline of the first test: it parks on the gate's
/// mailbox, as a hook that receives on a channel would, and says whether
/// the word it got is 7, releasing both arguments.
unsafe extern "C" fn parks_on_the_gate(ctx: *mut ExecCtx, _: u64, a: u64, b: u64) -> u64 {
    // SAFETY: the running fiber's control block.
    let me = unsafe { &*ctx };
    GATE.parked_on
        .store(me.sched.worker().wrapping_add(1), Ordering::SeqCst);
    let word = GATE.mailbox.receive(me);
    GATE.resumed_on
        .store(me.sched.worker().wrapping_add(1), Ordering::SeqCst);
    // SAFETY: the trampoline owns its arguments.
    unsafe {
        rc::drop(a);
        rc::drop(b);
    }
    values::bool_word(word == 7)
}

/// D-2652, H3.1's done-when: a fiber parked inside a kernel callback
/// resumes on another worker. The root compares two values of a hooked
/// type, and the hook parks. A second fiber, on the runtime's one worker,
/// then starts a second worker, wakes the root into its own worker's
/// deque, and keeps that worker busy, with no entry check, until the root
/// has resumed. Only the new worker can resume it, by stealing it, and the
/// kernel's frames finish the comparison there. Under D-687's pin the root
/// waited in its worker's targeted queue, which no other worker reads,
/// until the busy fiber gave up: D-1321's first limit.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_fiber_parked_inside_a_callback_resumes_on_another_worker() {
    let runtime = tuned(1, false, true);
    let gave_up = Arc::new(AtomicBool::new(false));
    let entry = EntryConfig {
        callbacks: Callbacks {
            t2: Some(parks_on_the_gate),
            ..Callbacks::default()
        },
        ..config(MIN_STACK_SIZE)
    };
    let domain = Arc::clone(&entry.domain);
    let id = hooked_type("Parked");
    let outcome = {
        let gave_up = Arc::clone(&gave_up);
        start_root_with(&runtime, &entry, move |me| {
            {
                let gave_up = Arc::clone(&gave_up);
                spawn(me, false, move |fiber| {
                    // One worker: the root runs until it parks.
                    while !GATE.mailbox.parked() {
                        park(fiber, AfterSwitch::Requeue);
                    }
                    let Some(shared) = fiber.sched.runtime() else {
                        gave_up.store(true, Ordering::SeqCst);
                        return;
                    };
                    shared.set_thread_count(2);
                    // Woken by a running fiber, the root goes to this
                    // worker's deque, which the new worker steals from.
                    GATE.mailbox.send(7, false);
                    let begun = Instant::now();
                    while GATE.resumed_on.load(Ordering::SeqCst) == 0 {
                        if begun.elapsed() > cap() {
                            gave_up.store(true, Ordering::SeqCst);
                            break;
                        }
                        std::hint::spin_loop();
                    }
                });
            }
            let (a, b) = (hooked_value(id, 1), hooked_value(id, 1));
            let ctx = std::ptr::from_ref(me).cast_mut();
            // SAFETY: live values of one type, borrowed, on the running fiber.
            let equal = unsafe { crate::helpers::cheby_rt_equal(ctx, a, b, 0) };
            // SAFETY: the references this fiber owns.
            unsafe {
                rc::drop(a);
                rc::drop(b);
            }
            u64::from(equal)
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
    assert_eq!(word, 1, "the comparison has the hook's result");
    let parked_on = GATE.parked_on.load(Ordering::SeqCst);
    let resumed_on = GATE.resumed_on.load(Ordering::SeqCst);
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

/// A type with one raw field, registered as `name` with the three hooks:
/// its layout id.
fn hooked_type(name: &str) -> abi::LayoutId {
    let key = layout::type_key("callback_tests", name);
    let ctor = format!("callback_tests.{name}.{name}");
    let id = layout::register_consecutive(vec![
        LayoutInfo::ctor(&ctor, 0, &[(FieldKind::Int, None)]).named(name, name, false, key),
    ])
    .unwrap();
    layout::set_hooks(id, [hook(), hook(), hook()]).unwrap();
    id
}

/// A fresh value of the hooked type `id`.
fn hooked_value(id: abi::LayoutId, raw: u64) -> Word {
    let obj = alloc::alloc_object(16, abi::header(1, 0, id));
    // SAFETY: a fresh object with one raw field.
    unsafe { write_field(obj, 8, raw) };
    object::ptr_to_word(obj)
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
    let id = hooked_type("Hooked");
    let outcome = start_root_with(&runtime, &entry, move |me| {
        let make = |last: u64| {
            let items: Vec<Word> = (0..LEN)
                .map(|index| hooked_value(id, if index + 1 == LEN { last } else { index }))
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
