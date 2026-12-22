//! The tests of `std::time`'s kernels (`time.rs`, D-985, D-1021, D-1058):
//! `time_kernel_*` for the clocks, the clock in context (D-1597) and the
//! declarations in `std/time.cheby`,
//! `time_sleep_*` for `sys_sleep` on Rust-level fibers of a runtime (the
//! harness of `fiber_ops::detached_tests`, no JIT). The deadlock report of
//! an endless sleep is tested by `sched::deadlock_tests`'s
//! `deadlock_sleep_*`, and the races by `fiber_ops::sleep_models`.
//!
//! Every time is measured on the fiber that waits, right where the event
//! happens, and only lower bounds are asserted, except that a cancelled
//! sleep of an hour must return within [`testing::hang`], and a timeout
//! in a case whose member is woken often from outside must fire while the
//! host still writes.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;

use crate::abi::Word;
use crate::alloc::Domain;
use crate::context::{cheby_context_sys_bind, cheby_context_sys_restore};
use crate::ctx::ExecCtx;
use crate::entry::{EntryConfig, EntryMode, EntryOutcome, run_entry, run_task};
use crate::fiber_ops::Owned;
use crate::fiber_ops::detached_tests::{
    self, close_scope, hold, new_channel, open_scope, receive_on, release, root_outcome, send_on,
    spawn_into, unwinding, yield_until,
};
use crate::fiber_ops::scope::{cheby_fiber_take_failure, cheby_rt_scope_open};
use crate::property::tests::{in_a_case, raised_message};
use crate::property::{self, Mode, Uncontrolled};
use crate::sched::case::{CaseRef, Phase};
use crate::sched::io::{Direction, IoHandle};
use crate::sched::testing;
use crate::time::{
    ASYNC_KERNELS, CONTEXT_KERNELS, PROVIDED, cheby_time_sys_monotonic,
    cheby_time_sys_monotonic_unless_provided, cheby_time_sys_now,
    cheby_time_sys_now_unless_provided, cheby_time_sys_sleep, origin, signatures, since_epoch,
    since_origin,
};
use crate::values;

/// The thread counts of the tests that start a runtime.
const THREADS: [usize; 2] = [1, 4];

/// The nanoseconds in a second.
const BILLION: i64 = 1_000_000_000;

fn ctx_ptr(me: &ExecCtx) -> *mut ExecCtx {
    std::ptr::from_ref(me).cast_mut()
}

/// Runs `body` as the root fiber of a new runtime of `threads` workers,
/// requires that it returns and that nothing leaked once the runtime has
/// stopped, and gives back what `body` computed, for the test thread to
/// assert.
fn on_root<T: Send + 'static>(
    threads: usize,
    body: impl FnOnce(&ExecCtx) -> T + Send + 'static,
) -> T {
    let runtime = testing::runtime(threads);
    let domain = Domain::new();
    let (sender, received) = mpsc::channel();
    let outcome = root_outcome(&runtime, &domain, move |me| {
        let value = body(me);
        sender.send(value).ok();
        7
    });
    runtime.shutdown();
    assert_eq!(outcome, EntryOutcome::Returned(7));
    assert_eq!(domain.live_objects(), 0, "objects leaked");
    received.recv().expect("the root sent nothing")
}

/// A clock kernel's `(Int, Int)`, read and released.
fn pair(word: Word) -> (i64, i64) {
    // SAFETY: a live tuple of two `Int`s that the kernel returned, owned;
    // its fields are read before it is released.
    let pair = unsafe {
        let fields = values::read_tuple(word);
        (
            values::word_to_i64(fields[0]),
            values::word_to_i64(fields[1]),
        )
    };
    release(word);
    pair
}

/// The monotonic kernel's reading on the running fiber `me`.
fn monotonic(me: &ExecCtx) -> (i64, i64) {
    // SAFETY: the running fiber's context.
    pair(unsafe { cheby_time_sys_monotonic(ctx_ptr(me)) })
}

/// The wall kernel's reading on the running fiber `me`.
fn wall(me: &ExecCtx) -> (i64, i64) {
    // SAFETY: the running fiber's context.
    pair(unsafe { cheby_time_sys_now(ctx_ptr(me), 0) })
}

/// `(seconds, nanoseconds)` as nanoseconds.
fn nanos((seconds, nanoseconds): (i64, i64)) -> i128 {
    i128::from(seconds)
        .saturating_mul(i128::from(BILLION))
        .saturating_add(i128::from(nanoseconds))
}

/// Nanoseconds as a `Duration`'s `(seconds, nanoseconds)`, the nanoseconds
/// from 0 to 999 999 999 (D-650), as `std::time` passes a span.
fn parts(total: i128) -> (i64, i64) {
    let billion = i128::from(BILLION);
    (
        i64::try_from(total.div_euclid(billion)).unwrap(),
        i64::try_from(total.rem_euclid(billion)).unwrap(),
    )
}

/// `sys_sleep` for the span `(seconds, nanoseconds)`: whether it raised (a
/// cancellation), with the flag set then.
fn sleep(me: &ExecCtx, (seconds, nanoseconds): (i64, i64)) -> bool {
    // SAFETY: the running fiber's context.
    unsafe { cheby_time_sys_sleep(ctx_ptr(me), seconds, nanoseconds) };
    unwinding(me)
}

/// The running fiber's runtime's live timers.
fn pending_timers(me: &ExecCtx) -> usize {
    me.sched
        .runtime()
        .map_or(0, |runtime| runtime.timers_pending())
}

/// Runs `body` on an isolated entry, the thread backend's (D-2036), and
/// gives back what it computed; nothing may leak.
fn on_thread_backend<T: Send + 'static>(body: impl FnOnce(&ExecCtx) -> T + Send + 'static) -> T {
    let domain = Domain::new();
    let config = EntryConfig {
        domain: Arc::clone(&domain),
        ..EntryConfig::new(EntryMode::Test)
    };
    let (sender, received) = mpsc::channel();
    // SAFETY: the task releases every word it makes.
    let outcome = unsafe {
        run_task(&config, move || {
            let me = crate::entry::current_fiber().unwrap();
            sender.send(body(me)).ok();
            1
        })
    };
    assert_eq!(outcome.unwrap(), EntryOutcome::Returned(1));
    assert_eq!(domain.live_objects(), 0, "the thread backend's domain");
    received.recv().expect("the entry sent nothing")
}

// ---------------------------------------------------------------------
// The clocks (D-1021)
// ---------------------------------------------------------------------

/// The wall clock reads the system's clock, as the whole seconds since the
/// Unix epoch and the nanoseconds after them.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_kernel_wall_clock_is_the_system_clock() {
    let (before, read, after) = on_root(1, |me| {
        let before = since_epoch(SystemTime::now());
        let read = wall(me);
        let after = since_epoch(SystemTime::now());
        (before, read, after)
    });
    assert!(
        before <= read && read <= after,
        "{before:?} {read:?} {after:?}"
    );
    assert!((0..BILLION).contains(&read.1), "{read:?}");
    // After 2020-01-01.
    assert!(read.0 > 1_577_836_800, "{read:?}");
}

/// A point before 1970 has negative seconds and nanoseconds from 0 to
/// 999 999 999, `Duration`'s one representation (D-650). `SystemTime`
/// counts in steps of 100 ns on Windows, so the offsets here are multiples
/// of that.
// @decisions: D-650
#[test]
fn time_kernel_wall_clock_before_1970_is_normalized() {
    let at = |offset: Duration, before: bool| {
        since_epoch(if before {
            UNIX_EPOCH - offset
        } else {
            UNIX_EPOCH + offset
        })
    };
    assert_eq!(at(Duration::ZERO, false), (0, 0));
    assert_eq!(at(Duration::from_millis(1_250), false), (1, 250_000_000));
    assert_eq!(at(Duration::from_millis(1_500), true), (-2, 500_000_000));
    assert_eq!(at(Duration::from_secs(2), true), (-2, 0));
    assert_eq!(at(Duration::from_nanos(100), true), (-1, 999_999_900));
}

/// The monotonic clock counts from one origin per process, read through
/// `Instant`, the timer heap's clock: readings taken in two runtimes are
/// comparable, and never go backwards (D-1021).
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_kernel_monotonic_counts_from_one_process_origin() {
    assert_eq!(since_origin(origin()), (0, 0));
    assert_eq!(
        since_origin(origin() + Duration::from_millis(1_500)),
        (1, 500_000_000)
    );
    let first = on_root(1, monotonic);
    let second = on_root(4, |me| {
        let a = monotonic(me);
        let b = monotonic(me);
        (a, b)
    });
    let last = since_origin(Instant::now());
    assert!(first <= second.0, "{first:?} {second:?}");
    assert!(second.0 <= second.1, "{second:?}");
    assert!(second.1 <= last, "{second:?} {last:?}");
    assert!((0..BILLION).contains(&first.1), "{first:?}");
}

// ---------------------------------------------------------------------
// The clock in context (D-1597)
// ---------------------------------------------------------------------

/// A key identity `(hash, path, type)`, owned, as a key constant holds it.
fn identity(hash: u64, path: &str, ty: &str) -> Word {
    values::tuple(&[
        values::u64_word(hash),
        values::string(path),
        values::string(ty),
    ])
}

/// What both clock kernels read, in this order, `now` then `monotonic`,
/// with `clock` as the clock key's identity.
fn both_readings(me: &ExecCtx, clock: Word) -> [(i64, i64); 2] {
    // SAFETY: the running fiber's context and a live identity, borrowed.
    unsafe {
        [
            pair(cheby_time_sys_now_unless_provided(ctx_ptr(me), clock, 0)),
            pair(cheby_time_sys_monotonic_unless_provided(ctx_ptr(me), clock)),
        ]
    }
}

/// D-1597: both kernels that `time::now` and `time::monotonic` call read
/// their clock on the empty context and with an unrelated key bound, and
/// return exactly [`PROVIDED`] and read nothing once the clock's key is
/// bound, by an equal identity at another address too; after the
/// bindings are restored, with the unrelated key still bound and then
/// with none, they read the clock again. The unrelated key has the
/// clock's hash, so the probe compares the texts.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_kernel_clock_in_context_reads_unless_the_clock_is_provided() {
    for threads in THREADS {
        let readings = on_root(threads, |me| {
            let clock = identity(0x5EED_C10C, "std::time::clock", "std::time::Clock");
            let unrelated = identity(0x5EED_C10C, "app::port", "Int");
            let empty = both_readings(me, clock);
            // SAFETY: the running fiber's context and live words, borrowed;
            // each outer bindings word is restored and then released.
            let (with_unrelated, with_clock, with_equal_clock, restored) = unsafe {
                let ctx = ctx_ptr(me);
                let outer = cheby_context_sys_bind(ctx, unrelated, values::int_word(8080));
                let with_unrelated = both_readings(me, clock);
                let middle = cheby_context_sys_bind(ctx, clock, values::int_word(1));
                let with_clock = both_readings(me, clock);
                let equal = identity(0x5EED_C10C, "std::time::clock", "std::time::Clock");
                let with_equal_clock = both_readings(me, equal);
                release(equal);
                cheby_context_sys_restore(ctx, middle);
                release(middle);
                let after_one = both_readings(me, clock);
                cheby_context_sys_restore(ctx, outer);
                release(outer);
                let restored = both_readings(me, clock);
                (
                    with_unrelated,
                    with_clock,
                    with_equal_clock,
                    [after_one, restored],
                )
            };
            release(clock);
            release(unrelated);
            (
                empty,
                with_unrelated,
                with_clock,
                with_equal_clock,
                restored,
            )
        });
        let (empty, with_unrelated, with_clock, with_equal_clock, restored) = readings;
        let [after_one, restored] = restored;
        for reading in [empty, with_unrelated, after_one, restored]
            .into_iter()
            .flatten()
        {
            assert!((0..BILLION).contains(&reading.1), "{reading:?}");
        }
        assert_eq!(with_clock, [PROVIDED, PROVIDED]);
        assert_eq!(with_equal_clock, [PROVIDED, PROVIDED]);
        // The monotonic readings never go back, across the branches.
        let monotonic = [empty[1], with_unrelated[1], after_one[1], restored[1]];
        assert!(monotonic.is_sorted(), "{monotonic:?}");
    }
}

/// The parameter list and the rest of a `fn` line after its name: the
/// list ends at the `)` that closes its `(`, so a tuple type inside it
/// stays in it.
fn split_params(after_name: &str) -> (&str, &str) {
    let mut depth = 0_u32;
    for (i, c) in after_name.char_indices() {
        match c {
            '(' => depth = depth.saturating_add(1),
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let params = after_name.get(1..i).unwrap();
                    let rest = after_name.get(i.saturating_add(1)..).unwrap();
                    return (params, rest);
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced parameters: {after_name}");
}

/// The parameters of a list, split at the commas outside parentheses.
fn top_level_params(params: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0_u32;
    let mut start = 0;
    for (i, c) in params.char_indices() {
        match c {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(params.get(start..i).unwrap());
                start = i.saturating_add(1);
            }
            _ => {}
        }
    }
    out.push(params.get(start..).unwrap());
    out.into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

/// Each kernel has the C signature, the `@std_context`, the `@async` and
/// the bindings of its declaration in `std/time.cheby` (D-985, D-986,
/// D-692): `sys_now` and `sys_monotonic` are ordinary kernels returning a
/// pair; `sys_now_unless_provided` and `sys_monotonic_unless_provided`
/// take the context and the clock key's identity, one word, and return a
/// pair (D-1597); `sys_sleep` takes the context and is `@async` on JS;
/// every binding is to `./time.mjs`. `std/time/instant.cheby` imports only
/// `std::duration` and declares no kernel (D-1057).
#[test]
fn time_kernel_declarations_match_std() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
    let source = std::fs::read_to_string(root.join("time.cheby")).unwrap();
    let mut declared = Vec::new();
    let mut attributes: Vec<&str> = Vec::new();
    for line in source.lines() {
        if line.starts_with('@') {
            attributes.push(line);
            continue;
        }
        let Some(rest) = line.strip_prefix("fn ") else {
            attributes.clear();
            continue;
        };
        let native = attributes.iter().find_map(|a| {
            a.strip_prefix("@external(native, \"")
                .and_then(|r| r.strip_suffix("\")"))
        });
        if let Some(native) = native {
            let open = rest.find('(').unwrap();
            let name = rest.get(..open).unwrap();
            let js = format!("@external(js, \"./time.mjs\", \"{name}\")");
            assert!(attributes.contains(&js.as_str()), "{name}: {attributes:?}");
            let context = attributes.contains(&"@std_context");
            let asynchronous = attributes.contains(&"@async");
            let (params, result) = split_params(rest.get(open..).unwrap());
            let params: Vec<&str> = top_level_params(params)
                .into_iter()
                .map(|p| match p.split_once(':').unwrap().1.trim() {
                    "Int" => "i64",
                    _ => "Word",
                })
                .collect();
            let result = match result.trim() {
                "" => "()",
                _ => "Word",
            };
            declared.push((native.to_owned(), params, result, context, asynchronous));
        }
        attributes.clear();
    }
    let registered: Vec<_> = signatures()
        .into_iter()
        .map(|(name, params, result)| {
            let context = CONTEXT_KERNELS.contains(&name);
            let asynchronous = ASYNC_KERNELS.contains(&name);
            (
                name.to_owned(),
                params.to_vec(),
                result,
                context,
                asynchronous,
            )
        })
        .collect();
    assert_eq!(declared, registered);
    assert_eq!(registered.len(), 5);
    let instant = std::fs::read_to_string(root.join("time/instant.cheby")).unwrap();
    assert!(!instant.contains("@external"));
    let imports: Vec<&str> = instant
        .lines()
        .filter(|line| line.starts_with("import "))
        .collect();
    assert_eq!(imports, ["import std::duration"]);
}

// ---------------------------------------------------------------------
// Sleeping (D-652, D-891, D-983, D-1020)
// ---------------------------------------------------------------------

/// A span of zero or less returns at once: the fiber does not park and no
/// timer is armed (D-652).
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_sleep_of_zero_or_less_returns_at_once() {
    for threads in THREADS {
        let (raised, parked, armed) = on_root(threads, |me| {
            let resumes = me.sched.resumes();
            let timers = pending_timers(me);
            let mut raised = false;
            for span in [(0, 0), (0, -1), (-1, 0), (-3, 500_000_000), (i64::MIN, 0)] {
                raised |= sleep(me, span);
            }
            (
                raised,
                me.sched.resumes() != resumes,
                pending_timers(me) != timers,
            )
        });
        assert!(!raised && !parked && !armed, "at {threads} threads");
    }
}

/// D-2036, D-2071: on the thread backend, which has no controlled cases
/// until M6, a sleep of one second and an endless sleep (D-1058) in a case
/// fail it with wave 1's panic before they arm a timer or park, and a
/// sleep of zero or less returns at once as outside a case.
#[test]
fn time_sleep_in_a_case_on_the_thread_backend_panics_with_the_timer_text() {
    let (raised, quiet) = on_thread_backend(|me| {
        let raised: Vec<_> = [(1, 0), (i64::MAX, 999_999_999)]
            .into_iter()
            .map(|span| {
                in_a_case(me, || {
                    let raised = sleep(me, span);
                    (raised, raised_message(me))
                })
            })
            .collect();
        let quiet = in_a_case(me, || {
            [(0, 0), (-1, 0)].map(|span| (sleep(me, span), raised_message(me)))
        });
        (raised, quiet)
    });
    let timer = (true, Some(Uncontrolled::Timer.message().to_owned()));
    assert_eq!(raised, [timer.clone(), timer]);
    assert_eq!(quiet, [(false, None), (false, None)]);
}

/// An expired sleep wakes its fiber, never before its span, and leaves no
/// timer behind.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_sleep_an_expired_sleep_wakes() {
    const SPAN: Duration = Duration::from_millis(20);
    for threads in THREADS {
        let (raised, slept, timers_left) = on_root(threads, |me| {
            let timers = pending_timers(me);
            let start = Instant::now();
            let raised = sleep(me, (0, i64::try_from(SPAN.as_nanos()).unwrap()));
            let slept = start.elapsed();
            (raised, slept, pending_timers(me) - timers)
        });
        assert!(!raised, "at {threads} threads");
        assert!(slept >= SPAN, "woke after {slept:?} at {threads} threads");
        assert_eq!(timers_left, 0, "at {threads} threads");
    }
}

/// A sleep that a cancellation reaches unwinds at once, taking nothing,
/// and cancels its timer: here a timed scope of 10 ms around a sleep of an
/// hour, and around an endless one (D-983, D-891).
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_sleep_a_cancelled_sleep_returns_at_once() {
    const LIMIT: Duration = Duration::from_millis(10);
    for threads in THREADS {
        for span in [(3_600, 0), (i64::MAX, 0)] {
            let (raised, slept, succeeded, timers_left) = on_root(threads, move |me| {
                let timers = pending_timers(me);
                let limit = i64::try_from(LIMIT.as_nanos()).unwrap();
                // SAFETY: the running fiber's context.
                let scope = unsafe { cheby_rt_scope_open(ctx_ptr(me), true, 0, limit) };
                let start = Instant::now();
                let raised = sleep(me, span);
                let slept = start.elapsed();
                let succeeded = close_scope(me, scope);
                // `fiber::timeout` takes the scope's failure; nothing else
                // reads it here.
                let _ = me.conc.take_last_failure();
                (raised, slept, succeeded, pending_timers(me) - timers)
            });
            let shown = format!("{span:?} at {threads} threads");
            assert!(raised, "{shown}: the sleep returned");
            assert!(!succeeded, "{shown}: the scope did not time out");
            assert!(slept >= LIMIT, "{shown}: woke after {slept:?}");
            assert!(slept < testing::hang(), "{shown}: woke after {slept:?}");
            assert_eq!(timers_left, 0, "{shown}");
        }
    }
}

/// `sleep_until`'s Cheby subtracts a monotonic reading from its deadline:
/// a deadline just passed gives a negative span, which returns at once,
/// and a deadline ahead is reached on the monotonic clock when the fiber
/// wakes, because the timers use the same clock (D-1021, D-1057).
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_sleep_until_a_deadline_on_the_monotonic_clock() {
    const AHEAD: i128 = 20_000_000;
    for threads in THREADS {
        let (passed_parked, passed_raised, woke, deadline) = on_root(threads, |me| {
            // A deadline that has just passed.
            let passed = nanos(monotonic(me)) + 1_000_000;
            while nanos(since_origin(Instant::now())) <= passed {
                std::hint::spin_loop();
            }
            let resumes = me.sched.resumes();
            let passed_raised = sleep(me, parts(passed - nanos(monotonic(me))));
            let passed_parked = me.sched.resumes() != resumes;
            // A deadline ahead.
            let deadline = nanos(monotonic(me)) + AHEAD;
            let raised = sleep(me, parts(deadline - nanos(monotonic(me))));
            assert!(!raised);
            (passed_parked, passed_raised, nanos(monotonic(me)), deadline)
        });
        assert!(!passed_parked && !passed_raised, "at {threads} threads");
        assert!(woke >= deadline, "woke at {woke}, before {deadline}");
    }
}

/// Set in a child process that runs an isolated entry: which one.
const CHILD: &str = "CHEBY_RT_TEST_TIME_CHILD";

/// Runs `entry` as an isolated entry, which has no runtime (D-692).
fn run_isolated(entry: crate::entry::EntryFn) -> EntryOutcome {
    let domain = Domain::new();
    // SAFETY: a test thunk with the entry ABI.
    unsafe { run_entry(entry, &detached_tests::config(&domain)) }.unwrap()
}

/// Without a scheduler a sleep of zero or less still returns at once, as
/// every operation that completes without waiting does (D-692, D-652).
#[test]
fn time_sleep_of_zero_without_a_scheduler_returns() {
    unsafe extern "C" fn entry(ctx: *mut ExecCtx) -> u64 {
        // SAFETY: the entry's context.
        let me = unsafe { &*ctx };
        let raised = sleep(me, (0, 0)) || sleep(me, (-1, 0));
        if raised { 0 } else { 7 }
    }
    assert_eq!(run_isolated(entry), EntryOutcome::Returned(7));
}

/// Without a scheduler any other sleep, endless or not, ends the program
/// with a fatal error that names `time::sleep` (D-692, D-714, D-983).
#[test]
fn time_sleep_without_a_scheduler_is_fatal() {
    const NAME: &str = "time_sleep_without_a_scheduler_is_fatal";
    unsafe extern "C" fn short(ctx: *mut ExecCtx) -> u64 {
        // SAFETY: the entry's context.
        let me = unsafe { &*ctx };
        eprintln!("sleeping for 10 ms");
        sleep(me, (0, 10_000_000));
        0
    }
    unsafe extern "C" fn endless(ctx: *mut ExecCtx) -> u64 {
        // SAFETY: the entry's context.
        let me = unsafe { &*ctx };
        eprintln!("sleeping for good");
        sleep(me, (i64::MAX, 0));
        0
    }
    if let Some(which) = std::env::var_os(CHILD) {
        let outcome = run_isolated(if which == "endless" { endless } else { short });
        panic!("the isolated entry ended: {outcome:?}");
    }
    for (which, said) in [
        ("short", "sleeping for 10 ms"),
        ("endless", "sleeping for good"),
    ] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("time_tests::{NAME}"),
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, which)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        assert!(stderr.contains(&format!("{said}\n")), "{stderr}");
        assert!(
            stderr.contains(
                "fatal runtime error: time::sleep needs the fiber scheduler, \
                 which this entry does not run\n"
            ),
            "{stderr}"
        );
        assert!(!stderr.contains("the isolated entry ended"), "{stderr}");
    }
}

// ---------------------------------------------------------------------
// Inside a case of a property (D-1836, D-2031, D-2043, D-2045, D-2069)
// ---------------------------------------------------------------------

/// What a case left: its status bits and the text of its ending.
pub(crate) type CaseEnd = (i64, String);

/// Runs `body` in a generated case on `me`, the running fiber of a
/// runtime of the harness of `fiber_ops::detached_tests`, opened as std's
/// runner opens one: the case, then its scope, whose body records it
/// first (D-2039), so that an ending cancels it (D-2050). `body` gets the
/// case's scope, to spawn members into, and the case. Returns what `body`
/// computed, the case's status bits and its ending.
pub(crate) fn in_case_scope<T>(
    me: &ExecCtx,
    body: impl FnOnce(&ExecCtx, Word, &CaseRef) -> T,
) -> (T, CaseEnd) {
    assert!(property::start(me) > 0, "the property did not start");
    property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
    let case = property::case_ref(me).expect("the fiber is in a case");
    let scope = open_scope(me);
    property::enter_case(me);
    let value = body(me, scope, &case);
    if !close_scope(me, scope) {
        // SAFETY: the running fiber's context, right after a failed close.
        release(unsafe { cheby_fiber_take_failure(ctx_ptr(me)) });
    }
    let status = property::end_case(me);
    let ending = property::last_ending(me);
    property::end(me);
    (value, (status, ending))
}

/// A connected loopback pair: the fiber's end, non-blocking for `mio`, and
/// the host's blocking end.
pub(crate) fn io_pair() -> (mio::net::TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (fiber, _) = listener.accept().unwrap();
    fiber.set_nonblocking(true).unwrap();
    (mio::net::TcpStream::from_std(fiber), host)
}

/// One read of `stream` through `handle`, parking on the socket until it
/// is readable, a wait on the system (D-2044); `None` when the wait was
/// cancelled or the stream ended.
pub(crate) fn read_io(
    me: &ExecCtx,
    handle: &IoHandle,
    stream: &mut mio::net::TcpStream,
) -> Option<Vec<u8>> {
    let mut buffer = [0_u8; 64];
    let count = handle
        .wait(me, Direction::Read, &mut || stream.read(&mut buffer))
        .ok()?
        .ok()?;
    (count > 0).then(|| buffer.get(..count).unwrap().to_vec())
}

/// Waits on the host until `ready` holds, or panics after
/// [`testing::hang`].
fn wait_until(ready: impl Fn() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(
            started.elapsed() < testing::hang(),
            "the host waited too long"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

/// `(seconds, nanoseconds)` of `span`, as std passes it.
fn span_parts(span: Duration) -> (i64, i64) {
    (
        i64::try_from(span.as_secs()).unwrap(),
        i64::from(span.subsec_nanos()),
    )
}

/// The wall reading of a case's origin, 2000-01-01T00:00:00Z (D-1836).
const CASE_ORIGIN: i64 = 946_684_800;

/// D-1836, D-2043, G3: in a case a sleep of an hour arms on the case's
/// heap, not the runtime's: while it waits, the runtime holds no timer of
/// it and the case holds one. With nothing else to act, the case fires it
/// at once, so the sleep takes no real time and the case's clock reads an
/// hour later, from 2000-01-01T00:00:00Z and the monotonic origin. A sleep
/// of zero or less is a decision point that arms nothing and never parks;
/// the case's timers are gone at its end.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_a_sleep_waits_on_the_cases_clock_and_heap() {
    for threads in THREADS {
        let (seen, before) = on_root(threads, |me| {
            let runtime_before = pending_timers(me);
            let seen = in_case_scope(me, |me, scope, case| {
                let start = [wall(me), monotonic(me)];
                let decisions = case.walked().1;
                let resumes = me.sched.resumes();
                let quiet = [sleep(me, (0, 0)), sleep(me, (-1, 0))];
                let zero = (
                    case.walked().1.saturating_sub(decisions),
                    me.sched.resumes() == resumes,
                    case.timers_pending(),
                );
                let looked: Arc<Mutex<Option<(usize, usize)>>> = Arc::default();
                let member = {
                    let (looked, case) = (Arc::clone(&looked), case.clone());
                    spawn_into(me, scope, move |member| {
                        *looked.lock() = Some((pending_timers(member), case.timers_pending()));
                        0
                    })
                };
                release(member);
                let started = Instant::now();
                let raised = sleep(me, (3600, 0));
                let real = started.elapsed();
                let end = [wall(me), monotonic(me)];
                let looked = looked.lock().take();
                (
                    start,
                    quiet,
                    zero,
                    looked,
                    raised,
                    real,
                    end,
                    case.timers_pending(),
                )
            });
            (seen, (runtime_before, pending_timers(me)))
        });
        let ((start, quiet, zero, looked, raised, real, end, left), (status, ending)) = seen;
        assert_eq!(start, [(CASE_ORIGIN, 0), (0, 0)], "at {threads} threads");
        assert_eq!(quiet, [false, false]);
        assert_eq!(zero, (2, true, 0), "two decisions, no park, no timer");
        assert_eq!(looked, Some((before.0, 1)), "the timer is the case's");
        assert!(!raised);
        assert!(
            real < testing::hang(),
            "an hour of the case's clock took {real:?}"
        );
        assert_eq!(end, [(CASE_ORIGIN + 3600, 0), (3600, 0)]);
        assert_eq!(left, 0);
        assert_eq!(before.1, before.0, "no timer left on the runtime's heap");
        assert_eq!((status & property::status::ENDED, ending.as_str()), (0, ""));
    }
}

/// D-1836, finding 19: a hundred cases that each sleep for an hour take
/// no real time, each starts at its own origin, and none leaves a timer on
/// the runtime's heap.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_a_hundred_sleeps_of_an_hour_take_no_real_time() {
    let (took, clocks, left) = on_root(2, |me| {
        let before = pending_timers(me);
        let started = Instant::now();
        let mut clocks = Vec::new();
        for _ in 0..100 {
            let (clock, _) = in_case_scope(me, |me, _, _| {
                let start = monotonic(me);
                assert!(!sleep(me, (3600, 0)));
                (start, monotonic(me))
            });
            clocks.push(clock);
        }
        (
            started.elapsed(),
            clocks,
            pending_timers(me).saturating_sub(before),
        )
    });
    assert!(
        clocks.iter().all(|&clock| clock == ((0, 0), (3600, 0))),
        "{clocks:?}"
    );
    assert_eq!(left, 0);
    assert!(
        took < testing::scaled(Duration::from_secs(10)),
        "100 hours of cases took {took:?}"
    );
}

/// D-1836, D-2043, D-1047, D-1597: in a case the system clock is the
/// case's: the kernels of `now` and `monotonic` read it when no clock is
/// provided, each reading a decision point, and give [`PROVIDED`] with no
/// decision once `time::clock` is bound; the kernels of `now_on` and
/// `monotonic_on` read it too. Outside the case the same kernels read the
/// system's clocks.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_the_system_clock_is_the_cases_clock() {
    let (inside, outside) = on_root(2, |me| {
        let clock = identity(0x5EED_C10C, "std::time::clock", "std::time::Clock");
        let (inside, _) = in_case_scope(me, |me, _, case| {
            let counted = |before: u64| case.walked().1.saturating_sub(before);
            let before = case.walked().1;
            let empty = both_readings(me, clock);
            let empty_decided = counted(before);
            // SAFETY: the running fiber's context and live words, borrowed;
            // the outer bindings word is restored and then released.
            let (provided, provided_decided) = unsafe {
                let ctx = ctx_ptr(me);
                let outer = cheby_context_sys_bind(ctx, clock, values::int_word(1));
                let before = case.walked().1;
                let provided = both_readings(me, clock);
                let decided = counted(before);
                cheby_context_sys_restore(ctx, outer);
                release(outer);
                (provided, decided)
            };
            let before = case.walked().1;
            let direct = [wall(me), monotonic(me)];
            (
                (empty, empty_decided),
                (provided, provided_decided),
                (direct, counted(before)),
            )
        });
        let outside = [wall(me), both_readings(me, clock)[0]];
        release(clock);
        (inside, outside)
    });
    let origin = [(CASE_ORIGIN, 0), (0, 0)];
    assert_eq!(
        inside,
        ((origin, 2), ([PROVIDED, PROVIDED], 0), (origin, 2))
    );
    for reading in outside {
        assert!(reading.0 > 1_577_836_800, "the system's clock: {reading:?}");
    }
}

/// D-1058, D-1838, D-2049: a member whose sleep is pending keeps its case
/// from a deadlock, since the case fires the timer when nothing else can
/// act; a member in an endless sleep, which arms nothing, does not: with
/// the body waiting on a channel of the case, the case ends as a deadlock
/// whose lines name the sleep.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_an_endless_sleep_is_a_deadlock_and_a_pending_one_is_not() {
    for threads in THREADS {
        let (pending, endless) = on_root(threads, |me| {
            let pending = in_case_scope(me, |me, scope, _| {
                let (tx, rx) = new_channel(me, 0);
                let sender = hold(tx);
                let member = spawn_into(me, scope, move |member| {
                    assert!(!sleep(member, (3600, 0)));
                    let sent = send_on(member, sender.word(), values::int_word(3));
                    assert_eq!(sent, Some(Ok(values::nil())));
                    0
                });
                let got = receive_on(me, rx);
                for word in [member, tx, rx] {
                    release(word);
                }
                (got, monotonic(me))
            });
            let endless = in_case_scope(me, |me, scope, _| {
                let member = spawn_into(me, scope, |member| {
                    assert!(sleep(member, (i64::MAX, 999_999_999)), "cancelled");
                    0
                });
                let (tx, rx) = new_channel(me, 0);
                let got = receive_on(me, rx);
                for word in [member, tx, rx] {
                    release(word);
                }
                got
            });
            (pending, endless)
        });
        let ((got, clock), (status, ending)) = pending;
        assert_eq!(got, Some(Ok(values::int_word(3))), "at {threads} threads");
        assert_eq!(clock, (3600, 0));
        assert_eq!((status & property::status::ENDED, ending.as_str()), (0, ""));
        let (got, (status, ending)) = endless;
        assert_eq!(got, None, "the ending cancelled the body's receive");
        assert_eq!(status & property::status::ENDED, property::status::ENDED);
        assert!(ending.starts_with("all fibers are blocked\n"), "{ending}");
        for op in ["time::sleep", "channel::receive"] {
            assert!(
                ending.contains(&format!("  blocked in {op} at <unknown location>")),
                "{ending}"
            );
        }
    }
}

/// D-2031, D-2044: while a member of a case waits on the system, the
/// case's earliest timer fires only after its span has also passed in real
/// time: a member that sleeps 50 ms while another waits on a socket is
/// woken after at least 50 ms of real time, with the case's clock at
/// 50 ms; the wake from outside then lets the reader finish.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_a_wait_on_the_system_holds_a_timer_for_its_span_in_real_time() {
    const SPAN: Duration = Duration::from_millis(50);
    for threads in THREADS {
        let (stream, mut host_end) = io_pair();
        let slept = Arc::new(AtomicBool::new(false));
        let host = {
            let slept = Arc::clone(&slept);
            thread::spawn(move || {
                wait_until(|| slept.load(Ordering::SeqCst));
                host_end.write_all(b"ping").unwrap();
                host_end
            })
        };
        let (seen, (status, _)) = on_root(threads, move |me| {
            in_case_scope(me, move |me, scope, _| {
                let got: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
                let reader = {
                    let got = Arc::clone(&got);
                    spawn_into(me, scope, move |member| {
                        let mut stream = stream;
                        let shared = Arc::clone(member.sched.runtime().unwrap());
                        let handle = IoHandle::register(&shared, &mut stream).unwrap();
                        *got.lock() = read_io(member, &handle, &mut stream);
                        handle.deregister(&mut stream);
                        0
                    })
                };
                let woke: Woke = Arc::default();
                let sleeper = {
                    let woke = Arc::clone(&woke);
                    spawn_into(me, scope, move |member| {
                        let started = Instant::now();
                        assert!(!sleep(member, span_parts(SPAN)));
                        *woke.lock() = Some((started.elapsed(), monotonic(member)));
                        slept.store(true, Ordering::SeqCst);
                        0
                    })
                };
                release(reader);
                release(sleeper);
                (got, woke)
            })
        });
        drop(host.join().unwrap());
        let (got, woke) = seen;
        let (real, clock) = woke.lock().take().expect("the sleeper woke");
        assert!(real >= SPAN, "woke after {real:?} at {threads} threads");
        assert_eq!(clock, span_parts(SPAN), "the case's clock");
        assert_eq!(got.lock().take(), Some(b"ping".to_vec()));
        assert_eq!(status & property::status::ENDED, 0);
    }
}

/// What the member of a `fiber::timeout` saw: whether its receive was
/// cancelled, the kind of its failure, the real time it took, the case's
/// clock after it, and the wakes from outside meanwhile.
type Waited = (bool, i64, Duration, (i64, i64), usize);

/// What the sleeper of a case saw: the real time its sleep took and the
/// case's clock after it.
type Woke = Arc<Mutex<Option<(Duration, (i64, i64))>>>;

/// A member of `case`, spawned into `scope`, that reads `stream` until it
/// reads a `!`, each read a wait on the system (D-2044); `moved` is set
/// when the case's clock moves while the member acts.
fn chatty_reader(
    me: &ExecCtx,
    scope: Word,
    case: &CaseRef,
    stream: mio::net::TcpStream,
    moved: &Arc<AtomicBool>,
) -> Word {
    let (case, moved) = (case.clone(), Arc::clone(moved));
    spawn_into(me, scope, move |member| {
        let mut stream = stream;
        let shared = Arc::clone(member.sched.runtime().unwrap());
        let handle = IoHandle::register(&shared, &mut stream).unwrap();
        while let Some(read) = read_io(member, &handle, &mut stream) {
            let clock = case.clock();
            std::hint::black_box(&read);
            thread::yield_now();
            if case.clock() != clock {
                moved.store(true, Ordering::SeqCst);
            }
            if read.contains(&b'!') {
                break;
            }
        }
        handle.deregister(&mut stream);
        0
    })
}

/// A member spawned into `scope` that waits in a `fiber::timeout` of
/// `limit` for a receive on `rx` that never comes, and then records what
/// it saw in `waited` and sets `fired`.
fn timed_receiver(
    me: &ExecCtx,
    scope: Word,
    (tx, rx): (Word, Word),
    limit: Duration,
    (writes, fired): (Arc<AtomicUsize>, Arc<AtomicBool>),
    waited: &Arc<Mutex<Option<Waited>>>,
) -> Word {
    let (waited, receiver) = (Arc::clone(waited), hold(rx));
    // The sender stays alive until the member ends, so the receive waits,
    // and only the timeout ends it.
    let sender = hold(tx);
    spawn_into(me, scope, move |member| {
        let before = writes.load(Ordering::SeqCst);
        let started = Instant::now();
        let (seconds, nanoseconds) = span_parts(limit);
        // SAFETY: the running fiber's context.
        let timeout = unsafe { cheby_rt_scope_open(ctx_ptr(member), true, seconds, nanoseconds) };
        let got = receive_on(member, receiver.word());
        let kind = if close_scope(member, timeout) {
            -1
        } else {
            failure_kind(member)
        };
        let during = writes.load(Ordering::SeqCst).saturating_sub(before);
        *waited.lock() = Some((
            got.is_none(),
            kind,
            started.elapsed(),
            monotonic(member),
            during,
        ));
        fired.store(true, Ordering::SeqCst);
        drop(sender);
        0
    })
}

/// D-2069, finding 13: the real wait adds up over the idles of the case
/// since its clock last moved. A `fiber::timeout` of 50 ms around a
/// receive that never comes fires although a member that waits on a
/// socket is woken from outside every 2 ms, far more often than the span:
/// a wait that started again at each idle would never fire. The timeout
/// ends as an expired limit after at least 50 ms of real time, with the
/// case's clock at 50 ms, and the case's clock never moves while the
/// reader acts. It fires while the host still writes, so the host leaves
/// its loop because the timeout fired, not after [`testing::hang`]. At
/// eight workers, with the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_a_timeout_fires_while_a_member_is_woken_often_from_outside() {
    const LIMIT: Duration = Duration::from_millis(50);
    for stress in [false, true] {
        let runtime = testing::tuned(8, stress, true);
        let (stream, mut host_end) = io_pair();
        let fired = Arc::new(AtomicBool::new(false));
        let writes = Arc::new(AtomicUsize::new(0));
        let host = {
            let (fired, writes) = (Arc::clone(&fired), Arc::clone(&writes));
            thread::spawn(move || {
                let started = Instant::now();
                while !fired.load(Ordering::SeqCst) && started.elapsed() < testing::hang() {
                    host_end.write_all(b"x").unwrap();
                    writes.fetch_add(1, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(2));
                }
                // Whether the loop ended because the timeout fired.
                let stopped = fired.load(Ordering::SeqCst);
                host_end.write_all(b"!").unwrap();
                (host_end, stopped)
            })
        };
        let domain = Domain::new();
        let outcome = root_outcome(&runtime, &domain, move |me| {
            let ((waited, moved), (status, _)) = in_case_scope(me, move |me, scope, case| {
                let moved = Arc::new(AtomicBool::new(false));
                let reader = chatty_reader(me, scope, case, stream, &moved);
                let (tx, rx) = new_channel(me, 0);
                let waited: Arc<Mutex<Option<Waited>>> = Arc::default();
                let timer = timed_receiver(me, scope, (tx, rx), LIMIT, (writes, fired), &waited);
                for word in [reader, timer, tx, rx] {
                    release(word);
                }
                (waited, moved)
            });
            let waited = waited.lock().take().expect("the timer member ended");
            assert_eq!(status & property::status::ENDED, 0, "stress {stress}");
            let (cancelled, kind, real, clock, during) = waited;
            assert!(cancelled, "the receive was cancelled");
            assert_eq!(kind, 1, "an expired limit");
            assert!(real >= LIMIT, "fired after {real:?}");
            assert!(real < testing::hang(), "fired after {real:?}");
            assert_eq!(clock, span_parts(LIMIT), "the case's clock");
            assert!(during >= 2, "{during} wakes from outside during the wait");
            assert!(
                !moved.load(Ordering::SeqCst),
                "the clock moved while a member acted"
            );
            7
        });
        assert_eq!(outcome, EntryOutcome::Returned(7), "stress {stress}");
        let (host_end, stopped) = host.join().unwrap();
        drop(host_end);
        assert!(
            stopped,
            "the timeout fired only after the host stopped writing (stress {stress})"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0);
    }
}

/// The kind of the failure a scope's close left: 0 for a panic, 1 for an
/// expired limit.
fn failure_kind(me: &ExecCtx) -> i64 {
    // SAFETY: the running fiber's context, right after a failed close.
    let failure = unsafe { cheby_fiber_take_failure(ctx_ptr(me)) };
    // SAFETY: a live tuple whose first field is an `Int`.
    let kind = unsafe { values::word_to_i64(values::read_tuple(failure)[0]) };
    release(failure);
    kind
}

/// D-2058, D-2050, D-833, D-860: a `fiber::timeout` opened outside a
/// property fires while the body of its case reads the clock: the case
/// drains, the member's sleep of an hour is cancelled and its virtual timer
/// never fires, so the case's clock stays at its origin, and no timer is
/// left on either heap. The monitor then still judges the test: a later
/// real deadlock of its root is reported.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_cancelled_from_outside_fires_no_timer_and_leaves_none() {
    let runtime = testing::tuned_detecting(2, false, true);
    let domain = Domain::new();
    let config = EntryConfig {
        mode: EntryMode::Test,
        ..detached_tests::config(&domain)
    };
    let (sender, received) = mpsc::channel();
    let root = testing::start_root_with(&runtime, &config, move |me| {
        let limit = i64::try_from(testing::scaled(Duration::from_millis(30)).as_nanos()).unwrap();
        // SAFETY: the running fiber's context.
        let timeout = unsafe { cheby_rt_scope_open(ctx_ptr(me), true, 0, limit) };
        assert!(property::start(me) > 0);
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        let case = property::case_ref(me).unwrap();
        let own = open_scope(me);
        property::enter_case(me);
        let cancelled = Arc::new(AtomicBool::new(false));
        // The member says that it runs before it sleeps, so the timeout
        // finds it asleep: a member that a cancellation reaches before it
        // first runs never runs its body.
        let (started_tx, started_rx) = new_channel(me, 1);
        let member = {
            let (cancelled, started) = (Arc::clone(&cancelled), hold(started_tx));
            spawn_into(me, own, move |member| {
                assert!(send_on(member, started.word(), values::nil()).is_some());
                drop(started);
                cancelled.store(sleep(member, (3600, 0)), Ordering::SeqCst);
                0
            })
        };
        assert!(receive_on(me, started_rx).is_some(), "the member runs");
        for word in [member, started_tx, started_rx] {
            release(word);
        }
        loop {
            // SAFETY: the running fiber's context.
            let word = unsafe { cheby_time_sys_now(ctx_ptr(me), 0) };
            if unwinding(me) {
                break;
            }
            release(word);
            thread::sleep(Duration::from_millis(1));
        }
        let clock = case.clock();
        assert!(!close_scope(me, own), "the cancellation passes through");
        assert!(
            !close_scope(me, timeout),
            "the timeout's scope ends the run"
        );
        let kind = failure_kind(me);
        sender
            .send((
                kind,
                clock,
                case.clock(),
                cancelled.load(Ordering::SeqCst),
                case.timers_pending(),
                pending_timers(me),
                case.ending(),
            ))
            .unwrap();
        drop(case);
        let (tx, rx) = new_channel(me, 0);
        let got = receive_on(me, rx);
        release(tx);
        release(rx);
        u64::from(got.is_some())
    });
    let outcome = root
        .recv_timeout(testing::hang())
        .expect("the root fiber hung");
    let (kind, clock, after, cancelled, case_timers, runtime_timers, ending) =
        received.recv().unwrap();
    assert_eq!(kind, 1, "an expired limit");
    assert_eq!((clock, after), (0, 0), "no virtual timer fired");
    assert!(cancelled, "the member's sleep was cancelled");
    assert_eq!((case_timers, runtime_timers), (0, 0));
    assert_eq!(ending, None, "an outside cancellation leaves no ending");
    let EntryOutcome::Deadlocked(report) = outcome else {
        panic!("the later deadlock was not reported: {outcome:?}");
    };
    assert!(
        report.contains("  blocked in channel::receive at "),
        "{report}"
    );
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-2031, D-2069 (review): the real time that a timer of a case waits
/// counts only the idles since the clock last moved and since the timer
/// was armed. An idle of the case on the system before a sleep is armed,
/// and one beside a timeout that ends unfired, are no part of a later
/// sleep's span: each sleep of 50 ms beside a member that waits on a socket
/// takes at least 50 ms of real time, with the case's clock at its
/// deadline. A total that counted every idle since the clock last moved
/// would fire both sleeps at once.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_an_idle_before_a_timer_is_armed_is_no_part_of_its_real_wait() {
    const SPAN: Duration = Duration::from_millis(50);
    const IDLE: Duration = Duration::from_millis(150);
    for threads in THREADS {
        let (stream, mut host_end) = io_pair();
        let phase = Arc::new(AtomicUsize::new(0));
        let host = {
            let phase = Arc::clone(&phase);
            thread::spawn(move || {
                // The first idle, with no timer armed.
                thread::sleep(IDLE);
                host_end.write_all(b"a").unwrap();
                // The second, beside a timeout of an hour that ends unfired.
                wait_until(|| phase.load(Ordering::SeqCst) >= 1);
                thread::sleep(IDLE);
                host_end.write_all(b"b").unwrap();
                wait_until(|| phase.load(Ordering::SeqCst) >= 2);
                host_end.write_all(b"!").unwrap();
                host_end
            })
        };
        let (seen, (status, _)) = on_root(threads, move |me| {
            in_case_scope(me, move |me, scope, _| {
                let (tx, rx) = new_channel(me, 1);
                let sender = hold(tx);
                // Each read but the last tells the body.
                let reader = spawn_into(me, scope, move |member| {
                    let mut stream = stream;
                    let shared = Arc::clone(member.sched.runtime().unwrap());
                    let handle = IoHandle::register(&shared, &mut stream).unwrap();
                    while let Some(read) = read_io(member, &handle, &mut stream) {
                        if read.contains(&b'!') {
                            break;
                        }
                        assert!(send_on(member, sender.word(), values::nil()).is_some());
                    }
                    handle.deregister(&mut stream);
                    drop(sender);
                    0
                });
                let timed_sleep = |me: &ExecCtx| {
                    let started = Instant::now();
                    assert!(!sleep(me, span_parts(SPAN)));
                    (started.elapsed(), monotonic(me))
                };
                assert!(receive_on(me, rx).is_some(), "the first read");
                let first = timed_sleep(me);
                phase.store(1, Ordering::SeqCst);
                // SAFETY: the running fiber's context.
                let timeout = unsafe { cheby_rt_scope_open(ctx_ptr(me), true, 3600, 0) };
                let got = receive_on(me, rx).is_some();
                let closed = close_scope(me, timeout);
                let second = timed_sleep(me);
                phase.store(2, Ordering::SeqCst);
                for word in [reader, tx, rx] {
                    release(word);
                }
                (first, got && closed, second)
            })
        });
        drop(host.join().unwrap());
        let ((first, unfired, second), status) = (seen, status);
        assert!(
            first.0 >= SPAN,
            "after an idle with no timer, a sleep took {:?} at {threads} threads",
            first.0
        );
        assert_eq!(first.1, span_parts(SPAN), "the case's clock");
        assert!(unfired, "the timeout of an hour ended unfired");
        assert!(
            second.0 >= SPAN,
            "after a timeout that ended unfired, a sleep took {:?} at {threads} threads",
            second.0
        );
        assert_eq!(
            second.1,
            span_parts(SPAN.saturating_mul(2)),
            "the case's clock"
        );
        assert_eq!(status & property::status::ENDED, 0);
    }
}

/// What the body of a draining case saw ([`draining_case_fires_nothing`]):
/// whether its receive got the message from outside, the case's clock and
/// its pending timers after it, whether the timeout then closed unfired,
/// and the timers pending after the close.
type Drained = (bool, i128, usize, bool, usize);

/// D-2050, D-2058 (review): no timer of a case fires while it drains. The
/// body of a case drained with no ending, as a cancellation from outside
/// drains it, opens a timeout of an hour and waits for a message from
/// outside the case: the pick that finds no member to act fires nothing,
/// although nothing waits on the system. And beside a member that waits on
/// a socket, D-2031's real timer, armed for a timeout of 200 ms before the
/// case drains, fires nothing when it runs out in the drained case. In
/// both the receive gets its message, the case's clock stays at its
/// origin, and the timeout stays pending until it closes unfired.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_a_draining_case_fires_no_timer() {
    for external in [false, true] {
        let seen = draining_case_fires_nothing(external);
        assert_eq!(
            seen,
            (true, 0, 1, true, 0),
            "a wait on the system: {external}"
        );
    }
}

/// The run of [`time_case_a_draining_case_fires_no_timer`]: the case is
/// opened on a fiber of the root's scope, so that the root, outside the
/// case, wakes its body. With `external`, a member waits on a socket and
/// the root drains the case once it idles, then waits past the timeout's
/// span; without, the body drains it first.
fn draining_case_fires_nothing(external: bool) -> Drained {
    let span = testing::scaled(Duration::from_millis(200));
    let done = Arc::new(AtomicBool::new(false));
    // The member's socket, and the host that ends its read once the body
    // has seen what it sees.
    let (stream, host) = if external {
        let (stream, mut host_end) = io_pair();
        let done = Arc::clone(&done);
        let host = thread::spawn(move || {
            wait_until(|| done.load(Ordering::SeqCst));
            host_end.write_all(b"!").unwrap();
            host_end
        });
        (Some(stream), Some(host))
    } else {
        (None, None)
    };
    let ended = Arc::clone(&done);
    let seen = on_root(2, move |me| {
        let own = open_scope(me);
        let slot: Arc<Mutex<Option<(CaseRef, Owned)>>> = Arc::default();
        let result: Arc<Mutex<Option<Drained>>> = Arc::default();
        let child = {
            let (slot, result) = (Arc::clone(&slot), Arc::clone(&result));
            spawn_into(me, own, move |fiber| {
                let (drained, _) = in_case_scope(fiber, move |me, scope, case| {
                    let reader = stream.map(|stream| {
                        spawn_into(me, scope, move |member| {
                            let mut stream = stream;
                            let shared = Arc::clone(member.sched.runtime().unwrap());
                            let handle = IoHandle::register(&shared, &mut stream).unwrap();
                            drop(read_io(member, &handle, &mut stream));
                            handle.deregister(&mut stream);
                            0
                        })
                    });
                    if !external {
                        case.drain_now();
                    }
                    let (seconds, nanoseconds) = if external {
                        span_parts(span)
                    } else {
                        (3600, 0)
                    };
                    // SAFETY: the running fiber's context.
                    let timeout =
                        unsafe { cheby_rt_scope_open(ctx_ptr(me), true, seconds, nanoseconds) };
                    let (tx, rx) = new_channel(me, 1);
                    *slot.lock() = Some((case.clone(), hold(tx)));
                    let got = receive_on(me, rx).is_some();
                    let (clock, pending) = (case.clock(), case.timers_pending());
                    let closed = close_scope(me, timeout);
                    ended.store(true, Ordering::SeqCst);
                    for word in reader.into_iter().chain([tx, rx]) {
                        release(word);
                    }
                    (got, clock, pending, closed, case.timers_pending())
                });
                *result.lock() = Some(drained);
                0
            })
        };
        yield_until(me, || slot.lock().is_some());
        let (case, tx) = slot.lock().take().unwrap();
        let members = if external { 2 } else { 1 };
        // Until the case idles, or its body has ended, as it does when a
        // timer fires.
        yield_until(me, || {
            let seen = case.seen();
            let idle = seen.acting.is_none()
                && seen.members.len() == members
                && seen
                    .members
                    .iter()
                    .all(|&(_, phase)| phase == Phase::Waiting);
            idle || result.lock().is_some()
        });
        if external {
            case.drain_now();
            // Outside the case: a sleep on the runtime's heap.
            assert!(!sleep(me, span_parts(span.saturating_mul(3))));
        }
        assert_eq!(
            send_on(me, tx.word(), values::nil()),
            Some(Ok(values::nil()))
        );
        drop((tx, case));
        assert!(close_scope(me, own));
        release(child);
        let drained = result.lock().take();
        drained.expect("the case's body ended")
    });
    if let Some(host) = host {
        drop(host.join().unwrap());
    }
    seen
}

/// D-2043 (review): `time::sleep_until` is two decision points when its
/// deadline is ahead, the reading of the clock and the sleep, and the
/// reading alone when the deadline has passed. Its kernels are called as
/// std's `sleep_until` calls them.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn time_case_sleep_until_counts_two_decisions_ahead_and_one_after() {
    let (counts, _) = on_root(2, |me| {
        in_case_scope(me, |me, _, case| {
            let until = |deadline: i128| {
                let before = case.walked().1;
                let now = nanos(monotonic(me));
                if deadline > now {
                    assert!(!sleep(me, parts(deadline.saturating_sub(now))));
                }
                (case.walked().1.saturating_sub(before), case.clock())
            };
            [until(5_000_000_000), until(1_000_000_000)]
        })
    });
    assert_eq!(counts, [(2, 5_000_000_000), (1, 5_000_000_000)]);
}
